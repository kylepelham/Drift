//! The sidebar: workspaces with their conversations, newest first, and Settings at the foot.

use drift_engine::session::types::Session;
use gpui_kit::{
    AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, WindowControlArea, div, img, prelude::FluentBuilder as _, px, rgb,
    svg,
};

use crate::app::{Shell, WorkspaceEntry};
use crate::palette;

pub const WIDTH: f32 = 256.;

pub fn render(shell: &Shell, cx: &mut Context<Shell>) -> impl IntoElement {
    let open = shell.open_session(cx);
    let list = shell
        .workspaces
        .iter()
        .map(|entry| workspace(shell, entry, open.as_deref(), cx))
        .collect::<Vec<_>>();

    div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .w(px(WIDTH))
        .h_full()
        .bg(palette::surface())
        .border_r_1()
        .border_color(palette::edge_soft())
        .child(
            div()
                .id("sidebar-top")
                .flex()
                .items_center()
                .flex_shrink_0()
                .h(px(48.))
                .pl(px(16.))
                .pr(px(10.))
                .window_control_area(WindowControlArea::Drag)
                .child(
                    div()
                        .flex_1()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette::ink_faint())
                        .child("Workspaces"),
                )
                .child(top_icon("icons/search.svg"))
                .child(top_icon("icons/archive.svg"))
                .child(top_icon("icons/plus.svg")),
        )
        .child(
            div()
                .id("sidebar-list")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px(px(8.))
                .pb(px(8.))
                .children(list),
        )
        .child(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(10.))
                .h(px(44.))
                .mx(px(8.))
                .mb(px(4.))
                .px(px(8.))
                .rounded(px(6.))
                .hover(|row| row.bg(palette::hover()))
                .child(
                    svg()
                        .path("icons/settings.svg")
                        .size(px(16.))
                        .text_color(palette::ink_muted()),
                )
                .child(
                    div()
                        .text_size(px(14.))
                        .text_color(palette::ink_muted())
                        .child("Settings"),
                ),
        )
}

fn top_icon(path: &'static str) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .justify_center()
        .size(px(26.))
        .ml(px(4.))
        .rounded(px(6.))
        .hover(|button| button.bg(palette::raised()))
        .child(svg().path(path).size(px(14.)).text_color(palette::ink_faint()))
}

fn workspace(shell: &Shell, entry: &WorkspaceEntry, open: Option<&str>, cx: &mut Context<Shell>) -> AnyElement {
    let id = entry.info.id.clone();
    let chosen = open.is_none() && shell.selected_workspace.as_deref() == Some(id.as_str());
    let header = div()
        .id(SharedString::from(format!("ws-{id}")))
        .flex()
        .items_center()
        .gap(px(10.))
        .h(px(40.))
        .px(px(8.))
        .rounded(px(6.))
        .cursor_pointer()
        .when(chosen, |row| row.bg(palette::selected()))
        .hover(|row| row.bg(palette::hover()))
        .on_click(cx.listener(move |shell, _, window, cx| shell.new_chat(id.clone(), window, cx)))
        .child(workspace_tile(entry))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(14.))
                .text_color(palette::ink())
                .child(entry.info.name.clone()),
        );

    let hidden = entry.sessions.len().saturating_sub(entry.shown);
    let rows = entry
        .sessions
        .iter()
        .take(entry.shown)
        .map(|session| session_row(shell, session, open == Some(session.id.as_str()), cx))
        .collect::<Vec<_>>();
    let more = (hidden > 0).then(|| {
        let id = entry.info.id.clone();
        div()
            .id(SharedString::from(format!("more-{id}")))
            .flex()
            .items_center()
            .h(px(28.))
            .px(px(8.))
            .rounded(px(6.))
            .cursor_pointer()
            .text_size(px(12.))
            .text_color(palette::ink_faint())
            .hover(|row| row.text_color(palette::ink_muted()))
            .on_click(cx.listener(move |shell, _, _, cx| shell.show_more(&id, cx)))
            .child(format!("Load {} more", hidden.min(10)))
    });

    div()
        .flex()
        .flex_col()
        .gap(px(2.))
        .mb(px(10.))
        .child(header)
        .children(rows)
        .children(more)
        .into_any_element()
}

fn workspace_tile(entry: &WorkspaceEntry) -> AnyElement {
    if let Some(icon) = &entry.icon {
        return img(icon.clone()).size(px(20.)).rounded(px(5.)).into_any_element();
    }
    let letter = entry.info.name.chars().next().unwrap_or('?').to_uppercase().to_string();
    div()
        .flex()
        .items_center()
        .justify_center()
        .size(px(20.))
        .rounded(px(5.))
        .bg(tile_color(&entry.info.name))
        .text_size(px(10.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(palette::ink())
        .child(letter)
        .into_any_element()
}

/// A muted colour picked by the name, so a workspace keeps its tile colour.
fn tile_color(name: &str) -> gpui_kit::Hsla {
    const TILES: [u32; 6] = [0x4b3a6e, 0x2f5d57, 0x6b4a32, 0x34506e, 0x5d3550, 0x4d5a2e];
    let hash = name
        .bytes()
        .fold(0u32, |hash, byte| hash.wrapping_mul(31).wrapping_add(byte.into()));
    rgb(TILES[hash as usize % TILES.len()]).into()
}

fn session_row(shell: &Shell, session: &Session, open: bool, cx: &mut Context<Shell>) -> AnyElement {
    let id = session.id.clone();
    let running = shell.running.contains(&session.id);
    let title = match session.title.as_str() {
        "" => "New chat".to_string(),
        title => title.to_string(),
    };
    div()
        .id(SharedString::from(format!("s-{id}")))
        .flex()
        .items_center()
        .gap(px(8.))
        .h(px(32.))
        .pl(px(8.))
        .pr(px(6.))
        .rounded(px(6.))
        .cursor_pointer()
        .when(open, |row| row.bg(palette::selected()))
        .hover(|row| row.bg(palette::hover()))
        .on_click(cx.listener(move |shell, _, window, cx| shell.open(Some(id.clone()), window, cx)))
        .when(running, |row| {
            row.child(div().size(px(6.)).flex_shrink_0().rounded_full().bg(palette::accent()))
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(13.44))
                .text_color(palette::ink())
                .when(open, |title| title.font_weight(FontWeight::MEDIUM))
                .child(title),
        )
        .child(
            div()
                .flex_shrink_0()
                .text_size(px(10.4))
                .text_color(palette::ink_faint().opacity(0.75))
                .child(age(session.updated_at)),
        )
        .into_any_element()
}

fn age(updated_at: i64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as i64);
    let seconds = (now - updated_at).max(0) / 1000;
    match seconds {
        0..60 => "Just now".into(),
        60..3600 => format!("{}m ago", seconds / 60),
        3600..86_400 => format!("{}h ago", seconds / 3600),
        _ => format!("{}d ago", seconds / 86_400),
    }
}
