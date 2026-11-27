//! Horizontal slider: a filled track with a round knob. The view owns the drag;
//! the slider only reports where its track was painted.

use crate::terminal::DEFAULT_FG;
use crate::ui::theme::{self, color_of};
use gpui::*;
use std::cell::Cell;
use std::rc::Rc;

const KNOB: f32 = 14.;
const TRACK: f32 = 4.;
const HEIGHT: f32 = 22.;

/// `fraction` is the knob position, 0..=1. `bounds` receives the painted area,
/// to be read back with [`fraction_at`].
pub(crate) fn slider(
    id: &'static str,
    fraction: f32,
    bounds: Rc<Cell<Bounds<Pixels>>>,
) -> Stateful<Div> {
    let fraction = fraction.clamp(0., 1.);
    let bar = |color: u32| {
        div()
            .absolute()
            .left_0()
            .top(px((HEIGHT - TRACK) / 2.))
            .h(px(TRACK))
            .rounded_full()
            .bg(color_of(color))
    };
    div()
        .id(id)
        .relative()
        .flex_1()
        .min_w(px(0.))
        .h(px(HEIGHT))
        .child(
            canvas(move |area, _, _| bounds.set(area), |_, _, _, _| {})
                .absolute()
                .size_full(),
        )
        .child(bar(theme::BORDER).w_full())
        .child(bar(theme::ACCENT).w(relative(fraction)))
        // The knob travels over the track minus its own width.
        .child(
            div()
                .absolute()
                .top(px((HEIGHT - KNOB) / 2.))
                .left_0()
                .right(px(KNOB))
                .child(
                    div()
                        .absolute()
                        .left(relative(fraction))
                        .size(px(KNOB))
                        .rounded_full()
                        .bg(color_of(DEFAULT_FG)),
                ),
        )
}

/// Knob position (0..=1) for a pointer at window x, matching the knob travel.
pub(crate) fn fraction_at(x: Pixels, track: Bounds<Pixels>) -> f32 {
    let travel = f32::from(track.size.width) - KNOB;
    if travel <= 0. {
        return 0.;
    }
    ((f32::from(x - track.origin.x) - KNOB / 2.) / travel).clamp(0., 1.)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn pointer_maps_to_the_knob_travel() {
        let track = Bounds::new(point(px(10.), px(0.)), size(px(114.), px(22.)));
        assert_eq!(fraction_at(px(0.), track), 0.);
        assert_eq!(fraction_at(px(67.), track), 0.5);
        assert_eq!(fraction_at(px(500.), track), 1.);
    }
}
