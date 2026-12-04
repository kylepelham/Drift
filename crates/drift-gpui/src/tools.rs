//! A tool call's one-line title and subtitle, as Drift's `src/ui/tool-labels.ts` words the common ones.

use drift_engine::session::types::Part;
use serde_json::Value;

pub struct Label {
    pub title: String,
    pub subtitle: String,
    pub mono: bool,
}

/// None for calls Drift never shows as a row (todo lists).
pub fn label(part: &Part) -> Option<Label> {
    let Part::ToolCall { name, input, .. } = part else {
        return None;
    };
    let text = |key: &str| {
        input
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string()
    };
    let file = |key: &str| file_name(&text(key));
    let plain = |title: &str, subtitle: String| Label {
        title: title.into(),
        subtitle,
        mono: false,
    };
    let mono = |title: &str, subtitle: String| Label {
        title: title.into(),
        subtitle,
        mono: true,
    };

    Some(match name.as_str() {
        "todowrite" | "todoread" => return None,
        "bash" => shell(&text("description"), &text("command")),
        "read" => plain("Read", file("filePath")),
        "edit" | "apply_patch" => plain("Edit", file("filePath")),
        "write" => plain("Create", file("filePath")),
        "list" => plain("List", file("path")),
        "glob" => mono("Glob", text("pattern")),
        "grep" => mono("Grep", text("pattern")),
        "webfetch" => mono("Fetch", text("url")),
        "websearch" => plain("Search", text("query")),
        "task" => plain(&agent(&text("subagent_type")), text("description")),
        "skill" => plain(&text("name"), String::new()),
        other => mono(other, preview(input)),
    })
}

fn shell(description: &str, command: &str) -> Label {
    match description {
        "" => Label {
            title: command.lines().next().unwrap_or("Shell").into(),
            subtitle: String::new(),
            mono: true,
        },
        described => Label {
            title: described.into(),
            subtitle: String::new(),
            mono: false,
        },
    }
}

fn agent(name: &str) -> String {
    let mut chars = name.chars();
    chars
        .next()
        .map_or_else(|| "Task".into(), |first| first.to_uppercase().chain(chars).collect())
}

fn file_name(path: &str) -> String {
    path.rsplit(['/', '\\'])
        .find(|piece| !piece.is_empty())
        .unwrap_or(path)
        .to_string()
}

fn preview(input: &Value) -> String {
    let flat = input.to_string();
    flat.chars().take(120).collect()
}
