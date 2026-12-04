//! Drift's default dark base (drift-charcoal in `src/styles/app.css`), its fonts, and the kit theme set to match.

use gpui_kit::component::theme::{Theme, ThemeMode};
use gpui_kit::{App, Hsla, px, rgb, rgba};

pub const UI_FONT: &str = "Segoe UI Variable Text";
pub const CODE_FONT: &str = "Cascadia Code";

pub fn bg() -> Hsla {
    rgb(0x181818).into()
}
pub fn surface() -> Hsla {
    rgb(0x1f1f1f).into()
}
pub fn raised() -> Hsla {
    rgb(0x282828).into()
}
pub fn edge() -> Hsla {
    rgb(0x303030).into()
}
pub fn edge_soft() -> Hsla {
    rgba(0x303030a6).into()
}
pub fn edge_strong() -> Hsla {
    rgb(0x454545).into()
}
pub fn ink() -> Hsla {
    rgb(0xececec).into()
}
pub fn ink_muted() -> Hsla {
    rgb(0xababab).into()
}
pub fn ink_faint() -> Hsla {
    rgb(0x7d7d7d).into()
}
pub fn accent() -> Hsla {
    rgb(0xf3a25f).into()
}
pub fn danger() -> Hsla {
    rgb(0xf07e7e).into()
}
pub fn selected() -> Hsla {
    rgba(0x282828cc).into()
}
pub fn hover() -> Hsla {
    rgba(0x28282899).into()
}

pub fn apply(cx: &mut App) {
    Theme::change(ThemeMode::Dark, None, cx);
    Theme::update(cx, |theme| {
        theme.font_family = UI_FONT.into();
        theme.mono_font_family = CODE_FONT.into();
        theme.mono_font_size = px(13.);
        let colors = &mut theme.colors;
        colors.background = bg();
        colors.foreground = ink();
        colors.border = edge();
        colors.input = edge();
        colors.muted = raised();
        colors.muted_foreground = ink_muted();
        colors.accent = raised();
        colors.accent_foreground = ink();
        colors.primary = accent();
        colors.primary_foreground = rgb(0x111111).into();
        colors.link = accent();
        colors.link_hover = accent();
        colors.link_active = accent();
        colors.caret = ink();
        colors.selection = rgba(0xf3a25f40).into();
        colors.ring = edge_strong();
        colors.popover = surface();
        colors.popover_foreground = ink();
        colors.scrollbar = rgba(0x00000000).into();
        colors.scrollbar_thumb = rgba(0xffffff26).into();
        colors.scrollbar_thumb_hover = rgba(0xffffff40).into();
        colors.table = bg();
        colors.table_even = bg();
        colors.table_hover = raised();
        colors.table_row_border = edge();
        colors.table_head = surface();
        colors.table_head_foreground = ink();
    });
}
