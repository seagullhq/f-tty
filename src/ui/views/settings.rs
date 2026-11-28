//! Settings panel: font family, tab position, default shell and keyboard shortcuts.

use crate::app::scrollbar::SETTINGS_SCROLLBAR_WIDTH;
use crate::app::{MIN_OPACITY, TabPosition, TerminalView};
use crate::terminal::DEFAULT_FG;
use crate::ui::components::{kbd_chord, slider, toggle};
use crate::ui::theme::{self, color_of};
use gpui::prelude::FluentBuilder;
use gpui::*;

/// Right column of the settings form: bounded, so controls stay compact.
const CONTROL_WIDTH: Pixels = px(300.);

/// Mouse actions stay fixed: they are not keyboard chords.
const MOUSE_BINDS: &[(&str, &str)] = &[
    ("Close tab", "Middle-click on tab"),
    ("Reorder or merge tab", "Drag the tab"),
    ("Move pane", "Ctrl+Shift+drag"),
    ("Open link", "Ctrl+click"),
    ("Open / close settings", "Gear button"),
];

/// One shortcut row: same surface and radius as the other controls, with the
/// keys in a badge like the tab labels.
fn keybind_row(
    index: usize,
    label: &'static str,
    badge: impl IntoElement,
    capturing: bool,
    clickable: bool,
) -> Stateful<Div> {
    div()
        .id(("keybind-row", index))
        .flex()
        .items_center()
        .gap_3()
        .h(px(34.))
        .px(px(10.))
        .bg(theme::fill(if capturing {
            theme::ACTIVE
        } else {
            theme::CHROME
        }))
        .when(clickable && !capturing, |d| {
            d.hover(|s| s.bg(color_of(theme::HOVER)))
        })
        .when(index > 0 && !capturing, |d| {
            d.border_t_1().border_color(color_of(theme::BORDER))
        })
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .truncate()
                .text_color(color_of(theme::MUTED))
                .child(label),
        )
        .child(badge)
}

/// One row: label and hint on the left, control in a compact column.
/// Rows are separated by a hairline.
fn setting_row(label: &'static str, hint: &'static str, control: impl IntoElement) -> Div {
    setting_row_in(label, hint, control, CONTROL_WIDTH)
}

/// `setting_row` with an explicit control column width.
fn setting_row_in(
    label: &'static str,
    hint: &'static str,
    control: impl IntoElement,
    width: Pixels,
) -> Div {
    div()
        .flex()
        .items_start()
        .gap(px(24.))
        .py(px(16.))
        .border_t_1()
        .border_color(color_of(theme::BORDER))
        .child(
            div()
                .flex_none()
                .w(px(180.))
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_sm()
                        .text_color(color_of(DEFAULT_FG))
                        .child(label),
                )
                .child(
                    div()
                        .whitespace_normal()
                        .text_color(color_of(theme::MUTED))
                        .child(hint),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.))
                .max_w(width)
                .child(control),
        )
}

/// Selector icon: rectangle with the band on the tab list side.
fn layout_icon(position: TabPosition) -> Div {
    let icon = div()
        .w(px(12.))
        .h(px(10.))
        .border_1()
        .border_color(color_of(theme::MUTED));
    let band = || div().bg(color_of(theme::MUTED));

    match position {
        TabPosition::Top => icon.flex().flex_col().child(band().w_full().h(px(3.))),
        TabPosition::Bottom => icon
            .flex()
            .flex_col()
            .justify_end()
            .child(band().w_full().h(px(3.))),
        TabPosition::Left => icon.flex().child(band().w(px(3.)).h_full()),
        TabPosition::Right => icon.flex().justify_end().child(band().w(px(3.)).h_full()),
    }
}

impl TerminalView {
    /// Settings content: font family, tab position, default shell and shortcuts.
    pub(crate) fn settings(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        // Remember what this frame drew; the measuring canvas asks for another
        // frame if the real viewport differs, so the thumb appears on open.
        self.settings_metrics.set((
            self.settings_scroll.bounds().size.height,
            self.settings_scroll.max_offset().y,
        ));
        let mut view = div()
            .w_full()
            .px(px(32.))
            .py(px(24.))
            .flex()
            .flex_col()
            .text_xs()
            .child(
                div()
                    .pb(px(16.))
                    .text_lg()
                    .text_color(color_of(DEFAULT_FG))
                    .child("Settings"),
            );

        let mut font_control = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(self.font_picker.render(
                "font-picker",
                self.font.as_str(),
                &self.fonts,
                cx,
                cx.listener(|this, _: &MouseDownEvent, window, cx| {
                    this.toggle_font_picker(window, cx);
                }),
                cx.processor(|this, family: String, window, cx| {
                    this.select_font(family, window, cx);
                }),
            ));
        if self.font.as_str() != crate::FONT {
            font_control = font_control.child(
                div()
                    .id("font-reset")
                    .text_xs()
                    .text_color(color_of(theme::MUTED))
                    .cursor_pointer()
                    .hover(|s| s.text_color(color_of(DEFAULT_FG)))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.select_font(crate::FONT.to_string(), window, cx);
                    }))
                    .child(format!("Reset to default ({})", crate::FONT)),
            );
        }
        view = view.child(setting_row(
            "Font family",
            "Terminal and interface font.",
            font_control,
        ));

        // Stepper: whole pixels, clamped in set_text_size.
        let size = self.text_size;
        let step = |id: &'static str, label: &'static str, delta: f32| {
            div()
                .id(id)
                .flex()
                .items_center()
                .justify_center()
                .w(px(30.))
                .h(px(30.))
                .rounded(theme::CONTROL_RADIUS)
                .bg(theme::fill(theme::CHROME))
                .text_color(color_of(DEFAULT_FG))
                .cursor_pointer()
                .hover(|s| s.bg(color_of(theme::HOVER)))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.set_text_size(this.text_size + delta, window, cx);
                }))
                .child(label)
        };
        let stepper = div()
            .flex()
            .items_center()
            .gap_2()
            .child(step("settings-text-smaller", "−", -1.))
            .child(
                div()
                    .min_w(px(56.))
                    .flex()
                    .justify_center()
                    .text_color(color_of(DEFAULT_FG))
                    .child(format!("{} px", size.round() as i32)),
            )
            .child(step("settings-text-larger", "+", 1.));
        // Same section as the font above: no divider between them.
        view = view.child(
            setting_row(
                "Text size",
                "Size of the terminal text. Line height follows it.",
                stepper,
            )
            .border_t_0()
            .pt_0(),
        );

        let mut positions = div().flex().flex_wrap().gap_1();
        for (i, position) in TabPosition::ALL.into_iter().enumerate() {
            let current = position == self.tabs_position;
            positions = positions.child(
                div()
                    .id(("settings-layout", i))
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(30.))
                    .px(px(10.))
                    .rounded(theme::CONTROL_RADIUS)
                    .bg(theme::fill(if current {
                        theme::ACTIVE
                    } else {
                        theme::CHROME
                    }))
                    .text_color(color_of(if current { DEFAULT_FG } else { theme::MUTED }))
                    .cursor_pointer()
                    .hover(|s| s.bg(color_of(theme::HOVER)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.set_tab_position(position, window, cx);
                    }))
                    .child(layout_icon(position))
                    .child(position.label()),
            );
        }
        view = view.child(setting_row(
            "Tab position",
            "Where the tab list sits.",
            positions,
        ));

        let enabled = self.transparency;
        view = view.child(setting_row(
            "Transparency",
            "Let the desktop show through the window. Text stays opaque.",
            div().flex().child(
                toggle("settings-transparency", enabled).on_click(cx.listener(
                    |this, _, window, cx| {
                        this.transparency = !this.transparency;
                        this.refresh_look(window, cx);
                        this.save_settings();
                    },
                )),
            ),
        ));

        let fraction = (self.opacity - MIN_OPACITY) / (1. - MIN_OPACITY);
        let mut opacity = slider("settings-opacity", fraction, self.opacity_track.clone());
        if enabled {
            opacity = opacity.cursor_pointer().on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                    this.opacity_drag = true;
                    this.drag_opacity(ev.position.x, window, cx);
                }),
            );
        }
        // Dependent rows stay visible, dimmed and inert, while the switch is off.
        view = view.child(
            setting_row(
                "Opacity",
                "Lower values show more of what is behind.",
                div().flex().items_center().gap_3().child(opacity).child(
                    div()
                        .flex_none()
                        .w(px(36.))
                        .text_color(color_of(DEFAULT_FG))
                        .child(format!("{}%", (self.opacity * 100.).round() as i32)),
                ),
            )
            // Same section as the switch above: no divider of its own.
            .border_t_0()
            .pt_0()
            .when(!enabled, |row| row.opacity(0.4)),
        );

        let mut blur = toggle("settings-blur", self.blur);
        if enabled {
            blur = blur.on_click(cx.listener(|this, _, window, cx| {
                this.blur = !this.blur;
                this.refresh_look(window, cx);
                this.save_settings();
            }));
        } else {
            blur = blur.cursor_default();
        }
        view = view.child(
            setting_row(
                "Blur",
                "Frosts what is behind the window, where the system supports it.",
                div().flex().child(blur),
            )
            // Same section as the switch above: no divider of its own.
            .border_t_0()
            .pt_0()
            .when(!enabled, |row| row.opacity(0.4)),
        );

        // Radio group: all shells visible, one selected, applied immediately.
        let mut shells = div()
            .flex()
            .flex_col()
            .rounded(theme::CONTROL_RADIUS)
            .border_1()
            .border_color(color_of(theme::BORDER))
            .overflow_hidden();
        for (i, shell) in self.shells.iter().enumerate() {
            let current = shell.program == self.shell.program;
            let name = shell.name.clone();
            let program = shell.program.clone();
            let shell = shell.clone();
            let radio = div()
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .size(px(14.))
                .rounded_full()
                .border_1()
                .border_color(color_of(if current { theme::ACCENT } else { theme::MUTED }))
                .when(current, |d| {
                    d.child(
                        div()
                            .size(px(8.))
                            .rounded_full()
                            .bg(color_of(theme::ACCENT)),
                    )
                });
            shells = shells.child(
                div()
                    .id(("settings-shell", i))
                    .flex()
                    .items_center()
                    .gap_3()
                    .h(px(34.))
                    .px(px(10.))
                    .when(i > 0, |d| {
                        d.border_t_1().border_color(color_of(theme::BORDER))
                    })
                    .bg(theme::fill(if current {
                        theme::ACTIVE
                    } else {
                        theme::CHROME
                    }))
                    .text_color(color_of(if current { DEFAULT_FG } else { theme::MUTED }))
                    .cursor_pointer()
                    .hover(|s| s.bg(color_of(theme::HOVER)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select_shell(shell.clone(), cx);
                    }))
                    .child(radio)
                    .child(name)
                    .child(div().flex_1())
                    .child(
                        div()
                            .truncate()
                            .text_color(color_of(theme::MUTED))
                            .child(program),
                    ),
            );
        }
        view = view.child(setting_row(
            "Default shell",
            "New tabs use the selected shell.",
            shells,
        ));

        let mut shortcuts = div()
            .flex()
            .flex_col()
            .rounded(theme::CONTROL_RADIUS)
            .border_1()
            .border_color(color_of(theme::BORDER))
            .overflow_hidden();
        for (i, binding) in self.keybinds.entries().iter().enumerate() {
            let capturing = self.rebinding == Some(i);
            let keys = if capturing {
                "Press keys…".to_string()
            } else {
                binding.chord.to_string()
            };
            let badge = div()
                .id(("keybind", i))
                .flex_none()
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.start_rebind(i, window, cx);
                }))
                .child(if capturing {
                    div()
                        .px(px(6.))
                        .py(px(2.))
                        .rounded(theme::CHIP_RADIUS)
                        .bg(color_of(theme::ACCENT))
                        .text_xs()
                        .text_color(color_of(theme::BADGE_BG))
                        .child("Press keys…")
                } else {
                    kbd_chord(&keys)
                });
            shortcuts = shortcuts.child(keybind_row(i, binding.label, badge, capturing, true));
        }
        for (i, (label, keys)) in MOUSE_BINDS.iter().enumerate() {
            let index = self.keybinds.entries().len() + i;
            let badge = div()
                .flex_none()
                .text_xs()
                .text_color(color_of(theme::MUTED))
                .child(*keys);
            shortcuts = shortcuts.child(keybind_row(index, *label, badge, false, false));
        }

        let reset = div()
            .id("keybinds-reset")
            .text_xs()
            .text_color(color_of(theme::MUTED))
            .cursor_pointer()
            .hover(|s| s.text_color(color_of(DEFAULT_FG)))
            .on_click(cx.listener(|this, _, _, cx| {
                this.reset_keybinds(cx);
            }))
            .child("Reset defaults");
        let control = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().flex().justify_end().child(reset))
            .child(shortcuts);
        view = view.child(setting_row_in(
            "Keyboard shortcuts",
            "Click a key to rebind. Esc cancels. Mouse actions are fixed.",
            control,
            px(520.),
        ));

        let mut root = div()
            .id("settings-root")
            .relative()
            .flex_1()
            .w_full()
            .min_w(px(0.))
            .min_h(px(0.))
            .on_mouse_move(cx.listener(TerminalView::on_settings_scrollbar_move))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(TerminalView::on_settings_scrollbar_up),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(TerminalView::on_settings_scrollbar_up),
            )
            .child(
                div()
                    .id("settings-scroll")
                    .absolute()
                    .top(px(0.))
                    .left(px(0.))
                    .size_full()
                    .overflow_y_scroll()
                    .scrollbar_width(SETTINGS_SCROLLBAR_WIDTH)
                    .track_scroll(&self.settings_scroll)
                    .child(view),
            );

        // The scroll handle only knows its bounds after prepaint. Compare them
        // with what we drew and redraw once when the viewport or content changes.
        let metrics = self.settings_metrics.clone();
        let scroll = self.settings_scroll.clone();
        root = root.child(
            canvas(
                move |bounds, window, _| {
                    let drawn = metrics.get();
                    if drawn.0 != bounds.size.height || drawn.1 != scroll.max_offset().y {
                        window.refresh();
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .top(px(0.))
            .left(px(0.))
            .size_full(),
        );

        if let Some(bar) = self.settings_scrollbar() {
            root = root.child(bar.on_mouse_down(
                MouseButton::Left,
                cx.listener(TerminalView::on_settings_scrollbar_down),
            ));
        }

        root
    }
}
