//! Scrollbar shared by the terminal history, the settings panel and the font
//! list. A thin track that stays out of the way: the thumb is dim, and it
//! brightens when the track is hovered or dragged.

use crate::ui::theme::{self, color_of};
use gpui::*;

/// Width of the track (hit area) and of the thumb drawn inside it.
pub(crate) const BAR_WIDTH: Pixels = px(8.);
const THUMB_WIDTH: Pixels = px(4.);

/// Track with its thumb at (`top`, `height`), pinned to the right edge of its
/// parent. `active` shows the thumb as dragged.
pub(crate) fn scroll_bar(
    id: impl Into<ElementId>,
    track: Pixels,
    top: Pixels,
    height: Pixels,
    active: bool,
) -> Stateful<Div> {
    let inset = (BAR_WIDTH - THUMB_WIDTH) / 2.;
    div()
        .id(id)
        .group("scroll-bar")
        .absolute()
        .top(px(0.))
        .right(px(0.))
        .w(BAR_WIDTH)
        .h(track)
        .cursor_pointer()
        .hover(|s| s.bg(color_of(theme::HOVER).opacity(0.35)))
        .child(
            div()
                .absolute()
                .top(top)
                .left(inset)
                .w(THUMB_WIDTH)
                .h(height)
                .rounded_full()
                .bg(color_of(if active { theme::MUTED } else { theme::BORDER }))
                .group_hover("scroll-bar", |s| s.bg(color_of(theme::MUTED))),
        )
}

/// Thumb (top, height) for a scrolled list: `max` is the distance between the
/// viewport and the content, `offset` is negative as the view moves down.
pub(crate) fn thumb_for_scroll(track: f32, max: f32, offset: f32, min: f32) -> (f32, f32) {
    let height = (track * track / (track + max)).max(min).min(track);
    let progress = if max > 0. {
        (-offset / max).clamp(0., 1.)
    } else {
        0.
    };
    ((track - height) * progress, height)
}

/// Scroll offset that centres the thumb under `y` (track coordinates).
pub(crate) fn offset_for_thumb(y: f32, track: f32, max: f32, thumb_height: f32) -> Pixels {
    let usable = (track - thumb_height).max(1.);
    let progress = ((y - thumb_height / 2.) / usable).clamp(0., 1.);
    px(-max * progress)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn thumb_tracks_the_scroll_offset() {
        assert_eq!(thumb_for_scroll(100., 300., 0., 10.), (0., 25.));
        assert_eq!(thumb_for_scroll(100., 300., -300., 10.).0, 75.);
        assert_eq!(thumb_for_scroll(100., 10_000., 0., 24.).1, 24.);
    }

    #[::core::prelude::v1::test]
    fn offset_maps_track_ends_to_offset_ends() {
        assert_eq!(offset_for_thumb(0., 100., 300., 25.), px(0.));
        assert_eq!(offset_for_thumb(100., 100., 300., 25.), px(-300.));
    }
}
