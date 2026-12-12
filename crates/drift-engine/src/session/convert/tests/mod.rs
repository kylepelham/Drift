use serde_json::json;

use super::*;
use crate::session::types::{Message, MessageStatus, PartRow, Usage};

mod eligibility;
mod reasoning;
mod tools;

fn target() -> ModelRef {
    ModelRef {
        provider: "anthropic".into(),
        model: "claude".into(),
    }
}

fn messages(transcript: &[MessageWithParts], target: &impl Target) -> Vec<ChatMessage> {
    let mut output = Vec::new();
    append(&mut output, transcript, target);
    output
}

fn message_with(role: Role, status: MessageStatus, parts: Vec<Part>) -> MessageWithParts {
    MessageWithParts {
        info: Message {
            id: "m".into(),
            session_id: "s".into(),
            role,
            status,
            model: Some(target()),
            agent: None,
            usage: Usage::default(),
            cost: 0.0,
            error: None,
            created_at: 0,
            finished_at: None,
            generation_ms: None,
            account: None,
            summary: false,
            ending: None,
            refusal: None,
            cache_miss: None,
            from_agent: false,
        },
        parts: parts
            .into_iter()
            .map(|part| PartRow {
                id: "p".into(),
                message_id: "m".into(),
                session_id: "s".into(),
                provider_signature: None,
                part,
            })
            .collect(),
    }
}

fn message(role: Role, parts: Vec<Part>) -> MessageWithParts {
    message_with(role, MessageStatus::Done, parts)
}

fn call(status: ToolStatus, output: Option<&str>) -> Part {
    Part::ToolCall {
        call_id: "c1".into(),
        name: "read".into(),
        input: json!({ "path": "a" }),
        status,
        title: None,
        output: output.map(Into::into),
        metadata: None,
        started_at: None,
        finished_at: None,
    }
}

#[test]
fn an_antigravity_model_gets_each_typed_prompt_s_send_time_and_others_do_not() {
    let catalog = crate::llm::catalog::Catalog::bundled();
    let antigravity = ModelRef {
        provider: "google".into(),
        model: "antigravity-gemini-4-neon".into(),
    };
    let gemini = ModelRef {
        provider: "google".into(),
        model: "gemini-3-pro".into(),
    };
    let on = |model: &'static str| OnCatalog {
        model: if model == "gemini-3-pro" { &gemini } else { &antigravity },
        catalog: &catalog,
        account: None,
    };
    let typed = message(Role::User, vec![Part::Text { text: "hi".into() }]);
    let nudged = message(Role::User, vec![Part::Nudge { text: "go on".into() }]);
    let texts = |sent: Vec<ChatMessage>| -> Vec<String> {
        sent.into_iter()
            .flat_map(|message| message.blocks)
            .filter_map(|block| match block {
                Block::Text(text) => Some(text),
                _ => None,
            })
            .collect()
    };

    let stamped = texts(messages(std::slice::from_ref(&typed), &on("antigravity-gemini-4-neon")));
    assert_eq!(stamped[0], "hi");
    assert_eq!(stamped[1], crate::llm::antigravity::sent_at(0));
    assert_eq!(texts(messages(&[nudged], &on("antigravity-gemini-4-neon"))), ["go on"]);
    assert_eq!(texts(messages(&[typed], &on("gemini-3-pro"))), ["hi"]);
}
