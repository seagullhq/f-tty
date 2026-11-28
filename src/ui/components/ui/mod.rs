//! Primitive building blocks: icon, card, text input and combobox.

use crate::ui::theme::{self, color_of};
use gpui::prelude::FluentBuilder;
use gpui::*;

mod combobox;
mod kbd;
mod scrollbar;
mod slider;
mod text_input;
mod toggle;

pub(crate) use combobox::Combobox;
pub(crate) use kbd::kbd_chord;
pub(crate) use scrollbar::{BAR_WIDTH, offset_for_thumb, scroll_bar, thumb_for_scroll};
pub(crate) use slider::{fraction_at, slider};
pub(crate) use text_input::{TextInput, bind_keys as bind_text_input_keys};
pub(crate) use toggle::toggle;

/// Monochrome Heroicons icon, tinted with the theme color.
pub(crate) fn icon(path: &'static str, size: f32, color: u32) -> Svg {
    svg()
        .path(path)
        .w(px(size))
        .h(px(size))
        .text_color(color_of(color))
}

/// Rounded surface a few pixels inside the window edge. The terminal grid and
/// the settings panel are both hosted in one. The terminal is `padded: false`:
/// its panes run to the card border and keep their own inset.
pub(crate) fn content_card(content: impl IntoElement, padded: bool) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .w_full()
        .min_w(px(0.))
        .min_h(px(0.))
        .when(padded, |d| {
            d.px(theme::CONTENT_PADDING)
                .pt(theme::CONTENT_TOP)
                .pb(theme::CONTENT_PADDING)
        })
        .bg(theme::card_bg())
        .border_1()
        .border_color(theme::fill(theme::BORDER))
        .rounded(theme::SURFACE_RADIUS)
        .child(content)
}
