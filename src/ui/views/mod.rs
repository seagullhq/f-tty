//! Root view: composition of the main window and its resize zones.

mod settings;
pub(crate) mod terminal;

use crate::app::{TabPosition, TerminalView};
use crate::ui::components::content_card;
use crate::ui::theme;
use gpui::prelude::FluentBuilder;
use gpui::*;

/// Invisible edge zone: captures the drag and delegates resizing to the compositor.
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn resize_handle(zone: Div, edge: ResizeEdge) -> Div {
    zone.on_mouse_down(MouseButton::Left, move |_, window, cx| {
        cx.stop_propagation();
        window.start_window_resize(edge);
    })
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
impl TerminalView {
    /// Invisible edges to resize the window without system decorations (CSD):
    /// 6px on the sides, 10px on the corners.
    fn resize_zones(&self) -> Div {
        let edge = px(6.);
        let corner = px(10.);

        let mut zones = div().absolute().top(px(0.)).left(px(0.)).size_full();

        // On Windows caption buttons take the whole top border: no resize
        // zones there.
        if !cfg!(windows) {
            zones = zones
                .child(resize_handle(
                    div()
                        .absolute()
                        .top(px(0.))
                        .left(px(0.))
                        .w_full()
                        .h(edge)
                        .cursor_ns_resize(),
                    ResizeEdge::Top,
                ))
                .child(resize_handle(
                    div()
                        .absolute()
                        .top(px(0.))
                        .left(px(0.))
                        .size(corner)
                        .cursor_nwse_resize(),
                    ResizeEdge::TopLeft,
                ))
                .child(resize_handle(
                    div()
                        .absolute()
                        .top(px(0.))
                        .right(px(0.))
                        .size(corner)
                        .cursor_nesw_resize(),
                    ResizeEdge::TopRight,
                ));
        }

        zones
            .child(resize_handle(
                div()
                    .absolute()
                    .bottom(px(0.))
                    .left(px(0.))
                    .w_full()
                    .h(edge)
                    .cursor_ns_resize(),
                ResizeEdge::Bottom,
            ))
            .child(resize_handle(
                div()
                    .absolute()
                    .top(px(0.))
                    .bottom(px(0.))
                    .left(px(0.))
                    .w(edge)
                    .cursor_ew_resize(),
                ResizeEdge::Left,
            ))
            .child(resize_handle(
                div()
                    .absolute()
                    .top(if cfg!(windows) {
                        theme::BAR_HEIGHT
                    } else {
                        px(0.)
                    })
                    .bottom(px(0.))
                    .right(px(0.))
                    .w(edge)
                    .cursor_ew_resize(),
                ResizeEdge::Right,
            ))
            .child(resize_handle(
                div()
                    .absolute()
                    .bottom(px(0.))
                    .left(px(0.))
                    .size(corner)
                    .cursor_nesw_resize(),
                ResizeEdge::BottomLeft,
            ))
            .child(resize_handle(
                div()
                    .absolute()
                    .bottom(px(0.))
                    .right(px(0.))
                    .size(corner)
                    .cursor_nwse_resize(),
                ResizeEdge::BottomRight,
            ))
    }
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.quit {
            window.remove_window();
            return div();
        }
        // The compositor blurs a rectangle unless told the corners are round.
        // GPUI ignores the call when nothing changed.
        let radius = if window.is_maximized() || window.is_fullscreen() {
            px(0.)
        } else {
            theme::WINDOW_RADIUS
        };
        window.set_client_corner_radii(Corners::all(radius));
        self.layout_panes(window, cx);
        // Built from the last frame's tab positions, which are then collected
        // again as the list is drawn.
        let drag_overlay = self.drag_overlay();
        self.tab_chips.borrow_mut().clear();

        let card = if self.settings_open {
            content_card(self.settings(cx), true)
        } else {
            content_card(terminal::terminal_screen(self, cx), false)
        };

        let body = match self.tabs_position {
            TabPosition::Top => div()
                .flex_1()
                .w_full()
                .min_w(px(0.))
                .min_h(px(0.))
                .flex()
                .flex_col()
                .pl(theme::GAP)
                .pr(theme::GAP)
                .pb(theme::GAP)
                .child(card),
            TabPosition::Bottom => div()
                .flex_1()
                .w_full()
                .min_w(px(0.))
                .min_h(px(0.))
                .flex()
                .flex_col()
                .gap(theme::GAP)
                .pl(theme::GAP)
                .pr(theme::GAP)
                .pb(theme::GAP)
                .child(card)
                .child(self.bottom_tabs(cx)),
            TabPosition::Left => div()
                .flex_1()
                .w_full()
                .min_w(px(0.))
                .min_h(px(0.))
                .flex()
                .gap(theme::GAP)
                .pl(theme::GAP)
                .pr(theme::GAP)
                .pb(theme::GAP)
                .child(self.side_tabs(cx))
                .child(card),
            TabPosition::Right => div()
                .flex_1()
                .w_full()
                .min_w(px(0.))
                .min_h(px(0.))
                .flex()
                .gap(theme::GAP)
                .pl(theme::GAP)
                .pr(theme::GAP)
                .pb(theme::GAP)
                .child(card)
                .child(self.side_tabs(cx)),
        };

        // Il focus deve stare nel body, non nella root: su Windows un elemento
        // con track_focus chiama prevent_default() su ogni mouse down e
        // GPUI 0.2.2 scarta WM_NCLBUTTONDOWN (HTCAPTION), bloccando il drag
        // della titlebar client-side.
        let body = body.track_focus(&self.focus);

        let root = div()
            .on_key_down(cx.listener(Self::on_key))
            // The font picker stops mouse downs inside itself; anything else
            // collapses the dropdown like a normal combobox.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    if this.shell_menu.take().is_some() {
                        cx.notify();
                    }
                    if this.font_picker.is_open() {
                        this.font_picker.close();
                        window.focus(&this.focus, cx);
                        cx.notify();
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| {
                    this.cancel_drag(cx);
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                let Some((x0, w0)) = this.strip_drag else {
                    return;
                };
                if ev.pressed_button != Some(MouseButton::Left) {
                    this.strip_drag = None;
                    return;
                }
                let dx = ev.position.x - x0;
                let width = if this.tabs_position == TabPosition::Left {
                    w0 + dx
                } else {
                    w0 - dx
                };
                this.strip_width = width.max(theme::STRIP_MIN).min(theme::STRIP_MAX);
                cx.notify();
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    if this.strip_drag.take().is_some() {
                        this.save_settings();
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, window, cx| {
                if !this.opacity_drag {
                    return;
                }
                if ev.pressed_button != Some(MouseButton::Left) {
                    return this.end_opacity_drag();
                }
                this.drag_opacity(ev.position.x, window, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.end_opacity_drag()),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.end_opacity_drag()),
            )
            // Terminal drags are followed from the root, so they continue over
            // the bar and tabs and still end when released outside.
            .on_mouse_move(cx.listener(TerminalView::on_terminal_mouse_move))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(TerminalView::on_terminal_mouse_up),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(TerminalView::on_terminal_mouse_up),
            )
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .when(!window.is_maximized() && !window.is_fullscreen(), |d| {
                d.rounded(theme::WINDOW_RADIUS)
            })
            .bg(theme::window_bg())
            .whitespace_nowrap()
            .overflow_hidden()
            .child(self.chrome(window, cx))
            .child(body)
            .children(self.shell_menu(window, cx))
            .children(drag_overlay);

        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        let root = root.child(self.resize_zones());

        root
    }
}
