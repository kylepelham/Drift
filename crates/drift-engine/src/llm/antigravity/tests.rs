use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderMap, Uri};
use axum::response::Response;
use futures_util::StreamExt;
use serde_json::{Value, json};

use super::models::{Inventory, offered};
use super::wire::{envelope, refused, schema, stream_at};
use super::*;
use crate::llm::catalog::{Catalog, Reasoning};
use crate::llm::tests::request;
use crate::llm::{Block, ChatMessage, Chunk, Error, Request, Role, ToolSpec};

/// What one request to the fake carried.
#[derive(Clone)]
struct Seen {
    path: String,
    headers: HeaderMap,
    body: String,
}

#[derive(Default)]
struct Fake {
    seen: Mutex<Vec<Seen>>,
    /// Each path's answer.
    replies: Mutex<Vec<(&'static str, u16, String)>>,
}

impl Fake {
    fn seen(&self, path: &str) -> Seen {
        let seen = self.seen.lock().unwrap();
        seen.iter().find(|seen| seen.path == path).cloned().unwrap()
    }
}

async fn answer(State(fake): State<Arc<Fake>>, uri: Uri, headers: HeaderMap, body: Bytes) -> Response {
    let path = uri.path().to_string();
    fake.seen.lock().unwrap().push(Seen {
        path: path.clone(),
        headers,
        body: String::from_utf8_lossy(&body).into_owned(),
    });

    let replies = fake.replies.lock().unwrap();
    let (_, status, text) = replies
        .iter()
        .find(|(at, ..)| *at == path)
        .cloned()
        .unwrap_or(("", 404, String::new()));
    Response::builder().status(status).body(Body::from(text)).unwrap()
}

async fn fake(replies: Vec<(&'static str, u16, String)>) -> (Arc<Fake>, String) {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let fake = Arc::new(Fake {
        replies: Mutex::new(replies),
        ..Fake::default()
    });
    let router = Router::new().fallback(answer).with_state(fake.clone());
    let listener = tokio::net::TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
        .await
        .unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

    (fake, url)
}

fn endpoints(base: &str) -> Endpoints {
    Endpoints {
        token: format!("{base}/token"),
        userinfo: format!("{base}/userinfo"),
        cloudcode: base.into(),
    }
}

fn signed_in(project: Option<&str>) -> Credential {
    Credential::OAuth {
        access: "access".into(),
        refresh: "refresh".into(),
        expires_at: crate::id::now_ms() + 3_600_000,
        account: project.map(str::to_string),
    }
}

fn pending() -> Pending {
    Pending {
        verifier: "verifier".into(),
        port: 40_000,
    }
}

#[test]
fn the_authorize_url_asks_for_offline_consent_with_pkce_and_the_callback_port() {
    let started = start().unwrap();
    let url = &started.url;
    let sign_in: Pending = serde_json::from_str(&started.verifier).unwrap();

    assert!(url.starts_with("https://accounts.google.com/o/oauth2/v2/auth?"));
    let redirect = format!(
        "redirect_uri=http%3A%2F%2Flocalhost%3A{}%2Fauth%2Fcallback",
        sign_in.port
    );
    for part in [
        "client_id=1071006060591-tmhssin2h21lcre235vtolojh4g403ep.apps.googleusercontent.com",
        &redirect,
        "code_challenge_method=S256",
        "access_type=offline",
        "prompt=consent",
        "auth%2Fcclog",
        "auth%2Fexperimentsandconfigs",
        "auth%2Faicode",
    ] {
        assert!(url.contains(part), "{part} missing from {url}");
    }
    assert!(url.contains(&format!("state={}", started.state)));
}

#[test]
fn the_sign_in_url_lists_its_keys_in_order_as_antigravity_does() {
    let started = start().unwrap();
    let query = started.url.split_once('?').unwrap().1;
    let keys: Vec<&str> = query.split('&').map(|pair| pair.split_once('=').unwrap().0).collect();
    let mut sorted = keys.clone();
    sorted.sort_unstable();

    assert_eq!(keys, sorted);
    assert_eq!(keys.len(), 9);
}

#[tokio::test]
async fn signing_in_finds_the_email_and_sets_up_a_project_for_the_default_tier() {
    let (fake, base) = fake(vec![
        (
            "/token",
            200,
            json!({ "access_token": "a1", "refresh_token": "r1", "expires_in": 3599 }).to_string(),
        ),
        ("/userinfo", 200, json!({ "email": "kyle@example.com" }).to_string()),
        (
            "/v1internal:loadCodeAssist",
            200,
            json!({ "allowedTiers": [{ "id": "free-tier" }, { "id": "standard-tier", "isDefault": true }] })
                .to_string(),
        ),
        (
            "/v1internal:onboardUser",
            200,
            json!({ "done": true, "response": { "cloudaicompanionProject": { "id": "proj-7" } } }).to_string(),
        ),
    ])
    .await;

    let (credential, profile) = exchange_at(&go_http::Client::default(), &endpoints(&base), "code", &pending())
        .await
        .unwrap();

    let Credential::OAuth {
        access,
        refresh,
        account,
        ..
    } = credential
    else {
        panic!("not a sign-in");
    };
    assert_eq!((access.as_str(), refresh.as_str()), ("a1", "r1"));
    assert_eq!(account.as_deref(), Some("proj-7"));
    assert_eq!(profile.email.as_deref(), Some("kyle@example.com"));
    assert_eq!(profile.identity, profile.email);

    let token = fake.seen("/token");
    let keys: Vec<&str> = token
        .body
        .split('&')
        .map(|pair| pair.split('=').next().unwrap())
        .collect();
    assert_eq!(
        keys,
        [
            "client_id",
            "client_secret",
            "code",
            "code_verifier",
            "grant_type",
            "redirect_uri"
        ],
        "sorted, as Go encodes a form"
    );
    assert!(
        token
            .body
            .contains("code_verifier=verifier&grant_type=authorization_code")
    );
    assert_eq!(token.headers["user-agent"], "Go-http-client/1.1");
    assert_eq!(fake.seen("/userinfo").headers["user-agent"], "Go-http-client/1.1");
    let onboard: Value = serde_json::from_str(&fake.seen("/v1internal:onboardUser").body).unwrap();
    assert_eq!(onboard["tier_id"], "standard-tier");
    assert_eq!(onboard["metadata"]["ide_type"], "ANTIGRAVITY");
    let loaded = fake.seen("/v1internal:loadCodeAssist");
    assert_eq!(loaded.headers["authorization"], "Bearer a1");
    assert_eq!(loaded.headers["user-agent"], user_agent().await.as_str());
    let onboarded = fake.seen("/v1internal:onboardUser");
    assert_eq!(onboarded.headers["user-agent"], user_agent().await.as_str());
    assert!(onboarded.headers.get("x-goog-api-client").is_none());
}

#[tokio::test]
async fn a_project_the_account_already_has_is_used_without_onboarding() {
    let (fake, base) = fake(vec![
        (
            "/token",
            200,
            json!({ "access_token": "a1", "refresh_token": "r1" }).to_string(),
        ),
        (
            "/v1internal:loadCodeAssist",
            200,
            json!({ "cloudaicompanionProject": "proj-1" }).to_string(),
        ),
    ])
    .await;

    let (credential, _) = exchange_at(&go_http::Client::default(), &endpoints(&base), "code", &pending())
        .await
        .unwrap();

    assert!(matches!(credential, Credential::OAuth { account: Some(project), .. } if project == "proj-1"));
    assert!(
        fake.seen
            .lock()
            .unwrap()
            .iter()
            .all(|seen| seen.path != "/v1internal:onboardUser")
    );
}

#[tokio::test]
async fn a_refresh_keeps_the_project_and_the_refresh_token_google_did_not_replace() {
    let (_fake, base) = fake(vec![("/token", 200, json!({ "access_token": "a2" }).to_string())]).await;

    let fresh = refresh_at(&go_http::Client::default(), &endpoints(&base), "r1", Some("proj-1"))
        .await
        .unwrap();

    let Credential::OAuth {
        access,
        refresh,
        account,
        ..
    } = fresh
    else {
        panic!("not a sign-in");
    };
    assert_eq!(access, "a2");
    assert_eq!(refresh, "r1");
    assert_eq!(account.as_deref(), Some("proj-1"));
}

fn tool_request(model: &str) -> Request {
    Request {
        model: model.into(),
        cache_key: Some("tree-1".into()),
        tools: vec![ToolSpec {
            name: "read".into(),
            description: "Reads a file".into(),
            input_schema: json!({
                "type": "object",
                "$schema": "http://json-schema.org/draft-07/schema#",
                "additionalProperties": false,
                "properties": {
                    "path": { "type": "string", "default": "x" },
                    "default": { "type": ["integer", "null"] },
                    "mode": { "enum": ["a", 1] },
                    "lines": { "type": "array" },
                    "count": { "type": "integer", "exclusiveMinimum": 0, "format": "uint32", "examples": [1] },
                    "pick": { "oneOf": [{ "const": "a" }, { "type": "number", "exclusiveMaximum": true }] },
                },
                "allOf": [{ "properties": { "extra": { "type": "boolean" } }, "required": ["extra"] }],
                "required": ["path", "missing"],
            }),
        }],
        ..request()
    }
}

#[test]
fn the_envelope_names_the_backend_model_at_the_chosen_level_and_carries_the_gemini_body() {
    let sent = envelope(
        &Request {
            reasoning: Some(Reasoning::Effort { level: "high".into() }),
            ..tool_request("antigravity-gemini-3-pro")
        },
        "proj-1",
        1_000,
    );

    assert_eq!(sent["project"], "proj-1");
    assert_eq!(sent["model"], "gemini-3-pro-high");
    assert_eq!(sent["requestType"], "agent");
    assert_eq!(sent["userAgent"], "antigravity");
    let inner = &sent["request"];
    assert!(inner["sessionId"].as_str().unwrap().parse::<i64>().is_ok());
    assert_eq!(inner["systemInstruction"]["role"], "user");
    let system = inner["systemInstruction"]["parts"][0]["text"].as_str().unwrap();
    assert!(system.starts_with("<identity>\nYou are Antigravity") && system.ends_with("</identity>\nsys"));
    assert_eq!(
        inner["generationConfig"],
        json!({ "maxOutputTokens": 100, "thinkingConfig": { "includeThoughts": true, "thinkingLevel": "HIGH" } })
    );
    let declaration = &inner["tools"][0]["functionDeclarations"][0];
    assert!(declaration.get("parametersJsonSchema").is_none());
    assert_eq!(declaration["parameters"]["type"], "OBJECT");
}

#[test]
fn a_level_gemini_does_not_name_or_a_model_before_gemini_3_asks_only_for_thoughts() {
    for (model, level, backend) in [
        ("antigravity-gemini-4-neon", "xhigh", "gemini-4-neon-xhigh"),
        ("antigravity-gemini-2.5-pro", "high", "gemini-2.5-pro-high"),
    ] {
        let sent = envelope(
            &Request {
                reasoning: Some(Reasoning::Effort { level: level.into() }),
                ..tool_request(model)
            },
            "p",
            0,
        );
        assert_eq!(sent["model"], backend);
        assert_eq!(
            sent["request"]["generationConfig"]["thinkingConfig"],
            json!({ "includeThoughts": true }),
            "{model}"
        );
    }
}

#[test]
fn a_request_without_tools_such_as_a_title_goes_as_a_checkpoint() {
    let sent = envelope(&request(), "p", 0);
    let inner = &sent["request"];

    assert_eq!(sent["requestType"], "checkpoint");
    assert!(sent["requestId"].as_str().unwrap().starts_with("checkpoint/"));
    assert_eq!(sent["model"], "claude-sonnet-4-5");
    assert!(inner.get("tools").is_none() && inner.get("labels").is_none());
    assert_eq!(
        inner["generationConfig"],
        json!({ "thinkingConfig": { "includeThoughts": true, "thinkingLevel": "LOW" } })
    );
    assert_eq!(inner["systemInstruction"]["parts"][0]["text"], "sys");
    assert_eq!(inner["contents"][0]["parts"][0]["text"], "read main");
}

/// A conversation that has asked once, run a tool and is about to take its third step.
fn history() -> Vec<ChatMessage> {
    vec![
        ChatMessage {
            role: Role::User,
            blocks: vec![Block::Text("hey".into())],
        },
        ChatMessage {
            role: Role::Assistant,
            blocks: vec![Block::Text("Hi.".into())],
        },
        ChatMessage {
            role: Role::User,
            blocks: vec![Block::Text("read it".into()), Block::Text("carefully".into())],
        },
        ChatMessage {
            role: Role::Assistant,
            blocks: vec![Block::ToolUse {
                id: "call_7".into(),
                name: "read".into(),
                input: json!({ "path": "a", "Bypass": true }),
            }],
        },
        ChatMessage {
            role: Role::User,
            blocks: vec![Block::ToolResult {
                call_id: "call_7".into(),
                content: "text".into(),
                is_error: false,
            }],
        },
    ]
}

#[test]
fn an_agent_step_counts_its_turns_and_keys_its_conversation_as_antigravity_does() {
    let step = |connection: &str| {
        envelope(
            &Request {
                messages: history(),
                connection: Some(connection.into()),
                ..tool_request("antigravity-gemini-3-pro")
            },
            "p",
            1_796_615_263_017,
        )
    };
    let sent = step("ses_a");
    let labels = &sent["request"]["labels"];
    let trajectory = labels["trajectory_id"].as_str().unwrap();

    assert_eq!(labels["last_step_index"], "4");
    assert_eq!(labels["request_id"], format!("{trajectory}-2"));
    assert_eq!(labels["trajectory_source"], "CORTEX_TRAJECTORY_SOURCE_CASCADE_CLIENT");
    assert!(labels["last_execution_id"].as_str().is_some_and(|id| id.len() == 36));
    let root = labels["root_cascade_id"].as_str().unwrap();
    assert_eq!(sent["requestId"], format!("agent/{root}/1796615263017/{trajectory}/5"));

    let worker = step("ses_b");
    assert_eq!(
        worker["request"]["sessionId"], sent["request"]["sessionId"],
        "one tree, one session id"
    );
    assert_eq!(worker["request"]["labels"]["root_cascade_id"], root);
    assert_ne!(worker["request"]["labels"]["cascade_id"], labels["cascade_id"]);
    assert_eq!(
        step("ses_a")["request"]["labels"],
        *labels,
        "the same session says the same"
    );
}

#[test]
fn user_turns_are_enclosed_and_tool_results_go_back_as_the_models_turn() {
    let sent = envelope(
        &Request {
            messages: history(),
            ..tool_request("antigravity-gemini-3-pro")
        },
        "p",
        0,
    );
    let contents = sent["request"]["contents"].as_array().unwrap();

    assert_eq!(
        contents[0]["parts"],
        json!([{ "text": "<USER_REQUEST>\nhey\n</USER_REQUEST>" }])
    );
    assert_eq!(
        contents[2]["parts"],
        json!([{ "text": "<USER_REQUEST>\nread it\n\ncarefully\n</USER_REQUEST>" }])
    );
    let result = contents.last().unwrap();
    assert_eq!(result["role"], "model");
    assert_eq!(
        result["parts"][0]["functionResponse"]["response"],
        json!({ "output": "text" })
    );
}

#[test]
fn the_body_is_written_as_antigravitys_protojson_writes_it() {
    let request = Request {
        messages: history(),
        ..tool_request("antigravity-gemini-3-pro")
    };
    let sent = String::from_utf8(super::proto::to_vec(&envelope(&request, "p", 0))).unwrap();

    assert!(sent.starts_with(r#"{"project":"p", "requestId":"agent/"#), "{sent}");
    let at = |needle: &str| {
        sent.find(needle)
            .unwrap_or_else(|| panic!("{needle} missing from {sent}"))
    };
    assert!(at(r#""contents":"#) < at(r#""systemInstruction":"#));
    assert!(at(r#""systemInstruction":"#) < at(r#""tools":"#));
    assert!(at(r#""tools":"#) < at(r#""labels":"#));
    assert!(at(r#""labels":"#) < at(r#""generationConfig":"#));
    assert!(at(r#""generationConfig":"#) < at(r#""sessionId":"#));
    assert!(sent.ends_with(r#", "model":"gemini-3-pro", "userAgent":"antigravity", "requestType":"agent"}"#));
    at(
        r#"{"role":"model", "parts":[{"functionCall":{"id":"call_7", "name":"read", "args":{"Bypass":true, "path":"a"}}"#,
    );
    at(r#"{"name":"read", "description":"Reads a file", "parameters":{"type":"OBJECT", "#);
    at(r#""maxOutputTokens":100"#);
}

#[test]
fn int64_schema_fields_are_strings_and_whole_floats_have_no_fraction() {
    let body = json!({
        "request": {
            "tools": [{ "functionDeclarations": [{ "name": "t", "parameters": {
                "type": "ARRAY", "minItems": 1, "items": { "type": "NUMBER", "minimum": 2.0, "maximum": 2.5 },
            } }] }],
        },
    });
    let sent = String::from_utf8(super::proto::to_vec(&body)).unwrap();

    assert!(
        sent.contains(
            r#""parameters":{"type":"ARRAY", "items":{"type":"NUMBER", "minimum":2, "maximum":2.5}, "minItems":"1"}"#
        ),
        "{sent}"
    );
}

#[tokio::test]
async fn the_model_list_names_each_level_s_enum_thinking_and_output_limit() {
    let listing = json!({ "models": {
        "gemini-9-probe-high": { "displayName": "Probe (High)", "model": "MODEL_PLACEHOLDER_M1", "thinkingLevel": 3, "maxOutputTokens": 4096, "supportsThinking": true },
        "gemini-9-probe-xhigh": { "displayName": "Probe (XHigh)", "model": "MODEL_PLACEHOLDER_M2", "thinkingLevel": 100, "maxOutputTokens": 8192, "supportsThinking": true },
    } });
    let (_fake, base) = fake(vec![("/v1internal:fetchAvailableModels", 200, listing.to_string())]).await;
    let dir = std::env::temp_dir().join(format!("drift-antigravity-{}", crate::random_hex(8)));
    std::fs::create_dir_all(&dir).unwrap();
    let inventory = Inventory::new(&dir);
    assert!(
        inventory
            .refresh_at(&go_http::Client::default(), &base, &signed_in(Some("p")), true)
            .await
    );
    std::fs::remove_dir_all(&dir).unwrap();

    let at = |level: &str| {
        let request = Request {
            reasoning: Some(Reasoning::Effort { level: level.into() }),
            ..tool_request("antigravity-gemini-9-probe")
        };
        envelope(&request, "p", 0)["request"].clone()
    };
    let high = at("high");
    assert_eq!(high["labels"]["model_enum"], "MODEL_PLACEHOLDER_M1");
    assert_eq!(
        high["generationConfig"],
        json!({ "maxOutputTokens": 4096, "thinkingConfig": { "includeThoughts": true, "thinkingLevel": "HIGH" } })
    );
    let xhigh = at("xhigh");
    assert_eq!(xhigh["labels"]["model_enum"], "MODEL_PLACEHOLDER_M2");
    assert_eq!(xhigh["generationConfig"]["thinkingConfig"]["thinkingLevel"], 100);
    assert_eq!(xhigh["generationConfig"]["maxOutputTokens"], 8192);
}

#[test]
fn requests_name_the_release_and_build_with_this_machine_s_os_and_architecture() {
    let agent = user_agent_for(&install::Version {
        release: "2.38.0".into(),
        build: 1_035_709_027,
    });

    assert!(
        agent.starts_with("antigravity/hub/2.38.0 (aidev_client; os_type="),
        "{agent}"
    );
    assert!(agent.ends_with("; cl=1035709027)"), "{agent}");
    if cfg!(all(windows, target_arch = "x86_64")) {
        assert!(agent.contains("os_type=windows; arch=amd64"), "{agent}");
    }
}

#[test]
fn schemas_lose_what_cloud_code_rejects_and_keep_parameter_names() {
    let cleaned = schema(&tool_request("m").tools[0].input_schema);

    assert_eq!(
        cleaned,
        json!({
            "type": "OBJECT",
            "properties": {
                "path": { "type": "STRING" },
                "default": { "type": "INTEGER", "nullable": true },
                "mode": { "type": "STRING", "enum": ["a", "1"] },
                "lines": { "type": "ARRAY", "items": { "type": "STRING" } },
                "count": { "type": "INTEGER", "minimum": 0 },
                "pick": { "anyOf": [{ "type": "STRING", "enum": ["a"] }, { "type": "NUMBER" }] },
                "extra": { "type": "BOOLEAN" },
            },
            "required": ["path", "extra"],
        })
    );
}

#[tokio::test]
async fn a_stream_is_read_from_inside_its_response_wrapper() {
    let events = [
        json!({ "response": { "candidates": [{ "content": { "parts": [{ "text": "hel" }] } }] } }),
        json!({ "response": { "candidates": [{ "content": { "parts": [{ "text": "lo" }] }, "finishReason": "STOP" }] } }),
    ];
    let sse = events
        .iter()
        .fold(String::new(), |sse, event| sse + &format!("data: {event}\n\n"));
    let (fake, base) = fake(vec![("/v1internal:streamGenerateContent", 200, sse)]).await;

    let chunks: Vec<Chunk> = stream_at(
        &go_http::Client::default(),
        &base,
        &tool_request("antigravity-gemini-3-flash"),
        &signed_in(Some("proj-1")),
        &Default::default(),
    )
    .await
    .unwrap()
    .map(Result::unwrap)
    .collect()
    .await;

    let text: String = chunks
        .iter()
        .filter_map(|chunk| match chunk {
            Chunk::TextDelta(delta) => Some(delta.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text, "hello");
    let sent = fake.seen("/v1internal:streamGenerateContent");
    assert_eq!(sent.headers["authorization"], "Bearer access");
    assert_eq!(sent.headers["content-type"], "application/json");
    assert_eq!(sent.headers["user-agent"], user_agent().await.as_str());
    assert!(sent.body.starts_with(r#"{"project":"proj-1", "#), "{}", sent.body);
    let body: Value = serde_json::from_str(&sent.body).unwrap();
    assert_eq!(
        (body["project"].as_str(), body["model"].as_str()),
        (Some("proj-1"), Some("gemini-3-flash"))
    );
}

fn error(status: &str, details: Value) -> String {
    json!({ "error": { "code": 0, "message": "refused", "status": status, "details": details } }).to_string()
}

#[test]
fn a_suspension_names_the_appeal_and_is_never_retried() {
    let details = json!([{ "reason": "TOS_VIOLATION", "metadata": { "appeal_url": "https://example.com/appeal" } }]);

    let Error::Api {
        kind,
        message,
        retryable,
        ..
    } = refused(403, &error("PERMISSION_DENIED", details))
    else {
        panic!("not an API error");
    };
    assert_eq!(kind, "tos_violation");
    assert!(!retryable);
    assert!(message.contains("Terms of Service") && message.contains("https://example.com/appeal"));
}

#[test]
fn other_refusals_are_final_and_only_a_401_is_a_bad_sign_in() {
    let plan = refused(
        403,
        &error("PERMISSION_DENIED", json!([{ "reason": "SUBSCRIPTION_REQUIRED" }])),
    );
    assert!(matches!(plan, Error::Api { retryable: false, kind, .. } if kind == "SUBSCRIPTION_REQUIRED"));
    assert!(matches!(
        refused(401, &error("UNAUTHENTICATED", json!([]))),
        Error::Unauthenticated(_)
    ));
}

#[test]
fn spent_quota_says_when_it_frees_and_a_bare_429_is_not_retried() {
    let spent = refused(
        429,
        &error(
            "RESOURCE_EXHAUSTED",
            json!([{ "@type": "type.googleapis.com/google.rpc.RetryInfo", "retryDelay": "3725.5s" }]),
        ),
    );
    let Error::Api { kind, retry_after, .. } = &spent else {
        panic!("not an API error");
    };
    assert!(spent.limit_reached(), "{kind}");
    assert_eq!(*retry_after, Some(std::time::Duration::from_millis(3_725_500)));

    let bare = refused(429, &error("RESOURCE_EXHAUSTED", json!([])));
    assert!(matches!(bare, Error::Api { retryable: false, .. }));
    assert!(!bare.limit_reached());
}

fn model_list() -> Value {
    json!({
        "models": {
            "gemini-4-neon-high": { "displayName": "Gemini 4 Neon (High)", "maxTokens": 1000000, "maxOutputTokens": 262144, "supportsThinking": true },
            "gemini-4-neon-xhigh": { "displayName": "Gemini 4 Neon (XHigh)", "supportsThinking": true },
            "gemini-4-neon-low": { "displayName": "Gemini 4 Neon (Low)", "supportsThinking": true },
            "gemini-4-hydrogen-tiered-high": { "displayName": "Gemini 4 Hydrogen (High)" },
            "gemini-3.8-flash-high": { "displayName": "Gemini 3.8 Flash (High)", "supportsImages": false },
            "gemini-3.5-flash-lite": { "displayName": "Gemini 3.5 Flash Lite" },
            "gemini-pro-orchestrator": { "displayName": "Orchestrator (Carbon)" },
            "gemini-3.1-flash-image": { "displayName": "Image" },
            "gemini-3-flash": { "displayName": "Off", "disabled": true },
            "claude-opus-5-5-high": { "displayName": "Claude Opus 5.5 (High)" },
        },
        "agentModelSorts": [{ "groups": [{ "modelIds": [
            "gemini-4-neon-high", "gemini-4-neon-xhigh", "gemini-4-neon-low", "gemini-pro-orchestrator",
            "gemini-3.8-flash-high", "gemini-3-flash", "claude-opus-5-5-high",
        ] }] }],
        "tieredModelIds": { "flashLite": ["gemini-3.5-flash-lite"], "pro": ["gemini-4-hydrogen-tiered-high"] },
        "groupedModels": { "gemini-4-neon": { "displayName": "Gemini 4 Neon" } },
    })
}

#[test]
fn the_picker_models_are_offered_once_each_with_their_levels_in_order() {
    let offers = offered(&model_list());

    let listed: Vec<(&str, &str, Vec<&str>)> = offers
        .iter()
        .map(|offer| {
            (
                offer.id.as_str(),
                offer.name.as_str(),
                offer.levels.iter().map(String::as_str).collect(),
            )
        })
        .collect();
    assert_eq!(
        listed,
        [
            ("gemini-4-neon", "Gemini 4 Neon", vec!["low", "high", "xhigh"]),
            ("gemini-3.8-flash", "Gemini 3.8 Flash", vec!["high"]),
        ]
    );
    assert_eq!(
        (
            offers[0].context,
            offers[0].output,
            offers[0].thinking,
            offers[1].images
        ),
        (1_000_000, 262_144, true, false)
    );
}

#[tokio::test]
async fn the_list_fetched_with_a_sign_in_becomes_catalog_models_and_survives_a_restart() {
    let (fake, base) = fake(vec![(
        "/v1internal:fetchAvailableModels",
        200,
        model_list().to_string(),
    )])
    .await;
    let dir = std::env::temp_dir().join(format!("drift-antigravity-{}", crate::random_hex(8)));
    std::fs::create_dir_all(&dir).unwrap();
    let inventory = Inventory::new(&dir);

    assert!(
        inventory
            .refresh_at(&go_http::Client::default(), &base, &signed_in(Some("proj-1")), false)
            .await
    );
    let asked: Value = serde_json::from_str(&fake.seen("/v1internal:fetchAvailableModels").body).unwrap();
    assert_eq!(asked, json!({ "project": "proj-1" }));
    let order: Vec<String> = fake.seen.lock().unwrap().iter().map(|seen| seen.path.clone()).collect();
    assert_eq!(
        order,
        [
            "/v1internal:loadCodeAssist",
            "/v1internal:fetchUserInfo",
            "/v1internal:listExperiments",
            "/v1internal:fetchAvailableModels"
        ],
        "asked as Antigravity asks before its model list"
    );
    let experiments: Value = serde_json::from_str(&fake.seen("/v1internal:listExperiments").body).unwrap();
    assert_eq!(
        experiments,
        json!({ "project": "proj-1", "metadata": { "updateChannel": "stable" } })
    );
    assert!(
        !inventory
            .refresh_at(&go_http::Client::default(), &base, &signed_in(Some("proj-1")), false)
            .await,
        "a fresh list is not fetched again"
    );

    let mut google = Catalog::bundled().providers["google"].clone();
    let own = google.models.len();
    Inventory::new(&dir).apply(&mut google, false);
    assert_eq!(google.models.len(), own + 2);
    let neon = &google.models["antigravity-gemini-4-neon"];
    assert_eq!(neon.prompt, crate::llm::catalog::PromptFamily::Gemini);
    let levels: Vec<&str> = neon.variants.iter().map(|variant| variant.name.as_str()).collect();
    assert_eq!(levels, ["low", "high", "xhigh"]);
    assert_eq!(
        crate::llm::catalog::default_reasoning("google", neon),
        Some(Reasoning::Effort { level: "high".into() })
    );

    inventory.apply(&mut google, true);
    assert!(google.models.keys().all(|id| id.starts_with("antigravity-")));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn untyped_and_null_schemas_still_name_a_type() {
    let cleaned = schema(&json!({
        "type": "object",
        "properties": {
            "any": {},
            "nothing": { "type": "null" },
            "maybe": { "anyOf": [{ "type": "integer", "exclusiveMinimum": 0 }, { "type": "null" }] },
            "either": { "anyOf": [{ "type": "string" }, { "type": "boolean" }] },
            "nested": { "properties": { "deep": { "$ref": "#/$defs/x" } } },
        },
    }));

    assert_eq!(
        cleaned["properties"],
        json!({
            "any": { "type": "STRING" },
            "nothing": { "type": "STRING", "nullable": true },
            "maybe": { "type": "INTEGER", "minimum": 0, "nullable": true },
            "either": { "anyOf": [{ "type": "STRING" }, { "type": "BOOLEAN" }] },
            "nested": { "type": "OBJECT", "properties": { "deep": { "type": "STRING" } } },
        })
    );
}

#[tokio::test]
async fn a_consumer_plan_names_its_track_when_it_asks_about_quota() {
    let (fake, base) = fake(vec![("/v1internal:retrieveUserQuotaSummary", 200, "{}".into())]).await;

    ask(
        &go_http::Client::default(),
        &base,
        "retrieveUserQuotaSummary",
        &signed_in(Some("aicode-consumers")),
    )
    .await;
    ask(
        &go_http::Client::default(),
        &base,
        "fetchAvailableModels",
        &signed_in(Some("aicode-consumers")),
    )
    .await;

    let seen = fake.seen.lock().unwrap();
    assert_eq!(seen[0].headers["x-aicode-account-track"], "consumer");
    assert!(seen[1].headers.get("x-aicode-account-track").is_none());
}

/// The head of each request a raw listener reads, answered with `status` and a small JSON body.
async fn raw_heads(status: u16) -> (Arc<Mutex<Vec<String>>>, String) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let _ = rustls::crypto::ring::default_provider().install_default();
    let heads = Arc::new(Mutex::new(Vec::new()));
    let listener = tokio::net::TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
        .await
        .unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let seen = heads.clone();
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 65536];
            let read = socket.read(&mut buf).await.unwrap();
            let raw = String::from_utf8_lossy(&buf[..read]).into_owned();
            seen.lock()
                .unwrap()
                .push(raw.split("\r\n\r\n").next().unwrap().to_string());
            let answer = format!("HTTP/1.1 {status} X\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}");
            let _ = socket.write_all(answer.as_bytes()).await;
        }
    });

    (heads, url)
}

fn names(head: &str) -> Vec<&str> {
    head.lines()
        .skip(1)
        .map(|line| line.split(':').next().unwrap())
        .collect()
}

#[tokio::test]
async fn requests_carry_go_s_headers_in_go_s_order_and_nothing_else() {
    let (heads, base) = raw_heads(500).await;
    let client = go_http::Client::default();

    let _ = stream_at(
        &client,
        &base,
        &tool_request("m"),
        &signed_in(Some("p")),
        &Default::default(),
    )
    .await;
    let _ = refresh_at(&client, &endpoints(&base), "r", Some("p")).await;
    email(&client, &format!("{base}/userinfo"), "a").await;
    ask(
        &client,
        &base,
        "retrieveUserQuotaSummary",
        &signed_in(Some("aicode-consumers")),
    )
    .await;

    let heads = heads.lock().unwrap();
    assert!(
        heads[0].starts_with("POST /v1internal:streamGenerateContent?alt=sse HTTP/1.1\r\n"),
        "{}",
        heads[0]
    );
    let chat = [
        "Host",
        "User-Agent",
        "Content-Length",
        "Authorization",
        "Content-Type",
        "Accept-Encoding",
    ];
    assert_eq!(names(&heads[0]), chat);
    assert!(heads[0].contains("\r\nAccept-Encoding: gzip"));
    assert_eq!(
        names(&heads[1]),
        [
            "Host",
            "User-Agent",
            "Content-Length",
            "Content-Type",
            "Accept-Encoding"
        ]
    );
    assert!(heads[1].contains("\r\nUser-Agent: Go-http-client/1.1"));
    assert_eq!(
        names(&heads[2]),
        ["Host", "User-Agent", "Authorization", "Accept-Encoding"]
    );
    let quota = [
        "Host",
        "User-Agent",
        "Content-Length",
        "Authorization",
        "Content-Type",
        "X-Aicode-Account-Track",
        "Accept-Encoding",
    ];
    assert_eq!(names(&heads[3]), quota);
}

#[test]
fn small_bodies_keep_their_field_order_with_antigravity_s_spacing() {
    let body = proto::fields_in_order(&[
        ("project", json!("aicode-consumers")),
        ("metadata", json!({ "updateChannel": "stable" })),
    ]);

    assert_eq!(
        String::from_utf8(body).unwrap(),
        r#"{"project":"aicode-consumers", "metadata":{"updateChannel":"stable"}}"#
    );
}

#[test]
fn steps_and_runs_are_numbered_as_antigravity_numbered_a_captured_conversation() {
    let call = |id: &str| Block::ToolUse {
        id: id.into(),
        name: "read".into(),
        input: json!({}),
    };
    let result = |id: &str| Block::ToolResult {
        call_id: id.into(),
        content: "x".into(),
        is_error: false,
    };
    let turn = |role, blocks| ChatMessage { role, blocks };
    let conversation = vec![
        turn(Role::User, vec![Block::Text("read both".into())]),
        turn(Role::Assistant, vec![call("a"), call("b")]),
        turn(Role::User, vec![result("a"), result("b")]),
        turn(Role::Assistant, vec![call("c")]),
        turn(Role::User, vec![result("c")]),
        turn(Role::Assistant, vec![Block::Text("done".into())]),
        turn(Role::User, vec![Block::Text("one more".into())]),
        turn(Role::Assistant, vec![call("d")]),
        turn(Role::User, vec![result("d")]),
    ];
    let at = |messages: usize| {
        let request = Request {
            messages: conversation[..messages].to_vec(),
            connection: Some("ses_a".into()),
            ..tool_request("antigravity-gemini-3-pro")
        };
        let sent = envelope(&request, "p", 0);
        let labels = sent["request"]["labels"].clone();
        let id = sent["requestId"]
            .as_str()
            .unwrap()
            .rsplit('/')
            .next()
            .unwrap()
            .to_string();
        (labels, id)
    };

    // As captured from Antigravity 2.40: (messages sent, last_step_index, request id's end, request_id's count).
    for (messages, step, id, asked) in [
        (1, "0", "1", 0),
        (3, "3", "4", 1),
        (5, "5", "6", 2),
        (7, "7", "8", 3),
        (9, "9", "10", 4),
    ] {
        let (labels, sent_id) = at(messages);
        assert_eq!(labels["last_step_index"], step, "after {messages} messages");
        assert_eq!(sent_id, id, "after {messages} messages");
        assert!(labels["request_id"].as_str().unwrap().ends_with(&format!("-{asked}")));
    }
    assert!(
        at(5).0.get("last_execution_id").is_none(),
        "the first prompt's run names none"
    );
    assert_eq!(
        at(7).0["last_execution_id"],
        at(9).0["last_execution_id"],
        "one run, one id"
    );
    assert!(at(7).0["last_execution_id"].as_str().is_some_and(|id| id.len() == 36));
}

#[test]
fn a_prompt_s_send_time_follows_its_request_as_antigravity_writes_it() {
    let stamp = super::sent_at(1_797_081_811_000);
    assert!(
        stamp.starts_with("<ADDITIONAL_METADATA>\nThe current local time is: 2026-12-12T"),
        "{stamp}"
    );
    assert!(stamp.ends_with(".\n</ADDITIONAL_METADATA>"), "{stamp}");
    let request = Request {
        messages: vec![ChatMessage {
            role: Role::User,
            blocks: vec![Block::Text("read it".into()), Block::Text(stamp.clone())],
        }],
        ..tool_request("antigravity-gemini-3-pro")
    };

    let sent = envelope(&request, "p", 0);
    assert_eq!(
        sent["request"]["contents"][0]["parts"],
        json!([{ "text": format!("<USER_REQUEST>\nread it\n</USER_REQUEST>\n{stamp}") }])
    );
}
