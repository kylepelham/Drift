//! The open conversation: its messages kept in step with the engine's events, drawn in a virtual list.

use std::time::Duration;

use drift_engine::event::Event;
use drift_engine::session::types::{MessageWithParts, Part, PartRow, Role, ToolStatus};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::message_scroller::{MessageScroller, MessageScrollerState};
use gpui_kit::component::text::{TextView, TextViewStyle};
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, App, AppContext as _, Context, Entity, FontWeight, HighlightStyle,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString, StyleRefinement, Styled as _,
    Window, div, prelude::FluentBuilder as _, pulsating_between, px,
};

use crate::bridge::Bridge;
use crate::palette;
use crate::tools;

/// The transcript's column, as Drift's `max-w-3xl`.
pub const COLUMN: f32 = 768.;

pub struct Transcript {
    bridge: Bridge,
    session_id: Option<String>,
    messages: Vec<MessageWithParts>,
    scroller: Entity<MessageScrollerState>,
    running: bool,
    /// Markdown as Drift draws it, with the dark code theme the kit picked.
    style: TextViewStyle,
}

impl Transcript {
    pub fn new(bridge: Bridge, cx: &mut Context<Self>) -> Self {
        Self {
            bridge,
            session_id: None,
            messages: Vec::new(),
            scroller: cx.new(|cx| MessageScrollerState::new(0, cx)),
            running: false,
            style: TextViewStyle {
                inline_code: HighlightStyle {
                    color: Some(palette::accent()),
                    ..Default::default()
                },
                is_dark: true,
                paragraph_gap: gpui_kit::rems(0.7),
                highlight_theme: cx.theme().highlight_theme.clone(),
                ..Default::default()
            },
        }
    }

    pub fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    /// Shows `session_id`, read off the main thread; a newer open wins over a slower older one.
    pub fn open(&mut self, session_id: Option<String>, cx: &mut Context<Self>) {
        self.session_id = session_id.clone();
        self.messages.clear();
        self.running = session_id.as_deref().is_some_and(|id| self.bridge.is_running(id));
        self.scroller.update(cx, |scroller, cx| scroller.reset(0, cx));
        cx.notify();
        let Some(id) = session_id else {
            return;
        };

        let bridge = self.bridge.clone();
        let reading = id.clone();
        let read = cx.background_spawn(async move { bridge.messages(&reading) });
        cx.spawn(async move |this, cx| {
            let messages = read.await;
            this.update(cx, |this, cx| {
                if this.session_id.as_deref() != Some(id.as_str()) {
                    return;
                }
                let count = messages.len();
                this.messages = messages;
                this.scroller.update(cx, |scroller, cx| {
                    scroller.reset(count, cx);
                    scroller.scroll_to_end(cx);
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn set_running(&mut self, running: bool, cx: &mut Context<Self>) {
        if self.running != running {
            self.running = running;
            cx.notify();
        }
    }

    /// Takes in an event for the open conversation; others are not its business.
    pub fn apply(&mut self, event: &Event, cx: &mut Context<Self>) {
        let Some(open) = self.session_id.clone() else {
            return;
        };
        match event {
            Event::MessageCreated { message } if message.session_id == open => {
                self.messages.push(MessageWithParts {
                    info: message.clone(),
                    parts: Vec::new(),
                });
                self.scroller.update(cx, |scroller, cx| {
                    scroller.append(1, cx);
                });
            }
            Event::MessageUpdated { message } if message.session_id == open => {
                if let Some(index) = self.index(&message.id) {
                    self.messages[index].info = message.clone();
                    self.remeasure(index, cx);
                }
            }
            Event::MessageRemoved { session_id, message_id } if *session_id == open => {
                if let Some(index) = self.index(message_id) {
                    self.messages.remove(index);
                    self.scroller.update(cx, |scroller, cx| {
                        scroller.splice(index..index + 1, 0, cx);
                    });
                }
            }
            Event::PartCreated { part } | Event::PartUpdated { part } if part.session_id == open => {
                self.put(part.clone(), cx);
            }
            Event::PartDelta {
                session_id,
                message_id,
                part_id,
                delta,
                offset,
            } if *session_id == open => self.append((message_id, part_id), delta, *offset, cx),
            _ => return,
        }
        cx.notify();
    }

    fn index(&self, message_id: &str) -> Option<usize> {
        self.messages.iter().rposition(|message| message.info.id == message_id)
    }

    fn remeasure(&self, index: usize, cx: &mut Context<Self>) {
        self.scroller.update(cx, |scroller, cx| {
            scroller.remeasure_items(index..index + 1, cx);
        });
    }

    fn put(&mut self, part: PartRow, cx: &mut Context<Self>) {
        let Some(index) = self.index(&part.message_id) else {
            return;
        };
        let parts = &mut self.messages[index].parts;
        match parts.iter_mut().find(|row| row.id == part.id) {
            Some(row) => *row = part,
            None => parts.push(part),
        }
        self.remeasure(index, cx);
    }

    /// Streamed text at `offset` UTF-16 units; what the part already holds is not added twice.
    fn append(&mut self, (message_id, part_id): (&str, &str), delta: &str, offset: usize, cx: &mut Context<Self>) {
        let Some(index) = self.index(message_id) else {
            return;
        };
        let Some(row) = self.messages[index].parts.iter_mut().find(|row| row.id == part_id) else {
            return;
        };
        if let Part::Text { text } | Part::Reasoning { text, .. } = &mut row.part {
            let held = text.encode_utf16().count();
            if offset >= held {
                text.push_str(delta);
            } else {
                let skip = held - offset;
                let rest: String = String::from_utf16_lossy(&delta.encode_utf16().skip(skip).collect::<Vec<_>>());
                text.push_str(&rest);
            }
        }
        self.remeasure(index, cx);
    }

    fn render_message(&self, index: usize, last: bool) -> AnyElement {
        let Some(message) = self.messages.get(index) else {
            return div().into_any_element();
        };
        let body = match message.info.role {
            Role::User => user_message(message),
            Role::Assistant => assistant_message(message, last && self.running, &self.style),
        };
        div()
            .w_full()
            .flex()
            .justify_center()
            .px(px(16.))
            .child(div().w_full().max_w(px(COLUMN)).child(body))
            .into_any_element()
    }
}

impl Render for Transcript {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity();
        let count = self.messages.len();
        let rows = MessageScroller::new("transcript", self.scroller.clone(), move |index, _, cx: &mut App| {
            this.read(cx).render_message(index, index + 1 == count)
        })
        .with_bottom_fade(palette::bg())
        .with_row_style(StyleRefinement::default().pb(px(0.)))
        .with_content_style(StyleRefinement::default().pt(px(20.)).pb(px(24.)));

        div().size_full().min_h_0().child(rows)
    }
}

fn user_message(message: &MessageWithParts) -> AnyElement {
    let mut text = String::new();
    let mut notices = Vec::new();
    for row in &message.parts {
        match &row.part {
            Part::Text { text: typed } => {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(typed);
            }
            Part::File { name, .. } => notices.push(file_chip(name)),
            Part::TaskResult {
                description, outcome, ..
            } => notices.push(notice(&format!("Subagent {outcome}"), description)),
            Part::ProcessExit {
                description, exit_code, ..
            } => {
                let what = exit_code.map_or("Background process stopped".into(), |code| {
                    format!("Background process exited {code}")
                });
                notices.push(notice(&what, description));
            }
            _ => {}
        }
    }

    let column = div().flex().flex_col().items_end().gap(px(6.)).pt(px(12.)).pb(px(8.));
    let column = column.children(notices);
    if text.trim().is_empty() {
        return column.into_any_element();
    }
    column
        .child(
            div()
                .max_w(px(COLUMN * 0.85))
                .rounded(px(8.))
                .border_1()
                .border_color(palette::edge())
                .bg(palette::surface())
                .px(px(12.))
                .py(px(6.))
                .text_size(px(15.))
                .line_height(px(24.75))
                .text_color(palette::ink())
                .child(text),
        )
        .into_any_element()
}

fn notice(what: &str, description: &str) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .text_size(px(12.8))
        .child(div().text_color(palette::ink_faint()).child(what.to_string()))
        .child(
            div()
                .text_color(palette::ink())
                .font_weight(FontWeight::MEDIUM)
                .child(description.to_string()),
        )
        .into_any_element()
}

fn file_chip(name: &str) -> AnyElement {
    div()
        .rounded(px(6.))
        .border_1()
        .border_color(palette::edge())
        .px(px(8.))
        .py(px(2.))
        .text_size(px(12.))
        .text_color(palette::ink_muted())
        .child(name.to_string())
        .into_any_element()
}

fn assistant_message(message: &MessageWithParts, streaming: bool, style: &TextViewStyle) -> AnyElement {
    let mut column = div().flex().flex_col().gap(px(6.)).py(px(4.));
    for row in &message.parts {
        match &row.part {
            Part::Text { text } if !text.trim().is_empty() => column = column.child(markdown(&row.id, text, style)),
            Part::ToolCall { .. } => {
                if let Some(element) = tool_row(&row.id, &row.part) {
                    column = column.child(element);
                }
            }
            Part::File { name, .. } => column = column.child(file_chip(name)),
            _ => {}
        }
    }
    if let Some(error) = &message.info.error {
        column = column.child(
            div()
                .text_size(px(14.))
                .text_color(palette::danger())
                .child(error.clone()),
        );
    }
    if streaming && message.parts.is_empty() {
        column = column.child(thinking());
    }
    column.into_any_element()
}

fn markdown(id: &str, text: &str, style: &TextViewStyle) -> AnyElement {
    div()
        .text_size(px(15.))
        .line_height(px(24.75))
        .text_color(palette::ink())
        .child(
            TextView::markdown(SharedString::from(id.to_string()), text.to_string())
                .style(style.clone())
                .selectable(true)
                .inline_code_style(StyleRefinement::default().bg(gpui_kit::transparent_black()).px(px(0.))),
        )
        .into_any_element()
}

fn tool_row(id: &str, part: &Part) -> Option<AnyElement> {
    let label = tools::label(part)?;
    let Part::ToolCall { status, .. } = part else {
        return None;
    };
    let title_color = match status {
        ToolStatus::Error | ToolStatus::Denied => palette::danger(),
        ToolStatus::Running | ToolStatus::Pending => palette::ink(),
        ToolStatus::Done => palette::ink_muted(),
    };
    let subtitle = div()
        .min_w_0()
        .truncate()
        .text_size(px(12.8))
        .text_color(palette::ink_faint())
        .when(label.mono, |subtitle| subtitle.font_family(palette::CODE_FONT))
        .child(label.subtitle);
    let row = div()
        .flex()
        .items_center()
        .gap(px(8.))
        .h(px(28.))
        .px(px(4.))
        .rounded(px(6.))
        .overflow_hidden()
        .hover(|row| row.bg(palette::hover()))
        .child(
            div()
                .flex_shrink_0()
                .max_w(px(COLUMN * 0.7))
                .truncate()
                .text_size(px(14.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(title_color)
                .child(label.title),
        )
        .child(subtitle);

    if matches!(status, ToolStatus::Running | ToolStatus::Pending) {
        return Some(
            row.with_animation(
                SharedString::from(format!("pulse-{id}")),
                Animation::new(Duration::from_millis(1600))
                    .repeat()
                    .with_easing(pulsating_between(0.45, 1.)),
                |row, delta| row.opacity(delta),
            )
            .into_any_element(),
        );
    }
    Some(row.into_any_element())
}

fn thinking() -> AnyElement {
    div()
        .text_size(px(14.))
        .text_color(palette::ink_faint())
        .child("Thinking")
        .with_animation(
            "thinking",
            Animation::new(Duration::from_millis(1600))
                .repeat()
                .with_easing(pulsating_between(0.35, 1.)),
            |label, delta| label.opacity(delta),
        )
        .into_any_element()
}
