//! The composer: the text box, and under it the agent, model and level, then attach and send or stop.

use gpui_kit::component::input::Textarea;
use gpui_kit::{
    Context, Focusable as _, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, Window, div, prelude::FluentBuilder as _, px, svg,
};

use crate::app::Shell;
use crate::palette;
use crate::transcript::COLUMN;

pub fn render(shell: &mut Shell, window: &mut Window, cx: &mut Context<Shell>) -> impl IntoElement {
    let open = shell.open_session(cx);
    let running = open.as_deref().is_some_and(|id| shell.running.contains(id));
    let ready = open.is_some() || shell.selected_workspace.is_some();
    let placeholder = match (ready, running) {
        (false, _) => "Select a workspace to start",
        (true, true) => "Steer...",
        (true, false) => "Ask anything...",
    };
    if shell.placeholder != placeholder {
        shell.placeholder = placeholder;
        shell
            .composer
            .update(cx, |composer, cx| composer.set_placeholder(placeholder, window, cx));
    }
    let typed = !shell.composer.read(cx).value().trim().is_empty();
    let focused = shell.composer.read(cx).focus_handle(cx).is_focused(window);

    let session = open.as_deref().and_then(|id| shell.session(id));
    let agent = session.map_or("Build".to_string(), |session| capitalized(&session.agent));
    let model = session
        .and_then(|session| session.model.as_ref())
        .map_or("Default".to_string(), |model| {
            shell.bridge.model_name(&model.provider, &model.model)
        });
    let variant = session
        .and_then(|session| session.variant.clone())
        .map_or("Default".to_string(), |variant| capitalized(&variant));

    let send = div()
        .id("send")
        .flex()
        .items_center()
        .justify_center()
        .size(px(28.))
        .rounded(px(6.))
        .cursor_pointer()
        .hover(|button| button.bg(palette::raised()))
        .map(|button| match running && !typed {
            true => button
                .on_click(cx.listener(|shell, _, _, cx| shell.stop(cx)))
                .child(svg().path("icons/square.svg").size(px(12.)).text_color(palette::ink())),
            false => button
                .on_click(cx.listener(|shell, _, window, cx| shell.send(window, cx)))
                .child(svg().path("icons/arrow-up.svg").size(px(16.)).text_color(match typed {
                    true => palette::accent(),
                    false => palette::ink_faint(),
                })),
        });

    let toolbar = div()
        .flex()
        .items_center()
        .gap(px(2.))
        .px(px(10.))
        .pb(px(8.))
        .child(chip(agent))
        .child(chip(model))
        .child(chip(variant))
        .child(div().flex_1())
        .child(icon_button("icons/shield-check.svg"))
        .child(icon_button("icons/paperclip.svg"))
        .child(send);

    div()
        .flex_shrink_0()
        .px(px(16.))
        .pb(px(16.))
        .flex()
        .justify_center()
        .child(
            div()
                .w_full()
                .max_w(px(COLUMN))
                .rounded(px(16.))
                .border_1()
                .border_color(match focused {
                    true => palette::edge_strong(),
                    false => palette::edge(),
                })
                .bg(palette::surface())
                .child(
                    div()
                        .px(px(16.))
                        .pt(px(12.))
                        .pb(px(4.))
                        .text_size(px(14.8))
                        .line_height(px(22.2))
                        .child(Textarea::new(&shell.composer).appearance(false).disabled(!ready)),
                )
                .child(toolbar),
        )
}

fn chip(label: String) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .h(px(24.))
        .px(px(8.))
        .rounded(px(6.))
        .hover(|chip| chip.bg(palette::raised()))
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(palette::ink_muted())
        .child(label)
        .child(
            svg()
                .path("icons/chevron-down.svg")
                .size(px(12.))
                .text_color(palette::ink_faint()),
        )
}

fn icon_button(path: &'static str) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .justify_center()
        .size(px(28.))
        .rounded(px(6.))
        .hover(|button| button.bg(palette::raised()))
        .child(svg().path(path).size(px(14.)).text_color(palette::ink_faint()))
}

fn capitalized(name: &str) -> String {
    let mut chars = name.chars();
    chars
        .next()
        .map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}
