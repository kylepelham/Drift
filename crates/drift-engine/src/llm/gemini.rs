//! Gemini generateContent over SSE, for the Gemini API, Vertex through `stream_from`, and Antigravity sign-ins.

use std::collections::{HashMap, HashSet};

use futures_util::StreamExt;
use serde_json::{Value, json};

use super::catalog::Reasoning;
use super::sse;
use super::{Block, ChatMessage, Chunk, ChunkStream, Credential, Error, Request, Role, StopReason};
use crate::session::types::{Refusal, Usage};

/// Finishes Gemini ends a sound request with now and then; a fresh attempt recovers, as opencode found.
const MALFORMED: [&str; 2] = ["MALFORMED_FUNCTION_CALL", "MALFORMED_RESPONSE"];

/// Retried within the turn's usual budget; the broken attempt's output is never used.
fn malformed(reason: &str) -> Error {
    Error::Api {
        status: super::STREAMED,
        kind: reason.to_ascii_lowercase(),
        message: format!("Gemini stopped with {reason}"),
        retryable: true,
        retry_after: None,
    }
}

const DEFAULT_BASE_URL: &str = "https://generativelanguage.googleapis.com/v1beta";

#[derive(Clone, Debug)]
pub struct Gemini {
    base_url: String,
    client: reqwest::Client,
    pub timeouts: super::http::Timeouts,
}

impl Default for Gemini {
    fn default() -> Self {
        Self::new(DEFAULT_BASE_URL)
    }
}

impl Gemini {
    pub fn new(base_url: &str) -> Self {
        Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            client: super::http::client(),
            timeouts: super::http::Timeouts::default(),
        }
    }

    pub async fn stream(&self, request: &Request, credential: &Credential) -> Result<ChunkStream, Error> {
        let url = format!(
            "{}/models/{}:streamGenerateContent?alt=sse",
            self.base_url, request.model
        );

        let http = match credential {
            Credential::ApiKey { key } => self.client.post(url).header("x-goog-api-key", key),
            Credential::OAuth { .. } => {
                return super::antigravity::stream(request, credential, &self.timeouts).await;
            }
            Credential::Ambient { .. } => return Err(Error::Unauthenticated(String::new())),
        };

        stream_from(http, request, &self.timeouts).await
    }
}

/// Sends a generateContent request already addressed and authorised (the Gemini API or Vertex) and reads its events.
pub(super) async fn stream_from(
    http: reqwest::RequestBuilder,
    request: &Request,
    timeouts: &super::http::Timeouts,
) -> Result<ChunkStream, Error> {
    stream_body(http, &body(request), timeouts, api_error).await
}

/// Sends a built generateContent body and reads its events; `refused` reads a failed response's body.
async fn stream_body(
    http: reqwest::RequestBuilder,
    body: &Value,
    timeouts: &super::http::Timeouts,
    refused: fn(u16, &str) -> Error,
) -> Result<ChunkStream, Error> {
    stream_sent(http.header("accept", "text/event-stream").json(body), timeouts, refused).await
}

/// Reads the events of a request that already carries its body and headers.
async fn stream_sent(
    http: reqwest::RequestBuilder,
    timeouts: &super::http::Timeouts,
    refused: fn(u16, &str) -> Error,
) -> Result<ChunkStream, Error> {
    let response = super::http::send(http, timeouts).await?;
    let status = response.status();
    if !status.is_success() {
        let headers = response.headers().clone();
        let text = super::http::bounded_body(response, timeouts).await;

        return Err(refused(status.as_u16(), &text).with_headers(&headers));
    }

    Ok(stream_events(response.bytes_stream(), timeouts))
}

/// The chunks of an answer's event stream, however its bytes were read.
pub(super) fn stream_events<S, E>(bytes: S, timeouts: &super::http::Timeouts) -> ChunkStream
where
    S: futures_util::Stream<Item = Result<bytes::Bytes, E>> + Send + 'static,
    E: 'static,
    sse::StreamError: From<E>,
{
    let mut state = StreamState::default();
    let events = sse::events(bytes, timeouts.idle);
    Box::pin(events.flat_map(move |event| {
        let items: Vec<Result<Chunk, Error>> = match event {
            Err(error) => vec![Err(Error::Transport(error.to_string()))],
            Ok(event) => match state.chunks(&event.data) {
                Ok(chunks) => chunks.into_iter().map(Ok).collect(),
                Err(error) => vec![Err(error)],
            },
        };
        futures_util::stream::iter(items)
    }))
}

fn body(request: &Request) -> Value {
    body_for(request, &request.model)
}

/// The body for `model`, the name the backend knows the request's model by.
pub(super) fn body_for(request: &Request, model: &str) -> Value {
    let mut names: HashMap<String, String> = HashMap::new();
    let mut contents: Vec<Value> = request
        .messages
        .iter()
        .flat_map(|message| isolate_responses(content(message, &mut names)))
        .collect();
    if validates_call_signatures(model) {
        contents
            .iter_mut()
            .filter(|content| content["role"] == "model")
            .for_each(sign_unsigned_calls);
    }
    let mut body = json!({
        "contents": contents,
        "generationConfig": { "maxOutputTokens": request.max_tokens },
    });

    if !request.system.is_empty() {
        body["systemInstruction"] = json!({ "parts": [{ "text": request.system }] });
    }
    if !request.tools.is_empty() {
        let declarations: Vec<Value> = request
            .tools
            .iter()
            .map(|tool| {
                json!({
                    "name": tool.name,
                    "description": tool.description,
                    "parametersJsonSchema": tool.parameters()
                })
            })
            .collect();
        body["tools"] = json!([{ "functionDeclarations": declarations }]);
        if request.no_tool_calls {
            body["toolConfig"] = json!({ "functionCallingConfig": { "mode": "NONE" } });
        }
    }

    let config = &mut body["generationConfig"];
    match &request.reasoning {
        Some(Reasoning::Budget { tokens }) => {
            config["thinkingConfig"] = json!({ "thinkingBudget": tokens, "includeThoughts": true });
        }
        Some(Reasoning::Effort { level }) => {
            config["thinkingConfig"] = json!({ "thinkingLevel": level, "includeThoughts": true });
        }
        None if request.show_thinking => config["thinkingConfig"] = json!({ "includeThoughts": true }),
        None => {}
    }

    let sampling = [
        ("temperature", request.temperature.map(Value::from)),
        ("topP", request.top_p.map(Value::from)),
        ("topK", request.top_k.map(Value::from)),
    ];
    for (key, value) in sampling {
        if let Some(value) = value {
            config[key] = value;
        }
    }

    body
}

/// Tool results need the function's name, which only the earlier call carries; `names` remembers it.
fn content(message: &ChatMessage, names: &mut HashMap<String, String>) -> Value {
    let role = match message.role {
        Role::User => "user",
        Role::Assistant => "model",
    };
    let mut parts: Vec<Value> = Vec::new();

    for block in &message.blocks {
        let first = parts.len();
        match block.unsigned() {
            Block::Signed { .. } => unreachable!("unsigned blocks cannot be signed"),
            Block::Text(text) | Block::Reminder(text) => parts.push(json!({ "text": text })),
            Block::Image { mime, base64 } => parts.push(json!({ "inlineData": { "mimeType": mime, "data": base64 } })),
            Block::Reasoning { text, signature, .. } => {
                let mut part = json!({ "text": text, "thought": true });
                if let Some(signature) = signature {
                    part["thoughtSignature"] = json!(signature);
                }
                parts.push(part);
            }
            Block::Pdf { base64 } => {
                parts.push(json!({ "inlineData": { "mimeType": "application/pdf", "data": base64 } }));
            }
            Block::Stored { .. } | Block::Effort(_) => {}
            Block::ToolUse { id, name, input } => {
                names.insert(id.clone(), name.clone());
                parts.push(json!({ "functionCall": { "id": id, "name": name, "args": input } }));
            }
            Block::ToolResult {
                call_id,
                content,
                is_error,
            } => {
                let name = names.get(call_id).cloned().unwrap_or_default();
                let key = if *is_error { "error" } else { "output" };
                let response = json!({ "id": call_id, "name": name, "response": { key: content } });
                parts.push(json!({ "functionResponse": response }));
            }
        }
        if let (Block::Signed { signature, .. }, Some(part)) = (block, parts.get_mut(first)) {
            part["thoughtSignature"] = json!(signature);
        }
    }

    json!({ "role": role, "parts": parts })
}

/// Gemini refuses a function-response turn that carries anything else, so the rest follows in a user turn of its own.
fn isolate_responses(content: Value) -> Vec<Value> {
    let parts = content["parts"].as_array().cloned().unwrap_or_default();
    let (responses, rest): (Vec<Value>, Vec<Value>) = parts
        .into_iter()
        .partition(|part| part.get("functionResponse").is_some());
    if responses.is_empty() || rest.is_empty() {
        return vec![content];
    }

    let role = &content["role"];
    vec![
        json!({ "role": role, "parts": responses }),
        json!({ "role": role, "parts": rest }),
    ]
}

/// Google's documented placeholder for a call whose signature is unknown, such as one another model made.
const SKIP_SIGNATURE: &str = "skip_thought_signature_validator";

/// Gemini 3 and later refuse a replayed call without a thought signature; 1.x and 2.x take one.
fn validates_call_signatures(model: &str) -> bool {
    major_version(model).is_some_and(|major| major >= 3)
}

/// The generation a `gemini-<n>...` model belongs to.
pub(super) fn major_version(model: &str) -> Option<u32> {
    let name = model.rsplit('/').next().unwrap_or(model);
    let version: String = name
        .strip_prefix("gemini-")?
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();

    version.parse().ok()
}

/// Calls before the reply's first signed one get the placeholder; parallel calls after a signed one need none.
fn sign_unsigned_calls(content: &mut Value) {
    let calls = content["parts"]
        .as_array_mut()
        .into_iter()
        .flatten()
        .filter(|part| part.get("functionCall").is_some());
    for call in calls {
        if call.get("thoughtSignature").is_some() {
            return;
        }
        call["thoughtSignature"] = json!(SKIP_SIGNATURE);
    }
}

pub(super) fn api_error(status: u16, text: &str) -> Error {
    let parsed: Value = serde_json::from_str(text).unwrap_or_default();
    let kind = parsed["error"]["status"].as_str().unwrap_or("api_error").to_string();
    let message = super::error_message(text);
    // An invalid key comes as 400 INVALID_ARGUMENT, named only in the details.
    let key_invalid = parsed["error"]["details"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|detail| detail["reason"] == "API_KEY_INVALID");
    match status {
        401 | 403 => Error::Unauthenticated(message),
        _ if key_invalid => Error::Unauthenticated(message),
        _ => Error::api(status, kind, message),
    }
}

#[derive(Default)]
struct StreamState {
    open: Option<Open>,
    called_tools: bool,
    /// Call ids this reply used; Gemini can repeat one, and each call needs its own.
    call_ids: HashSet<String>,
    /// Google's filter answered in the model's place; nothing after it is the model's.
    filtered: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Open {
    Text,
    Thought,
}

impl StreamState {
    fn chunks(&mut self, data: &str) -> Result<Vec<Chunk>, Error> {
        let mut value: Value = serde_json::from_str(data).map_err(|e| Error::Malformed(e.to_string()))?;
        // Cloud Code wraps each event in `response`.
        if value["response"].is_object() {
            value = value["response"].take();
        }
        if value["error"].is_object() {
            return Err(api_error(super::STREAMED, data));
        }

        let mut out = Vec::new();
        let candidate = &value["candidates"][0];
        for part in candidate["content"]["parts"].as_array().into_iter().flatten() {
            if self.filtered {
                break;
            }
            out.extend(self.part(part));
        }
        if self.filtered {
            return Ok(out);
        }
        out.extend(usage(&value["usageMetadata"]));
        out.extend(blocked(&value["promptFeedback"]));

        if let Some(reason) = candidate["finishReason"].as_str() {
            if MALFORMED.contains(&reason) {
                return Err(malformed(reason));
            }
            out.extend(self.close());
            out.push(Chunk::Stop(match reason {
                "MAX_TOKENS" => StopReason::MaxTokens,
                "STOP" if self.called_tools => StopReason::ToolUse,
                "STOP" => StopReason::EndTurn,
                "SAFETY" | "RECITATION" | "BLOCKLIST" | "PROHIBITED_CONTENT" | "SPII" | "IMAGE_SAFETY" => {
                    StopReason::Refused
                }
                _ => StopReason::Other,
            }));
        }

        Ok(out)
    }

    fn part(&mut self, part: &Value) -> Vec<Chunk> {
        let signature = part["thoughtSignature"].as_str();
        if part["functionCall"].is_object() {
            return self.call(&part["functionCall"], signature);
        }

        let mut out = Vec::new();
        let text = match (part["text"].as_str(), signature) {
            (Some(text), _) => text,
            (None, Some(_)) => "",
            _ => return out,
        };

        let kind = if part["thought"].as_bool().unwrap_or(false) {
            Open::Thought
        } else {
            Open::Text
        };
        if kind == Open::Text && self.open != Some(Open::Text) && text.starts_with(FILTERED) {
            self.filtered = true;
            out.extend(self.close());
            out.extend(filter_refusal(text));
            return out;
        }
        if self.open != Some(kind) || signature.is_some() {
            out.extend(self.close());
            out.push(if kind == Open::Thought {
                Chunk::ReasoningStart
            } else {
                Chunk::TextStart
            });
            self.open = Some(kind);
        }
        out.push(if self.open == Some(Open::Thought) {
            Chunk::ReasoningDelta(text.into())
        } else {
            Chunk::TextDelta(text.into())
        });
        if let Some(signature) = signature {
            out.push(Chunk::PartSignature(signature.into()));
            out.extend(self.close());
        }

        out
    }

    /// A whole call: its id (a fresh one when Gemini gave none or repeated one), name, arguments and signature.
    fn call(&mut self, call: &Value, signature: Option<&str>) -> Vec<Chunk> {
        let mut out = self.close();
        self.called_tools = true;
        let id = match call["id"].as_str().filter(|id| !id.is_empty()) {
            Some(id) if self.call_ids.insert(id.to_string()) => id.to_string(),
            _ => crate::id::new("call"),
        };
        let arguments = Some(&call["args"]).filter(|args| !args.is_null());

        out.push(Chunk::ToolUseStart {
            id,
            name: call["name"].as_str().unwrap_or_default().into(),
        });
        out.push(Chunk::ToolInputDelta(
            arguments.map_or_else(|| "{}".into(), Value::to_string),
        ));
        out.extend(signature.map(|signature| Chunk::PartSignature(signature.into())));
        out.push(Chunk::BlockStop);

        out
    }

    /// Closes only the open block; signatures have already been attached to their own parts.
    fn close(&mut self) -> Vec<Chunk> {
        let mut out = Vec::new();
        if self.open.take().is_some() {
            out.push(Chunk::BlockStop);
        }

        out
    }
}

fn usage(usage: &Value) -> Option<Chunk> {
    let count = |key: &str| usage[key].as_u64().unwrap_or(0);
    let cache_read = count("cachedContentTokenCount");

    usage.is_object().then(|| {
        Chunk::Usage(Usage {
            input: count("promptTokenCount").saturating_sub(cache_read),
            output: count("candidatesTokenCount") + count("thoughtsTokenCount"),
            cache_read,
            cache_write: 0,
        })
    })
}

/// A prompt Gemini's safety filter blocked comes with no candidate at all, only this feedback.
/// Cloud Code's filter answers in the model's place with this text, then ends the stream without a finish reason.
const FILTERED: &str = "This request was blocked by Gemini";

/// The filter's words as the refusal's explanation, its Markdown links as their text.
fn filter_refusal(text: &str) -> Vec<Chunk> {
    let mut plain = String::new();
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        let Some((label, after)) = rest[open + 1..].split_once("](") else {
            break;
        };
        let Some(close) = after.find(')') else {
            break;
        };
        plain.push_str(&rest[..open]);
        plain.push_str(label);
        rest = &after[close + 1..];
    }
    plain.push_str(rest);
    let refusal = Refusal {
        category: None,
        explanation: Some(plain.trim().to_string()),
        model: None,
    };

    vec![Chunk::Refusal(refusal), Chunk::Stop(StopReason::Refused)]
}

fn blocked(feedback: &Value) -> Vec<Chunk> {
    let Some(reason) = feedback["blockReason"].as_str() else {
        return Vec::new();
    };
    let refusal = Refusal {
        category: Some(reason.into()),
        explanation: feedback["blockReasonMessage"].as_str().map(str::to_string),
        model: None,
    };

    vec![Chunk::Refusal(refusal), Chunk::Stop(StopReason::Refused)]
}

#[cfg(test)]
mod tests;
