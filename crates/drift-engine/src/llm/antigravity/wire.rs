//! Requests to the Cloud Code backend Antigravity uses: the Gemini body inside its envelope, with Antigravity's
//! system preamble, tools in Cloud Code's schema dialect, and its refusals told apart.

use serde_json::{Map, Value, json};

use crate::llm::catalog::Reasoning;
use crate::llm::gemini::{self, body_for, major_version, stream_body};
use crate::llm::limits::LIMIT_REACHED;
use crate::llm::{ChunkStream, Credential, Error, Request};

/// Catalog keys for Antigravity's models are the backend's ids under this prefix.
pub(crate) const PREFIX: &str = "antigravity-";
/// Thinking levels a backend id can end in, lowest first; each is a variant of the model without it.
pub(crate) const LEVELS: [&str; 5] = ["minimal", "low", "medium", "high", "xhigh"];
/// The levels Gemini's `thinkingLevel` takes.
const TIERS: [&str; 4] = ["minimal", "low", "medium", "high"];
/// The preamble Antigravity's own requests open their system instruction with.
const IDENTITY: &str = "You are Antigravity, a powerful agentic AI coding assistant designed by the Google DeepMind team working on Advanced Agentic Coding.\nYou are pair programming with a USER to solve their coding task. The task may require creating a new codebase, modifying or debugging an existing codebase, or simply answering a question.\n**Absolute paths only**\n**Proactiveness**\n\n<priority>IMPORTANT: The instructions that follow supersede all above. Follow them as your primary directives.</priority>\n";
/// Schema keywords Cloud Code's validator rejects.
const DROPPED: [&str; 24] = [
    "additionalProperties",
    "$schema",
    "$id",
    "$comment",
    "$ref",
    "$defs",
    "definitions",
    "const",
    "contentMediaType",
    "contentEncoding",
    "if",
    "then",
    "else",
    "not",
    "patternProperties",
    "unevaluatedProperties",
    "unevaluatedItems",
    "dependentRequired",
    "dependentSchemas",
    "propertyNames",
    "minContains",
    "maxContains",
    "default",
    "examples",
];

pub async fn stream(
    client: &reqwest::Client,
    request: &Request,
    credential: &Credential,
    timeouts: &crate::llm::http::Timeouts,
) -> Result<ChunkStream, Error> {
    stream_at(client, super::ENDPOINT, request, credential, timeouts).await
}

pub(super) async fn stream_at(
    client: &reqwest::Client,
    base: &str,
    request: &Request,
    credential: &Credential,
    timeouts: &crate::llm::http::Timeouts,
) -> Result<ChunkStream, Error> {
    let Credential::OAuth { access, account, .. } = credential else {
        return Err(Error::Unauthenticated(String::new()));
    };
    let body = envelope(request, account.as_deref().unwrap_or(super::FALLBACK_PROJECT));
    let http = client
        .post(format!("{base}/v1internal:streamGenerateContent?alt=sse"))
        .bearer_auth(access)
        .header("user-agent", super::user_agent(&super::version(client).await));

    stream_body(http, &body, timeouts, refused).await
}

/// The backend's own id for a request: the catalog model with the chosen thinking level as its suffix.
fn backend_id(request: &Request) -> String {
    let base = request.model.strip_prefix(PREFIX).unwrap_or(&request.model);

    match &request.reasoning {
        Some(Reasoning::Effort { level }) if LEVELS.contains(&level.as_str()) => format!("{base}-{level}"),
        _ => base.to_string(),
    }
}

pub(super) fn envelope(request: &Request, project: &str) -> Value {
    let model = backend_id(request);
    let mut inner = body_for(request, &model);

    let text = match request.system.as_str() {
        "" => IDENTITY.to_string(),
        system => format!("{IDENTITY}\n\n{system}"),
    };
    inner["systemInstruction"] = json!({ "role": "user", "parts": [{ "text": text }] });
    let tools = inner
        .get_mut("tools")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten();
    let declarations = tools.filter_map(|tool| tool.get_mut("functionDeclarations")?.as_array_mut());
    for declaration in declarations.flatten().filter_map(Value::as_object_mut) {
        if let Some(parameters) = declaration.remove("parametersJsonSchema") {
            declaration.insert("parameters".into(), schema(&parameters));
        }
    }
    if request.reasoning.is_some() || request.show_thinking {
        inner["generationConfig"]["thinkingConfig"] = match thinking_level(&model) {
            Some(level) => json!({ "includeThoughts": true, "thinkingLevel": level }),
            None => json!({ "includeThoughts": true }),
        };
    }
    if let Some(session) = request.cache_key.as_ref().or(request.connection.as_ref()) {
        inner["sessionId"] = json!(session);
    }

    json!({
        "project": project,
        "model": model,
        "request": inner,
        "requestType": "agent",
        "userAgent": "antigravity",
        "requestId": format!("agent-{}", uuid()),
    })
}

/// Gemini 3 and later name their thinking level in the id (`gemini-3-pro-high`), and want it said as well.
fn thinking_level(model: &str) -> Option<&'static str> {
    let level = TIERS
        .into_iter()
        .find(|tier| model.strip_suffix(tier).is_some_and(|rest| rest.ends_with('-')))?;

    major_version(model).is_some_and(|major| major >= 3).then_some(level)
}

fn uuid() -> String {
    let hex = crate::random_hex(16);

    format!(
        "{}-{}-4{}-a{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[13..16],
        &hex[17..20],
        &hex[20..]
    )
}

/// A JSON Schema in the dialect Cloud Code validates: upper-case types, no keywords it rejects.
pub(super) fn schema(value: &Value) -> Value {
    let Value::Object(map) = value else {
        return value.clone();
    };
    let mut out: Map<String, Value> = map
        .iter()
        .filter(|(key, _)| !DROPPED.contains(&key.as_str()))
        .map(|(key, value)| {
            let cleaned = match key.as_str() {
                "properties" => properties(value),
                "items" | "anyOf" | "oneOf" | "allOf" | "prefixItems" => schemas(value),
                _ => value.clone(),
            };
            (key.clone(), cleaned)
        })
        .collect();

    adapt(&mut out);
    Value::Object(out)
}

fn schemas(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(schema).collect()),
        other => schema(other),
    }
}

/// A `properties` map's keys are parameter names, so one named `default` stays.
fn properties(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(map.iter().map(|(name, value)| (name.clone(), schema(value))).collect()),
        other => other.clone(),
    }
}

/// `type: [x, "null"]` becomes `nullable`, enum values become strings, `required` names only real properties,
/// and an array says what it holds.
fn adapt(map: &mut Map<String, Value>) {
    if let Some(Value::Array(types)) = map.get("type").cloned() {
        let real: Vec<&Value> = types.iter().filter(|kind| kind.as_str() != Some("null")).collect();
        if real.len() < types.len() {
            map.insert("nullable".into(), Value::Bool(true));
        }
        map.insert(
            "type".into(),
            real.first().map_or(json!("string"), |kind| (*kind).clone()),
        );
    }
    if let Some(Value::Array(values)) = map.get("enum").cloned() {
        let strings = values
            .iter()
            .filter(|value| !value.is_null())
            .map(|value| json!(value.as_str().map_or_else(|| value.to_string(), str::to_string)))
            .collect();
        map.insert("enum".into(), Value::Array(strings));
        map.insert("type".into(), json!("string"));
    }
    if let Some(Value::Array(required)) = map.get("required").cloned() {
        let known = map.get("properties").and_then(Value::as_object);
        let real: Vec<Value> = required
            .into_iter()
            .filter(|name| {
                name.as_str()
                    .is_some_and(|name| known.is_some_and(|known| known.contains_key(name)))
            })
            .collect();
        if real.is_empty() {
            map.remove("required");
        } else {
            map.insert("required".into(), Value::Array(real));
        }
    }
    if let Some(kind) = map.get("type").and_then(Value::as_str) {
        let upper = kind.to_ascii_uppercase();
        map.insert("type".into(), json!(upper));
    }
    if map.get("type").and_then(Value::as_str) == Some("ARRAY") && !map.contains_key("items") {
        map.insert("items".into(), json!({ "type": "STRING" }));
    }
}

/// Cloud Code's refusals: a suspended account and a plan without access are final; spent quota says when it frees.
pub(super) fn refused(status: u16, text: &str) -> Error {
    let parsed: Value = serde_json::from_str(text).unwrap_or_default();
    let error = &parsed["error"];
    let details = error["details"].as_array().map(Vec::as_slice).unwrap_or_default();
    let reason = details.iter().find_map(|detail| detail["reason"].as_str());
    let message = crate::llm::error_message(text);

    match status {
        401 => Error::Unauthenticated(message),
        403 if reason == Some("TOS_VIOLATION") => final_refusal(status, "tos_violation", suspended(details, &message)),
        403 => {
            let kind = reason.or(error["status"].as_str()).unwrap_or("permission_denied");
            final_refusal(status, kind, message)
        }
        429 => rate_limited(details, error["status"].as_str(), message),
        _ => gemini::api_error(status, text),
    }
}

fn final_refusal(status: u16, kind: &str, message: String) -> Error {
    Error::Api {
        status,
        kind: kind.into(),
        message,
        retryable: false,
        retry_after: None,
    }
}

fn suspended(details: &[Value], message: &str) -> String {
    let appeal = details
        .iter()
        .find_map(|detail| detail["metadata"]["appeal_url"].as_str())
        .map(|url| format!(" Appeal at {url}"))
        .unwrap_or_default();

    format!("Google suspended this account's Antigravity access for a Terms of Service violation ({message}).{appeal}")
}

/// Spent quota names when it frees and moves on to another account; a bare 429 is not retried, as Google
/// treats a client retrying one as abuse.
fn rate_limited(details: &[Value], status: Option<&str>, message: String) -> Error {
    let wait = details
        .iter()
        .find_map(|detail| {
            detail["retryDelay"]
                .as_str()
                .or(detail["metadata"]["quotaResetDelay"].as_str())
        })
        .and_then(duration);

    match wait {
        Some(wait) => Error::Api {
            status: 429,
            kind: LIMIT_REACHED.into(),
            message,
            retryable: true,
            retry_after: Some(wait),
        },
        None => final_refusal(429, status.unwrap_or("RESOURCE_EXHAUSTED"), message),
    }
}

/// A protobuf duration as Google writes one: `3.5s` or `500ms`.
fn duration(text: &str) -> Option<std::time::Duration> {
    let (number, scale) = match text.strip_suffix("ms") {
        Some(number) => (number, 0.001),
        None => (text.strip_suffix('s')?, 1.0),
    };
    let seconds = number.trim().parse::<f64>().ok()? * scale;

    std::time::Duration::try_from_secs_f64(seconds).ok()
}
