//! Requests as Antigravity's language server writes them with Go's protojson: a message's fields in their declared
//! order, map keys sorted, int64 numbers as strings, whole floats without a fraction, and `, ` between items (this
//! build's spacing).

use std::io;

use serde::ser::{Serialize, SerializeMap, SerializeSeq, Serializer};
use serde_json::{Map, Value};

/// The message a JSON object is, which says its fields' order and what each holds; `Map` is a map or a `Struct`.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Envelope,
    Request,
    Content,
    Part,
    Call,
    Inline,
    Tool,
    Declaration,
    Schema,
    Properties,
    Generation,
    Thinking,
    ToolConfig,
    Calling,
    Map,
}

/// The `Schema` fields protojson writes as strings, being int64.
const INT64: [&str; 6] = [
    "minItems",
    "maxItems",
    "minProperties",
    "maxProperties",
    "minLength",
    "maxLength",
];

/// The envelope's bytes as Antigravity sends them.
pub(super) fn to_vec(envelope: &Value) -> Vec<u8> {
    let mut out = Vec::new();
    let mut serializer = serde_json::Serializer::with_formatter(&mut out, Spaced);
    let node = Node {
        value: envelope,
        kind: Kind::Envelope,
        int64: false,
    };
    node.serialize(&mut serializer).expect("a JSON value serializes");

    out
}

fn fields(kind: Kind) -> &'static [&'static str] {
    match kind {
        Kind::Envelope => &["project", "requestId", "request", "model", "userAgent", "requestType"],
        Kind::Request => &[
            "contents",
            "systemInstruction",
            "tools",
            "toolConfig",
            "labels",
            "generationConfig",
            "sessionId",
        ],
        Kind::Content => &["role", "parts"],
        Kind::Part => &[
            "thought",
            "text",
            "inlineData",
            "functionCall",
            "functionResponse",
            "thoughtSignature",
        ],
        Kind::Call => &["id", "name", "args", "response"],
        Kind::Inline => &["mimeType", "data"],
        Kind::Tool => &["functionDeclarations"],
        Kind::Declaration => &["name", "description", "parameters"],
        Kind::Schema => &[
            "type",
            "format",
            "title",
            "description",
            "nullable",
            "default",
            "items",
            "minItems",
            "maxItems",
            "enum",
            "properties",
            "required",
            "minProperties",
            "maxProperties",
            "minimum",
            "maximum",
            "minLength",
            "maxLength",
            "pattern",
            "anyOf",
        ],
        Kind::Generation => &[
            "temperature",
            "topP",
            "topK",
            "maxOutputTokens",
            "stopSequences",
            "thinkingConfig",
        ],
        Kind::Thinking => &["includeThoughts", "thinkingBudget", "thinkingLevel"],
        Kind::ToolConfig => &["functionCallingConfig"],
        Kind::Calling => &["mode", "allowedFunctionNames"],
        Kind::Properties | Kind::Map => &[],
    }
}

/// What the field `key` of a `kind` holds; a list holds it in each item.
fn child(kind: Kind, key: &str) -> Kind {
    match (kind, key) {
        (Kind::Envelope, "request") => Kind::Request,
        (Kind::Request, "contents" | "systemInstruction") => Kind::Content,
        (Kind::Request, "tools") => Kind::Tool,
        (Kind::Request, "toolConfig") => Kind::ToolConfig,
        (Kind::Request, "generationConfig") => Kind::Generation,
        (Kind::Content, "parts") => Kind::Part,
        (Kind::Part, "functionCall" | "functionResponse") => Kind::Call,
        (Kind::Part, "inlineData") => Kind::Inline,
        (Kind::Tool, "functionDeclarations") => Kind::Declaration,
        (Kind::Declaration, "parameters") | (Kind::Schema, "items" | "anyOf") | (Kind::Properties, _) => Kind::Schema,
        (Kind::Schema, "properties") => Kind::Properties,
        (Kind::Generation, "thinkingConfig") => Kind::Thinking,
        (Kind::ToolConfig, "functionCallingConfig") => Kind::Calling,
        _ => Kind::Map,
    }
}

/// A message's known fields in their order, then any others sorted; a map's keys sorted.
fn ordered(map: &Map<String, Value>, kind: Kind) -> impl Iterator<Item = (&String, &Value)> {
    let known = fields(kind);
    let declared = known.iter().filter_map(|key| map.get_key_value(*key));

    declared.chain(map.iter().filter(move |(key, _)| !known.contains(&key.as_str())))
}

struct Node<'a> {
    value: &'a Value,
    kind: Kind,
    int64: bool,
}

impl Serialize for Node<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.value {
            Value::Object(map) => {
                let mut out = serializer.serialize_map(Some(map.len()))?;
                for (key, value) in ordered(map, self.kind) {
                    let node = Node {
                        value,
                        kind: child(self.kind, key),
                        int64: self.kind == Kind::Schema && INT64.contains(&key.as_str()),
                    };
                    out.serialize_entry(key, &node)?;
                }
                out.end()
            }
            Value::Array(items) => {
                let mut out = serializer.serialize_seq(Some(items.len()))?;
                for value in items {
                    out.serialize_element(&Node { value, ..*self })?;
                }
                out.end()
            }
            Value::Number(number) => number_as_go(number, self.int64, serializer),
            other => other.serialize(serializer),
        }
    }
}

/// An int64 as a string, and a float with nothing after the point as the whole number Go writes.
fn number_as_go<S: Serializer>(number: &serde_json::Number, int64: bool, serializer: S) -> Result<S::Ok, S::Error> {
    if int64 {
        return serializer.serialize_str(&number.to_string());
    }
    match number.as_f64() {
        Some(float) if !number.is_f64() || float.fract() != 0.0 || float.abs() >= 1e21 => number.serialize(serializer),
        Some(float) => serializer.serialize_i64(float as i64),
        None => number.serialize(serializer),
    }
}

/// A small request body as Antigravity writes it: `fields` in the order given, each value with `, ` between items.
pub(super) fn fields_in_order(fields: &[(&str, Value)]) -> Vec<u8> {
    let written: Vec<String> = fields
        .iter()
        .map(|(name, value)| {
            let mut out = Vec::new();
            let mut serializer = serde_json::Serializer::with_formatter(&mut out, Spaced);
            value.serialize(&mut serializer).expect("a JSON value serializes");
            format!("{}:{}", Value::from(*name), String::from_utf8_lossy(&out))
        })
        .collect();

    format!("{{{}}}", written.join(", ")).into_bytes()
}

/// Compact JSON with a space after each comma, as Antigravity's protojson output has.
struct Spaced;

impl serde_json::ser::Formatter for Spaced {
    fn begin_array_value<W: ?Sized + io::Write>(&mut self, writer: &mut W, first: bool) -> io::Result<()> {
        if first { Ok(()) } else { writer.write_all(b", ") }
    }

    fn begin_object_key<W: ?Sized + io::Write>(&mut self, writer: &mut W, first: bool) -> io::Result<()> {
        if first { Ok(()) } else { writer.write_all(b", ") }
    }
}
