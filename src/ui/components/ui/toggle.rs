//! On/off switch: a pill track with a sliding knob.

use crate::terminal::DEFAULT_FG;
use crate::ui::theme::{self, color_of};
use gpui::*;

const WIDTH: Pixels = px(34.);
const HEIGHT: Pixels = px(18.);
const KNOB: Pixels = px(12.);
const INSET: Pixels = px(3.);

/// The switch alone; the caller adds the click handler.
pub(crate) fn toggle(id: &'static str, on: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .relative()
        .w(WIDTH)
        .h(HEIGHT)
        .rounded_full()
        .cursor_pointer()
        .bg(color_of(if on { theme::ACCENT } else { theme::BORDER }))
        .child(
            div()
                .absolute()
                .top(INSET)
                .left(if on { WIDTH - KNOB - INSET } else { INSET })
                .size(KNOB)
                .rounded_full()
                .bg(color_of(DEFAULT_FG)),
        )
}
