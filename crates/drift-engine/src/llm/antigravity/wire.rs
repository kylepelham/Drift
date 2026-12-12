//! Requests to the Cloud Code backend as Antigravity's language server sends them (captured from 2.38): the Gemini
//! body inside its envelope, Antigravity's identity, ids and labels, tools in Cloud Code's schema dialect, written as
//! its protojson writes them, and its refusals told apart.

use serde_json::{Map, Value, json};

use super::models::{Backend, backend};
use crate::llm::anthropic::oauth::sha256;
use crate::llm::catalog::Reasoning;
use crate::llm::gemini::{self, body_for, major_version};
use crate::llm::limits::LIMIT_REACHED;
use crate::llm::openai::oauth::random;
use crate::llm::{ChunkStream, Credential, Error, Request};

/// Catalog keys for Antigravity's models are the backend's ids under this prefix.
pub(crate) const PREFIX: &str = "antigravity-";
/// Thinking levels a backend id can end in, lowest first; each is a variant of the model without it.
pub(crate) const LEVELS: [&str; 5] = ["minimal", "low", "medium", "high", "xhigh"];
/// The levels Gemini's `thinkingLevel` takes.
const TIERS: [&str; 4] = ["minimal", "low", "medium", "high"];
/// The block Antigravity's agent requests open their system instruction with.
const IDENTITY: &str = "<identity>\nYou are Antigravity, a powerful agentic AI assistant designed by the Google Deepmind team.\nYou are working with a USER to solve their task.\nThe USER will send you requests, which you must always prioritize addressing. User requests are enclosed within <USER_REQUEST> tags.\n</identity>\n";
/// Where Antigravity says its agent requests come from.
const SOURCE: &str = "CORTEX_TRAJECTORY_SOURCE_CASCADE_CLIENT";
/// The fields of Google's `Schema` Cloud Code takes; any other keyword fails the whole request.
const KEPT: [&str; 19] = [
    "type",
    "format",
    "title",
    "description",
    "nullable",
    "enum",
    "items",
    "properties",
    "required",
    "anyOf",
    "minimum",
    "maximum",
    "minItems",
    "maxItems",
    "minLength",
    "maxLength",
    "pattern",
    "minProperties",
    "maxProperties",
];
/// The formats it takes.
const FORMATS: [&str; 6] = ["date-time", "enum", "int32", "int64", "float", "double"];

/// How much of a refusal's body is read, and how long that may take.
const MAX_ERROR_BODY: usize = 64 * 1024;
const ERROR_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

pub async fn stream(
    request: &Request,
    credential: &Credential,
    timeouts: &crate::llm::http::Timeouts,
) -> Result<ChunkStream, Error> {
    stream_at(&super::client(), super::ENDPOINT, request, credential, timeouts).await
}

pub(super) async fn stream_at(
    client: &super::go_http::Client,
    base: &str,
    request: &Request,
    credential: &Credential,
    timeouts: &crate::llm::http::Timeouts,
) -> Result<ChunkStream, Error> {
    let Credential::OAuth { access, account, .. } = credential else {
        return Err(Error::Unauthenticated(String::new()));
    };
    let project = account.as_deref().unwrap_or(super::FALLBACK_PROJECT);
    let body = envelope(request, project, crate::id::now_ms());
    let url = format!("{base}/v1internal:streamGenerateContent?alt=sse");
    let agent = super::user_agent().await;
    let sent = client.send(super::go_http::Outgoing {
        method: http::Method::POST,
        url: &url,
        agent: &agent,
        headers: vec![
            ("Authorization", format!("Bearer {access}")),
            ("Content-Type", "application/json".into()),
        ],
        body: Some(super::proto::to_vec(&body)),
    });
    let response = tokio::time::timeout(timeouts.headers, sent)
        .await
        .map_err(|_| Error::Transport(format!("no response within {} s", timeouts.headers.as_secs())))??;
    if !response.status.is_success() {
        let (status, headers) = (response.status.as_u16(), response.headers.clone());
        let wait = timeouts.idle.min(ERROR_WAIT);
        let body = tokio::time::timeout(wait, response.bytes(MAX_ERROR_BODY))
            .await
            .ok()
            .flatten();
        let text = String::from_utf8_lossy(&body.unwrap_or_default()).into_owned();

        return Err(refused(status, &text).with_headers(&headers));
    }

    Ok(gemini::stream_events(response.body, timeouts))
}

/// The backend's own id for a request: the catalog model with the chosen thinking level as its suffix.
fn backend_id(request: &Request) -> String {
    let base = request.model.strip_prefix(PREFIX).unwrap_or(&request.model);

    match &request.reasoning {
        Some(Reasoning::Effort { level }) if LEVELS.contains(&level.as_str()) => format!("{base}-{level}"),
        _ => base.to_string(),
    }
}

/// An agent step (it has tools) goes out as Antigravity's `agent` requests do; a one-off such as a title as its
/// `checkpoint` requests do: no identity, labels or output limit.
pub(super) fn envelope(request: &Request, project: &str, now_ms: i64) -> Value {
    let model = backend_id(request);
    let known = backend(&model);
    let agent = !request.tools.is_empty();
    let ids = Ids::new(request);
    let mut inner = body_for(request, &model);

    shape_contents(&mut inner, agent);
    system(&mut inner, request, agent);
    declarations(&mut inner);
    inner["generationConfig"] = generation(request, &model, known.as_ref(), agent);
    if inner["generationConfig"].as_object().is_some_and(Map::is_empty) {
        inner.as_object_mut().unwrap().remove("generationConfig");
    }
    inner["sessionId"] = json!(ids.session);
    let request_id = if agent {
        let last_step = last_step(&inner["contents"]);
        inner["labels"] = labels(&inner["contents"], &ids, known.as_ref(), last_step);
        format!("agent/{}/{now_ms}/{}/{}", ids.root, ids.trajectory, last_step + 1)
    } else {
        format!("checkpoint/{}", uuid(&random(16)))
    };

    json!({
        "project": project,
        "requestId": request_id,
        "request": inner,
        "model": model,
        "userAgent": "antigravity",
        "requestType": if agent { "agent" } else { "checkpoint" },
    })
}

/// Tool results go back as the model's own turn, and an agent step's user turns are enclosed as Antigravity's are.
fn shape_contents(inner: &mut Value, agent: bool) {
    for content in inner["contents"].as_array_mut().into_iter().flatten() {
        if has(content, "functionResponse") {
            content["role"] = json!("model");
        } else if agent && content["role"] == "user" {
            enclose(content);
        }
    }
}

fn has(content: &Value, field: &str) -> bool {
    content["parts"]
        .as_array()
        .is_some_and(|parts| parts.iter().any(|part| part.get(field).is_some()))
}

/// What a prompt says after its request: the local time it was sent, as Antigravity adds to every prompt.
pub(crate) fn sent_at(ms: i64) -> String {
    let utc = time::OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000)
        .unwrap_or(time::OffsetDateTime::UNIX_EPOCH)
        .replace_nanosecond(0)
        .unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
    // Some platforms cannot read the local offset from a threaded program; those say UTC.
    let local = time::UtcOffset::local_offset_at(utc).map_or(utc, |offset| utc.to_offset(offset));
    let written = local
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default();

    format!("{METADATA}\nThe current local time is: {written}.\n</ADDITIONAL_METADATA>")
}

const METADATA: &str = "<ADDITIONAL_METADATA>";

/// The turn's text as one `<USER_REQUEST>` part where its first text part was, then the time it was sent; images and
/// files stay as they are.
fn enclose(content: &mut Value) {
    let Some(parts) = content["parts"].as_array_mut() else {
        return;
    };
    let all: Vec<&str> = parts.iter().filter_map(|part| part["text"].as_str()).collect();
    let (stamps, texts): (Vec<&str>, Vec<&str>) = all.into_iter().partition(|text| text.starts_with(METADATA));
    if texts.is_empty() {
        return;
    }
    let mut text = format!("<USER_REQUEST>\n{}\n</USER_REQUEST>", texts.join("\n\n"));
    if let Some(stamp) = stamps.last() {
        text = format!("{text}\n{stamp}");
    }
    let first = parts.iter().position(|part| part.get("text").is_some()).unwrap_or(0);
    let mut kept: Vec<Value> = Vec::with_capacity(parts.len());
    for (index, part) in parts.drain(..).enumerate() {
        match (index == first, part.get("text").is_some()) {
            (true, _) => kept.push(json!({ "text": text })),
            (false, true) => {}
            (false, false) => kept.push(part),
        }
    }
    *parts = kept;
}

fn system(inner: &mut Value, request: &Request, agent: bool) {
    let text = match (agent, request.system.as_str()) {
        (true, system) => format!("{IDENTITY}{system}"),
        (false, "") => {
            inner.as_object_mut().unwrap().remove("systemInstruction");
            return;
        }
        (false, system) => system.to_string(),
    };
    inner["systemInstruction"] = json!({ "role": "user", "parts": [{ "text": text }] });
}

/// Tool parameters in Cloud Code's `Schema` dialect.
fn declarations(inner: &mut Value) {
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
}

/// Only what Antigravity sends: an agent step's output limit as the model list gives it, and the thinking level the
/// list names (`3` as `HIGH`; one Gemini has no name for, such as xhigh's `100`, as its number). No sampling.
fn generation(request: &Request, model: &str, known: Option<&Backend>, agent: bool) -> Value {
    let mut config = Map::new();
    if agent {
        let limit = known.map_or(u64::from(request.max_tokens), |known| known.output);
        config.insert("maxOutputTokens".into(), json!(limit));
    }
    let listed = known.and_then(|known| known.thinking);
    // Antigravity's own checkpoints (titles and the like) always think at its lowest level.
    if !agent && listed.is_none() && request.reasoning.is_none() {
        config.insert(
            "thinkingConfig".into(),
            json!({ "includeThoughts": true, "thinkingLevel": "LOW" }),
        );
        return Value::Object(config);
    }
    if listed.is_some() || request.reasoning.is_some() || request.show_thinking {
        let level = listed
            .map(level_value)
            .or_else(|| thinking_level(model).map(|level| json!(level.to_ascii_uppercase())));
        let thinking = match level {
            Some(level) => json!({ "includeThoughts": true, "thinkingLevel": level }),
            None => json!({ "includeThoughts": true }),
        };
        config.insert("thinkingConfig".into(), thinking);
    }

    Value::Object(config)
}

fn level_value(level: u64) -> Value {
    match level {
        1 => json!("LOW"),
        2 => json!("MEDIUM"),
        3 => json!("HIGH"),
        other => json!(other),
    }
}

/// Gemini 3 and later name their thinking level in the id (`gemini-3-pro-high`); for one the list does not describe.
fn thinking_level(model: &str) -> Option<&'static str> {
    let level = TIERS
        .into_iter()
        .find(|tier| model.strip_suffix(tier).is_some_and(|rest| rest.ends_with('-')))?;

    major_version(model).is_some_and(|major| major >= 3).then_some(level)
}

/// The model's turns so far (its tool results aside), which number the step this request asks for.
fn model_turns(contents: &Value) -> usize {
    contents
        .as_array()
        .into_iter()
        .flatten()
        .filter(|content| content["role"] == "model" && !has(content, "functionResponse"))
        .count()
}

/// The ids Antigravity keys a conversation by, each derived from Drift's own so every request of one says the same:
/// `sessionId` and the root cascade from the conversation tree, the cascade and its trajectory from the session.
struct Ids {
    session: String,
    root: String,
    cascade: String,
    trajectory: String,
}

impl Ids {
    fn new(request: &Request) -> Self {
        let tree = request.cache_key.as_deref().or(request.connection.as_deref());
        let own = request.connection.as_deref().or(tree);
        let seed = |name: &str, key: Option<&str>| match key {
            Some(key) => sha256(format!("{name}:{key}").as_bytes()).to_vec(),
            None => random(32),
        };
        let session = i64::from_be_bytes(seed("session", tree)[..8].try_into().unwrap());

        Self {
            session: session.to_string(),
            root: uuid(&seed("cascade", tree)),
            cascade: uuid(&seed("cascade", own)),
            trajectory: uuid(&seed("trajectory", own)),
        }
    }
}

fn labels(contents: &Value, ids: &Ids, known: Option<&Backend>, last_step: usize) -> Value {
    let asked = model_turns(contents);
    let mut labels = json!({
        "cascade_id": ids.cascade,
        "last_step_index": last_step.to_string(),
        "request_id": format!("{}-{asked}", ids.trajectory),
        "root_cascade_id": ids.root,
        "trajectory_id": ids.trajectory,
        "trajectory_source": SOURCE,
        "used_claude": "false",
        "used_claude_conservative": "false",
        "used_non_gemini_model": "false",
    });
    if let Some(name) = known.map(|known| &known.model_enum).filter(|name| !name.is_empty()) {
        labels["model_enum"] = json!(name);
    }
    // From a conversation's second prompt on it names the run the previous prompt started, the same for every step.
    let prompts = contents
        .as_array()
        .into_iter()
        .flatten()
        .filter(|content| is_prompt(content))
        .count();
    if prompts > 1 {
        let previous = format!("execution:{}:{}", ids.trajectory, prompts - 1);
        labels["last_execution_id"] = json!(uuid(&sha256(previous.as_bytes())));
    }

    labels
}

/// The index of the newest step, counted as Antigravity counts them: one for each prompt, each reply and each
/// tool call the replies made.
fn last_step(contents: &Value) -> usize {
    let steps: usize = contents
        .as_array()
        .into_iter()
        .flatten()
        .map(|content| {
            let calls = count(content, "functionCall");
            match (is_prompt(content), has(content, "functionResponse")) {
                (true, _) => 1,
                (false, true) => 0,
                (false, false) => 1 + calls,
            }
        })
        .sum();

    steps.saturating_sub(1)
}

/// Something the user sent, not a tool's result.
fn is_prompt(content: &Value) -> bool {
    content["role"] == "user" && !has(content, "functionResponse")
}

fn count(content: &Value, field: &str) -> usize {
    content["parts"]
        .as_array()
        .map_or(0, |parts| parts.iter().filter(|part| part.get(field).is_some()).count())
}

/// A version 4 UUID from 16 or more bytes.
fn uuid(bytes: &[u8]) -> String {
    let mut bytes: [u8; 16] = bytes[..16].try_into().unwrap();
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex = crate::hex_bytes(&bytes);

    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}

/// A JSON Schema in the dialect Cloud Code validates: upper-case types and only the fields it knows.
pub(super) fn schema(value: &Value) -> Value {
    let Value::Object(map) = value else {
        return value.clone();
    };
    let mut out: Map<String, Value> = normalized(map)
        .into_iter()
        .filter(|(key, _)| KEPT.contains(&key.as_str()))
        .map(|(key, value)| {
            let cleaned = match key.as_str() {
                "properties" => properties(&value),
                "items" | "anyOf" => schemas(&value),
                _ => value,
            };
            (key, cleaned)
        })
        .collect();

    adapt(&mut out);
    Value::Object(out)
}

/// Says in Cloud Code's fields what JSON Schema says otherwise: `allOf` folded in, an exclusive bound as a bound,
/// `oneOf` as `anyOf` and `const` as a one-value enum.
fn normalized(map: &Map<String, Value>) -> Map<String, Value> {
    let mut map = map.clone();
    if let Some(Value::Array(parts)) = map.remove("allOf") {
        for part in parts.iter().filter_map(Value::as_object) {
            fold(&mut map, normalized(part));
        }
    }
    for (from, to) in [
        ("exclusiveMinimum", "minimum"),
        ("exclusiveMaximum", "maximum"),
        ("oneOf", "anyOf"),
    ] {
        if let Some(value) = map.remove(from).filter(|value| !value.is_boolean()) {
            map.entry(to).or_insert(value);
        }
    }
    if let Some(value) = map.remove("const") {
        map.entry("enum").or_insert(json!([value]));
    }
    if let Some(Value::Array(branches)) = map.remove("anyOf") {
        any_of(&mut map, branches);
    }

    map
}

/// A `null` branch makes the schema nullable, and a single branch left is the schema itself.
fn any_of(map: &mut Map<String, Value>, branches: Vec<Value>) {
    let count = branches.len();
    let mut real: Vec<Value> = branches.into_iter().filter(|branch| branch["type"] != "null").collect();
    if real.len() < count {
        map.insert("nullable".into(), Value::Bool(true));
    }
    match real.len() {
        0 => {}
        1 => fold(map, normalized(real.pop().unwrap().as_object().unwrap_or(&Map::new()))),
        _ => {
            map.insert("anyOf".into(), Value::Array(real));
        }
    }
}

/// Merges one `allOf` part: its properties and requirements join the schema's, its other fields fill gaps.
fn fold(map: &mut Map<String, Value>, part: Map<String, Value>) {
    for (key, value) in part {
        match (map.get_mut(&key), value) {
            (Some(Value::Object(own)), Value::Object(more)) if key == "properties" => own.extend(more),
            (Some(Value::Array(own)), Value::Array(more)) if key == "required" => own.extend(more),
            (None, value) => {
                map.insert(key, value);
            }
            _ => {}
        }
    }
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

/// Every schema names one type, enum values are strings, `required` names only real properties, a format is one
/// Cloud Code knows, and an array says what it holds.
fn adapt(map: &mut Map<String, Value>) {
    settle_type(map);
    if let Some(Value::Array(values)) = map.get("enum").cloned() {
        let strings = values
            .iter()
            .filter(|value| !value.is_null())
            .map(|value| json!(value.as_str().map_or_else(|| value.to_string(), str::to_string)))
            .collect();
        map.insert("enum".into(), Value::Array(strings));
        map.insert("type".into(), json!("STRING"));
    }
    if let Some(Value::Array(required)) = map.remove("required") {
        let known = map.get("properties").and_then(Value::as_object);
        let real: Vec<Value> = required
            .into_iter()
            .filter(|name| {
                name.as_str()
                    .is_some_and(|name| known.is_some_and(|known| known.contains_key(name)))
            })
            .collect();
        if !real.is_empty() {
            map.insert("required".into(), Value::Array(real));
        }
    }
    if map
        .get("format")
        .is_some_and(|format| !FORMATS.iter().any(|known| format == known))
    {
        map.remove("format");
    }
    if map.get("type").and_then(Value::as_str) == Some("ARRAY") && !map.contains_key("items") {
        map.insert("items".into(), json!({ "type": "STRING" }));
    }
}

/// `type: [x, "null"]` and a lone `null` become `nullable`, an untyped schema takes the type its fields imply,
/// and the type is upper-case.
fn settle_type(map: &mut Map<String, Value>) {
    let kinds: Vec<Value> = match map.remove("type") {
        Some(Value::Array(kinds)) => kinds,
        Some(kind) => vec![kind],
        None => Vec::new(),
    };
    let real: Vec<&str> = kinds
        .iter()
        .filter_map(Value::as_str)
        .filter(|kind| *kind != "null")
        .collect();
    if real.len() < kinds.len() {
        map.insert("nullable".into(), Value::Bool(true));
    }
    let implied = if map.contains_key("properties") {
        "object"
    } else if map.contains_key("items") {
        "array"
    } else {
        "string"
    };
    if real.is_empty() && map.contains_key("anyOf") {
        return;
    }

    let kind = real.first().copied().unwrap_or(implied);
    map.insert("type".into(), json!(kind.to_ascii_uppercase()));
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
