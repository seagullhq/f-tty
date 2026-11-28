//! Widgets shared by the root view: top bar, tabs and window controls,
//! built on the primitives in [`ui`].

mod tabs;
mod top_bar;
mod ui;
mod window_controls;

pub(crate) use ui::{
    BAR_WIDTH, Combobox, TextInput, bind_text_input_keys, content_card, fraction_at, icon,
    kbd_chord, offset_for_thumb, scroll_bar, slider, thumb_for_scroll, toggle,
};
pub(crate) use window_controls::window_controls;
