//! Application state and behavior: tabs, input, selection, layout, settings and startup tuning.

pub(crate) mod drag;
pub(crate) mod explorer;
mod input;
pub(crate) mod keybinds;
mod layout;
mod links;
mod notify;
mod panes;
mod prompts;
pub(crate) mod scrollbar;
mod search;
mod selection;
mod settings;
mod tree;
mod window_alpha;
pub(crate) use settings::config_dir;
pub(crate) mod startup;

use crate::terminal::Emulator;
use crate::terminal::pty::Pty;
use crate::terminal::shells::{self, Shell};
use crate::ui::components::{Combobox, fraction_at};
use crate::ui::theme;
use crate::{COLS, ROWS};
use gpui::*;
use keybinds::KeyBinds;
use std::cell::Cell;
use std::ops::{Deref, DerefMut};
use std::rc::Rc;
use std::sync::mpsc::TryRecvError;
use std::time::{Duration, Instant};
use tree::Tree;

/// Output bytes parsed per pane per tick (about 512 KiB, roughly 20 ms of parsing).
const PUMP_BUDGET: usize = 512 * 1024;

/// A finished command pops a notification only if it ran at least this long.
const NOTIFY_AFTER: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum TabPosition {
    Top,
    Bottom,
    Left,
    Right,
}

impl TabPosition {
    pub(crate) const ALL: [Self; 4] = [Self::Top, Self::Bottom, Self::Left, Self::Right];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Top => "Top",
            Self::Bottom => "Bottom",
            Self::Left => "Left",
            Self::Right => "Right",
        }
    }
}

impl Default for TabPosition {
    fn default() -> Self {
        Self::Top
    }
}

/// One terminal session inside a tab: shell, screen and scroll state.
pub(crate) struct Pane {
    pub(crate) id: usize,
    /// Shell tag, for the tab this pane may be dragged into.
    pub(crate) badge: String,
    pub(crate) pty: Option<Pty>,
    pub(crate) emu: Emulator,
    /// Changes on every grid resize: PTY resizes only start when the drag
    /// stops (the latest generation wins).
    pub(crate) resize_seq: u64,
    /// Scrollback lines shown above the screen (0 = bottom).
    pub(crate) scroll: usize,
    /// Accumulator for fractional touchpad deltas.
    pub(crate) scroll_acc: f32,
    /// When the running command was submitted (Enter), until it finishes.
    pub(crate) busy_since: Option<Instant>,
    /// Last size applied to the PTY, used to detect column changes.
    pub(crate) pty_size: (u16, u16),
    /// Window position of the pane's first cell and its size, set on render.
    pub(crate) origin: Point<Pixels>,
    pub(crate) area: Size<Pixels>,
    pub(crate) born: Instant,
    /// The shell ended; the pane is removed on the next pump.
    pub(crate) exited: bool,
}

impl Pane {
    fn spawn(id: usize, shell: &Shell, cwd: Option<&str>) -> Self {
        let mut emu = Emulator::new(COLS, ROWS);
        let pty = match Pty::spawn(COLS as u16, ROWS as u16, &shell.program, cwd) {
            Ok(pty) => Some(pty),
            Err(err) => {
                let msg = format!(
                    "Impossibile avviare la shell \"{}\" ({})\r\n\r\n{}\r\n",
                    shell.name, shell.program, err
                );
                emu.feed(msg.as_bytes());
                None
            }
        };
        Self {
            id,
            badge: shell.badge(),
            pty,
            emu,
            resize_seq: 0,
            scroll: 0,
            scroll_acc: 0.,
            busy_since: None,
            pty_size: (COLS as u16, ROWS as u16),
            origin: point(px(0.), px(0.)),
            area: size(px(1.), px(1.)),
            born: Instant::now(),
            exited: false,
        }
    }
}

/// Most panes one tab can hold: beyond this they become too small to use.
pub(crate) const MAX_PANES: usize = 8;

pub(crate) struct Tab {
    pub(crate) id: usize,
    pub(crate) title: String,
    /// Shell tag shown in the tab (see `Shell::badge`).
    pub(crate) badge: String,
    /// Accent color of the badge, unique among open tabs while possible.
    pub(crate) tint: u32,
    /// A bell rang while the tab was out of sight.
    pub(crate) attention: bool,
    /// Never empty, in creation order.
    pub(crate) panes: Vec<Pane>,
    /// Index of the focused pane in `panes`.
    pub(crate) focus: usize,
    /// How the panes are arranged (leaves are pane ids).
    pub(crate) tree: Tree,
    /// Area the tree fills, set on render (window coordinates).
    pub(crate) rect: tree::Rect,
    /// Only the focused pane is shown, filling the area.
    pub(crate) zoomed: bool,
    /// Typed input goes to every pane of the tab.
    pub(crate) broadcast: bool,
}

/// The tab behaves as its focused pane for everything about a single
/// terminal (`tab.emu`, `tab.scroll`, `tab.pty`, ...).
impl Deref for Tab {
    type Target = Pane;
    fn deref(&self) -> &Pane {
        &self.panes[self.focus]
    }
}

impl DerefMut for Tab {
    fn deref_mut(&mut self) -> &mut Pane {
        &mut self.panes[self.focus]
    }
}

impl Tab {
    fn terminal(id: usize, shell: &Shell, tint: u32, cwd: Option<&str>) -> Self {
        Self::around(id, Pane::spawn(id, shell, cwd), tint)
    }

    /// A tab holding just `pane`.
    fn around(id: usize, pane: Pane, tint: u32) -> Self {
        Self {
            id,
            title: pane.emu.term.display_title(id),
            badge: pane.badge.clone(),
            tint,
            attention: false,
            tree: Tree::Leaf(pane.id),
            panes: vec![pane],
            focus: 0,
            rect: (0., 0., 1., 1.),
            zoomed: false,
            broadcast: false,
        }
    }

    /// After panes were rearranged: focus pane `id` and drop modes that no
    /// longer describe the layout.
    fn settle(&mut self, id: usize) {
        self.focus = self.index_of(id).unwrap_or(0);
        self.zoomed = false;
        self.broadcast = false;
        self.title = self.emu.term.display_title(self.id);
    }

    pub(crate) fn focus_id(&self) -> usize {
        self.panes[self.focus].id
    }

    pub(crate) fn index_of(&self, id: usize) -> Option<usize> {
        self.panes.iter().position(|p| p.id == id)
    }

    /// Opens `pane` next to the focused one (right or below, by `axis`) and
    /// focuses it. False if the tree could not take it.
    fn add_pane(&mut self, pane: Pane, axis: Axis) -> bool {
        if !self.tree.split_leaf(self.focus_id(), pane.id, axis) {
            return false;
        }
        self.panes.push(pane);
        self.focus = self.panes.len() - 1;
        self.zoomed = false;
        true
    }

    /// Takes pane `i` out (never the last one). If it had focus, focus moves
    /// to the previous pane in tree order, else the next.
    fn remove_pane(&mut self, i: usize) -> Pane {
        let (id, focused) = (self.panes[i].id, self.focus_id());
        let order = self.tree.leaves();
        let at = order.iter().position(|l| *l == id).unwrap_or(0);
        let heir = if at > 0 {
            order.get(at - 1)
        } else {
            order.get(at + 1)
        };
        let keep = if id == focused {
            heir.copied().unwrap_or(focused)
        } else {
            focused
        };
        self.tree.remove_leaf(id);
        let pane = self.panes.remove(i);
        self.focus = self.index_of(keep).unwrap_or(0);
        self.zoomed = false;
        pane
    }
}

/// Removes panes whose shell ended, and tabs whose only pane did.
/// True if anything was removed.
fn prune_exited(tabs: &mut Vec<Tab>) -> bool {
    let before: usize = tabs.iter().map(|t| t.panes.len()).sum();
    for tab in tabs.iter_mut() {
        while tab.panes.len() > 1 {
            match tab.panes.iter().position(|p| p.exited) {
                Some(i) => {
                    tab.remove_pane(i);
                }
                None => break,
            }
        }
    }
    tabs.retain(|t| !(t.panes.len() == 1 && t.panes[0].exited));
    before != tabs.iter().map(|t| t.panes.len()).sum::<usize>()
}

pub(crate) use selection::Selection;

pub(crate) struct TerminalView {
    pub(crate) focus: FocusHandle,
    pub(crate) tabs: Vec<Tab>,
    pub(crate) active: usize,
    pub(crate) next_id: usize,
    pub(crate) tabs_position: TabPosition,
    /// Width of the side tab list, changed by dragging its inner edge.
    pub(crate) strip_width: Pixels,
    /// Surface opacity (0.3..=1.0) and blur, from the settings.
    pub(crate) transparency: bool,
    /// Terminal text size in pixels; line height and cell width follow it.
    pub(crate) text_size: f32,
    pub(crate) opacity: f32,
    pub(crate) blur: bool,
    /// Opacity slider drag in progress, and where its track was painted.
    pub(crate) opacity_drag: bool,
    /// What this view last synced with the settings file.
    pub(crate) synced: settings::Synced,
    pub(crate) opacity_track: Rc<Cell<Bounds<Pixels>>>,
    /// Pointer x and strip width when a drag of the edge started.
    pub(crate) strip_drag: Option<(Pixels, Pixels)>,
    pub(crate) shells: Vec<Shell>,
    pub(crate) shell: Shell,
    pub(crate) settings_open: bool,
    pub(crate) cell_width: Pixels,
    pub(crate) line_height: Pixels,
    pub(crate) selection: Option<Selection>,
    pub(crate) selecting: bool,
    /// Pointer position of the selection drag, for scrolling past the edges.
    pub(crate) drag_pos: gpui::Point<Pixels>,
    /// Bumped on every selection drag: only the latest auto-scroll task runs.
    pub(crate) drag_seq: u64,
    /// A tab or pane being dragged.
    pub(crate) drag: Option<drag::Drag>,
    /// Where each tab of the list was last drawn: (tab id, bounds).
    pub(crate) tab_chips: std::rc::Rc<std::cell::RefCell<Vec<(usize, tree::Rect)>>>,
    /// A divider between panes is being dragged.
    pub(crate) split_drag: Option<panes::SplitDrag>,
    /// Every shell ended: the window closes on the next render.
    pub(crate) quit: bool,
    /// Shell picker opened by right-clicking the new-tab button: window
    /// position of the menu.
    pub(crate) shell_menu: Option<Point<Pixels>>,
    /// Last key typed into a pane: the pump wakes fast right after it.
    pub(crate) last_input: Option<Instant>,
    /// Pump ticks in a row without output.
    pub(crate) pump_quiet: u32,
    /// Some pane still has queued output beyond this tick's budget.
    pub(crate) pump_backlog: bool,
    /// The scrollbar thumb is being dragged.
    pub(crate) scrollbar_drag: bool,
    /// Scrollback search bar, when open.
    pub(crate) search: Option<search::Search>,
    /// A left press was sent to the program, so its drag and release are too.
    pub(crate) mouse_reported: bool,
    /// Family used by the terminal grid; changeable from settings.
    pub(crate) font: SharedString,
    pub(crate) fonts: Vec<String>,
    pub(crate) font_picker: Combobox,
    pub(crate) keybinds: KeyBinds,
    /// Index of the shortcut row waiting for a new chord.
    pub(crate) rebinding: Option<usize>,
    /// Keeps the settings panel reachable on small windows.
    pub(crate) settings_scroll: ScrollHandle,
    /// Metrics used for the last drawn settings scrollbar; a `canvas` compares
    /// them with the real bounds so the thumb appears after the first layout.
    pub(crate) settings_metrics: Rc<Cell<(Pixels, Pixels)>>,
    /// The settings scrollbar thumb is being dragged.
    pub(crate) settings_scroll_drag: bool,
}

/// Lowest opacity the slider and the settings file allow.
pub(crate) const MIN_OPACITY: f32 = 0.3;

/// Applies the opacity to the whole window when the platform allows it, and
/// otherwise to the translucent surfaces only (native Wayland). Surfaces are
/// opaque when the window itself fades, so the two never stack.
fn apply_look(window: &mut Window, transparency: bool, opacity: f32, blur: bool) {
    let opacity = if transparency { opacity } else { 1. };
    let whole = window_alpha::apply(window, opacity);
    theme::set_surface_alpha(if whole { 1. } else { opacity });
    window.set_background_appearance(window_look(opacity, blur));
}

/// Window background for the surface opacity: translucent windows show what
/// is behind them, and blur asks the system to frost it where it can.
fn window_look(opacity: f32, blur: bool) -> WindowBackgroundAppearance {
    if opacity < 1. && blur {
        WindowBackgroundAppearance::Blurred
    } else {
        WindowBackgroundAppearance::Transparent
    }
}

impl TerminalView {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        window.set_window_title("ftty");

        let mut synced = settings::Synced::default();
        let saved = settings::load(&mut synced);
        let shells = shells::available();
        let shell = if saved.shell.is_empty() {
            None
        } else {
            shells
                .iter()
                .find(|shell| shell.program == saved.shell)
                .cloned()
        }
        .or_else(|| shells::default_shell(&shells))
        .expect("no shell available");

        // Single timer for pumping output: no blocked UI threads. Its period
        // depends on what is happening (see `pump_poll_ms`).
        cx.spawn(async move |this, cx| {
            loop {
                let Ok(poll) = this.update(cx, |view, _| view.pump_poll_ms()) else {
                    break;
                };
                cx.background_executor()
                    .timer(Duration::from_millis(poll))
                    .await;
                if this.update(cx, |view, cx| view.pump(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();

        apply_look(window, saved.transparency, saved.opacity, saved.blur);
        let fonts = window.text_system().all_font_names();
        let font_family = if saved.font.is_empty() || !fonts.contains(&saved.font) {
            crate::FONT.to_string()
        } else {
            saved.font.clone()
        };
        let font_size = px(saved.text_size);
        let cell_width = Self::measure_cell_width(font(font_family.clone()), font_size, window);
        // TextStyle::default() uses phi() = 1.618034.
        let line_height = font_size * 1.618034;

        Self {
            focus,
            tabs: vec![Tab::terminal(
                1,
                &shell,
                layout::pick_tint(&[]),
                explorer::startup_dir().as_deref(),
            )],
            active: 0,
            next_id: 2,
            tabs_position: saved.tabs_position,
            strip_width: px(saved.strip)
                .max(crate::ui::theme::STRIP_MIN)
                .min(crate::ui::theme::STRIP_MAX),
            strip_drag: None,
            transparency: saved.transparency,
            text_size: saved.text_size,
            opacity: saved.opacity,
            blur: saved.blur,
            opacity_drag: false,
            synced,
            opacity_track: Default::default(),
            shells,
            shell,
            settings_open: false,
            cell_width,
            line_height,
            selection: None,
            drag_pos: Default::default(),
            drag_seq: 0,
            drag: None,
            tab_chips: Default::default(),
            selecting: false,
            split_drag: None,
            quit: false,
            shell_menu: None,
            last_input: None,
            pump_quiet: 0,
            pump_backlog: false,
            scrollbar_drag: false,
            search: None,
            mouse_reported: false,
            font: font_family.into(),
            fonts,
            font_picker: Combobox::new("Search fonts…", cx),
            keybinds: saved.keybinds,
            rebinding: None,
            settings_scroll: ScrollHandle::new(),
            settings_metrics: Rc::new(Cell::new((px(0.), px(0.)))),
            settings_scroll_drag: false,
        }
    }

    /// Width of one grid cell for the given family; fall back to 1px when the
    /// text system cannot shape the font (e.g. an unavailable family).
    fn measure_cell_width(family: Font, font_size: Pixels, window: &Window) -> Pixels {
        let run = TextRun {
            len: 1,
            font: family,
            color: black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let width = window
            .text_system()
            .shape_line("M".into(), font_size, &[run], None)
            .width;
        if width > px(0.) { width } else { px(1.) }
    }

    /// Writes the current choices to the user config file (best effort).
    pub(crate) fn save_settings(&mut self) {
        let saved = settings::SavedSettings {
            tabs_position: self.tabs_position,
            shell: self.shell.program.clone(),
            font: self.font.to_string(),
            strip: self.strip_width.into(),
            transparency: self.transparency,
            text_size: self.text_size,
            opacity: self.opacity,
            blur: self.blur,
            keybinds: self.keybinds.clone(),
        };
        if let Err(err) = settings::save(&mut self.synced, &saved) {
            eprintln!("ftty: settings not saved: {err}");
        }
    }

    /// Opens or closes the font dropdown, moving focus into or out of it.
    pub(crate) fn toggle_font_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.font_picker.is_open() {
            self.font_picker.close();
            window.focus(&self.focus, cx);
        } else {
            self.font_picker.open(&self.font, &self.fonts, cx);
            let handle = self.font_picker.focus_handle(cx);
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    /// Applies a font family to new renders and re-aligns the grid to it.
    pub(crate) fn select_font(
        &mut self,
        family: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.font_picker.close();
        window.focus(&self.focus, cx);
        if self.font == family {
            cx.notify();
            return;
        }
        self.font = family.clone().into();
        let font_size = px(self.text_size);
        self.cell_width = Self::measure_cell_width(font(family), font_size, window);
        self.selection = None;
        self.save_settings();
        cx.notify();
    }

    /// Changes the terminal text size; the cell width is re-measured and the
    /// line height follows on the next layout.
    pub(crate) fn set_text_size(&mut self, size: f32, window: &mut Window, cx: &mut Context<Self>) {
        let size = size.clamp(9., 24.);
        if size == self.text_size {
            return;
        }
        self.text_size = size;
        let font_size = px(size);
        self.cell_width = Self::measure_cell_width(font(self.font.to_string()), font_size, window);
        self.selection = None;
        self.save_settings();
        cx.notify();
    }

    /// Applies the current transparency choices to the window. Not saved: the
    /// caller saves once the change is final.
    pub(crate) fn refresh_look(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        apply_look(window, self.transparency, self.opacity, self.blur);
        cx.notify();
    }

    /// Moves the opacity slider to the pointer, in steps of 1%.
    pub(crate) fn drag_opacity(&mut self, x: Pixels, window: &mut Window, cx: &mut Context<Self>) {
        let fraction = fraction_at(x, self.opacity_track.get());
        let opacity = ((MIN_OPACITY + fraction * (1. - MIN_OPACITY)) * 100.).round() / 100.;
        if opacity != self.opacity {
            self.opacity = opacity;
            self.refresh_look(window, cx);
        }
    }

    /// Ends a slider drag and saves the value it reached.
    pub(crate) fn end_opacity_drag(&mut self) {
        if std::mem::take(&mut self.opacity_drag) {
            self.save_settings();
        }
    }

    /// Changes the tab list side. The window keeps its size: the terminal
    /// absorbs the bar, except when the window falls under the new minimum.
    pub(crate) fn set_tab_position(
        &mut self,
        position: TabPosition,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selection = None;
        self.selecting = false;
        if position != self.tabs_position {
            self.tabs_position = position;
            if !window.is_maximized() && !window.is_fullscreen() {
                let current = window.bounds().size;
                let min = layout::min_size(position);
                if current.width < min.width || current.height < min.height {
                    window.resize(size(
                        current.width.max(min.width),
                        current.height.max(min.height),
                    ));
                }
            }
            self.save_settings();
        }
        cx.notify();
    }

    /// Drains chunks from all panes and notifies on output or title changes.
    /// Pump period in ms: 1 ms right after a key or while output is queued,
    /// 8 ms while output flows, 25 ms once the terminal has been quiet for
    /// about 1.2 s.
    pub(crate) fn pump_poll_ms(&self) -> u64 {
        let typing = self
            .last_input
            .is_some_and(|t| t.elapsed() < Duration::from_millis(300));
        if typing || self.pump_backlog {
            1
        } else if self.pump_quiet < 150 {
            8
        } else {
            25
        }
    }

    /// Returns true when any pane produced output (or an event) this tick.
    fn pump(&mut self, cx: &mut Context<Self>) -> bool {
        let mut any = false;
        let mut backlog_any = false;
        let mut active_received = false;
        let mut title_changed = false;
        let window_away = cx.active_window().is_none();
        for (i, tab) in self.tabs.iter_mut().enumerate() {
            let hidden = i != self.active || self.settings_open;
            let away = hidden || window_away;
            let Tab {
                panes,
                focus,
                id,
                title,
                attention,
                ..
            } = tab;
            let mut received = false;
            for (j, pane) in panes.iter_mut().enumerate() {
                let history_before = pane.emu.term.evicted + pane.emu.term.history_len() as u64;
                let mut dsr: Option<Vec<u8>> = None;
                let mut gone = false;
                let mut taken = 0usize;
                let mut backlog = false;
                if let Some(pty) = &pane.pty {
                    loop {
                        // Budget per tick: a flood of output must not hold the
                        // UI thread; the rest waits for the next tick, which
                        // renders in between.
                        if taken >= PUMP_BUDGET {
                            backlog = true;
                            break;
                        }
                        match pty.rx.try_recv() {
                            Ok(chunk) => {
                                taken += chunk.len();
                                pane.emu.feed(&chunk);
                                if pane.emu.term.dsr_pending {
                                    pane.emu.term.dsr_pending = false;
                                    let (row, col) = pane.emu.term.cursor;
                                    dsr =
                                        Some(format!("\x1b[{};{}R", row + 1, col + 1).into_bytes());
                                }
                                received = true;
                            }
                            Err(TryRecvError::Empty) => break,
                            Err(TryRecvError::Disconnected) => {
                                gone = true;
                                break;
                            }
                        }
                    }
                }
                // ConPTY keeps its output pipe open after the shell exits, so
                // EOF alone never arrives on Windows. Poll the child process.
                backlog_any |= backlog;
                // Output still queued after an exit must be shown first.
                if !gone && !backlog {
                    if let Some(pty) = &mut pane.pty {
                        if pty.exit_status().is_some() {
                            gone = true;
                        }
                    }
                }
                if gone {
                    // Only a quick *failed* start stays on screen so its error
                    // can be read. A clean `exit` closes even if typed at once.
                    let quick_failure = pane
                        .pty
                        .as_mut()
                        .and_then(|pty| pty.exit_status())
                        .is_some_and(|status| !status.success())
                        && pane.born.elapsed() < Duration::from_secs(2);
                    pane.pty = None;
                    received = true;
                    if quick_failure {
                        pane.emu.feed(b"\r\n[process exited]\r\n");
                    } else {
                        pane.exited = true;
                    }
                }
                // Rispondi al DSR fuori dal borrow dell'emulatore: altrimenti
                // ConPTY resta in attesa e la shell su Windows non parte.
                if let Some(response) = dsr {
                    if let Some(pty) = &mut pane.pty {
                        let _ = pty.write(&response);
                    }
                }
                if std::mem::take(&mut pane.emu.term.bell) && hidden {
                    *attention = true;
                    received = true;
                }
                if let Some(text) = pane.emu.term.clipboard.take() {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
                // Notifications: shown when the user is not looking at this tab.
                if let Some(text) = pane.emu.term.notice.take() {
                    if away {
                        *attention = hidden;
                        received = true;
                        notify::send(title, &text);
                    }
                }
                if std::mem::take(&mut pane.emu.term.done) {
                    // Only commands submitted with Enter count: the prompt that
                    // follows shell startup also reports "done".
                    if let Some(since) = pane.busy_since.take() {
                        if hidden {
                            *attention = true;
                            received = true;
                        }
                        if away && since.elapsed() >= NOTIFY_AFTER {
                            notify::send(title, "Command finished");
                        }
                    }
                }
                // Counts evicted lines too: at the history cap the length stops
                // growing while lines keep moving.
                let term = &pane.emu.term;
                let added = (term.evicted + term.history_len() as u64)
                    .saturating_sub(history_before) as usize;
                if pane.scroll > 0 && added > 0 {
                    // The text in view stays put while output arrives.
                    pane.scroll = (pane.scroll + added).min(pane.emu.term.history_len());
                }
                if j == *focus {
                    let new_title = pane.emu.term.display_title(*id);
                    if new_title != *title {
                        *title = new_title;
                        title_changed = true;
                    }
                }
            }
            if !hidden {
                *attention = false;
            }
            if received {
                any = true;
            }
            if received && i == self.active {
                active_received = true;
            }
        }
        if self.drop_stale_selection() {
            active_received = true;
        }
        self.pump_backlog = backlog_any;
        self.pump_quiet = if any {
            0
        } else {
            self.pump_quiet.saturating_add(1)
        };
        let closed = self.close_exited();
        if active_received || title_changed || closed {
            cx.notify();
        }
        any
    }

    /// Drops panes whose shell ended, then tabs left empty; the window
    /// closes when nothing is left. True if anything changed.
    fn close_exited(&mut self) -> bool {
        let active_id = self.tabs.get(self.active).map(|t| t.id);
        if !prune_exited(&mut self.tabs) {
            return false;
        }
        self.quit = self.tabs.is_empty();
        self.active = self
            .tabs
            .iter()
            .position(|t| Some(t.id) == active_id)
            .unwrap_or_else(|| self.active.min(self.tabs.len().saturating_sub(1)));
        self.selection = None;
        self.selecting = false;
        true
    }

    pub(crate) fn open_tab(&mut self, cx: &mut Context<Self>) {
        let shell = self.shell.clone();
        self.open_tab_with(&shell, cx);
    }

    /// Opens a tab running `shell`, in the directory of the current tab.
    pub(crate) fn open_tab_with(&mut self, shell: &Shell, cx: &mut Context<Self>) {
        let used: Vec<u32> = self.tabs.iter().map(|t| t.tint).collect();
        let cwd = self
            .tabs
            .get(self.active)
            .and_then(|t| t.emu.term.cwd.clone());
        self.shell_menu = None;
        self.tabs.push(Tab::terminal(
            self.next_id,
            shell,
            layout::pick_tint(&used),
            cwd.as_deref(),
        ));
        self.next_id += 1;
        self.active = self.tabs.len() - 1;
        self.settings_open = false;
        self.selection = None;
        self.selecting = false;
        cx.notify();
    }

    /// Shows/hides settings in the terminal area.
    pub(crate) fn toggle_settings(&mut self, cx: &mut Context<Self>) {
        self.settings_open = !self.settings_open;
        self.selection = None;
        self.selecting = false;
        self.rebinding = None;
        self.settings_scroll_drag = false;
        self.end_opacity_drag();
        cx.notify();
    }

    /// Arms the settings row `index` to capture the next chord.
    pub(crate) fn start_rebind(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.font_picker.close();
        window.focus(&self.focus, cx);
        self.rebinding = Some(index);
        cx.notify();
    }

    pub(crate) fn reset_keybinds(&mut self, cx: &mut Context<Self>) {
        self.keybinds.reset();
        self.rebinding = None;
        self.save_settings();
        cx.notify();
    }

    /// Sets the shell used by new tabs.
    pub(crate) fn select_shell(&mut self, shell: Shell, cx: &mut Context<Self>) {
        self.shell = shell;
        self.save_settings();
        cx.notify();
    }

    pub(crate) fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        self.tabs.remove(index);
        startup::release_free_pages();
        self.selection = None;
        self.selecting = false;
        if self.tabs.is_empty() {
            window.remove_window();
            return;
        }
        self.active = layout::active_after_close(self.active, index, self.tabs.len());
        cx.notify();
    }

    pub(crate) fn cycle_tab(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.tabs.len() < 2 {
            return;
        }
        self.active = (self.active as isize + delta).rem_euclid(self.tabs.len() as isize) as usize;
        self.settings_open = false;
        self.selection = None;
        self.selecting = false;
        cx.notify();
    }

    /// Aligns every pane of the active tab to its share of the terminal
    /// area, and records where each one sits for mouse hit-testing. The PTY
    /// receives SIGWINCH only when resizing stops, to avoid redrawing the
    /// shell on every pixel during the drag.
    pub(crate) fn layout_panes(&mut self, window: &Window, cx: &mut Context<Self>) {
        let area = self.terminal_area(window);
        let base = self.content_origin();
        // GPUI paints each text row snapped to device pixels: rows, highlights
        // and hit tests must use that same height or they drift apart.
        self.line_height = window.pixel_snap(px(self.text_size) * 1.618_034);
        let (cell, line) = (self.cell_width, self.line_height);
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        tab.rect = (
            f32::from(base.x),
            f32::from(base.y),
            f32::from(area.width),
            f32::from(area.height),
        );
        let rects = if tab.zoomed {
            // Only the focused pane is shown; the rest keep their last size.
            vec![(tab.focus_id(), tab.rect)]
        } else {
            tab.tree.layout(tab.rect, f32::from(theme::SPLIT_GAP)).panes
        };
        let mut resizes = Vec::new();
        for (id, (x, y, w, h)) in rects {
            let Some(pane) = tab.panes.iter_mut().find(|p| p.id == id) else {
                continue;
            };
            pane.origin = point(px(x), px(y));
            pane.area = size(px(w), px(h));
            let inner = size(
                pane.area.width - theme::PANE_INSET * 2.,
                pane.area.height - theme::PANE_INSET * 2.,
            );
            let cols = ((inner.width / cell).floor() as usize).max(1);
            let rows = ((inner.height / line).floor() as usize).max(1);
            if pane.emu.term.cols == cols && pane.emu.term.rows == rows {
                continue;
            }
            pane.emu.term.resize(cols, rows);
            pane.scroll = pane.scroll.min(pane.emu.term.history_len());
            pane.resize_seq += 1;
            resizes.push((pane.id, pane.resize_seq, (cols as u16, rows as u16)));
        }
        if resizes.is_empty() {
            return;
        }
        self.selection = None;
        self.selecting = false;
        for (id, seq, target) in resizes {
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(120))
                    .await;
                let _ = this.update(cx, |view, _| view.apply_pty_resize(id, seq, target));
            })
            .detach();
        }
    }

    fn apply_pty_resize(&mut self, id: usize, seq: u64, size: (u16, u16)) {
        if let Some(tab) = self
            .tabs
            .iter_mut()
            .flat_map(|tab| tab.panes.iter_mut())
            .find(|pane| pane.id == id)
        {
            if tab.resize_seq == seq {
                if let Some(pty) = &mut tab.pty {
                    let _ = pty.resize(size.0, size.1);
                    tab.pty_size = size;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tab whose shell cannot start: no process, but real panes.
    fn dead_shell() -> Shell {
        Shell {
            name: "none".into(),
            program: "/nonexistent/shell".into(),
        }
    }

    /// Tab with `extra` more panes, each split to the right of the last.
    fn tab(id: usize, extra: usize) -> Tab {
        let shell = dead_shell();
        let mut tab = Tab::terminal(id, &shell, 0, None);
        for k in 0..extra {
            assert!(tab.add_pane(Pane::spawn(100 + k, &shell, None), Axis::Horizontal));
        }
        tab
    }

    #[::core::prelude::v1::test]
    fn a_new_pane_takes_focus_and_a_place_in_the_tree() {
        let mut t = tab(1, 0);
        assert!(t.add_pane(Pane::spawn(2, &dead_shell(), None), Axis::Horizontal));
        t.focus = 0;
        // Split the first pane downwards: a column nested inside the row.
        assert!(t.add_pane(Pane::spawn(3, &dead_shell(), None), Axis::Vertical));
        assert_eq!(t.focus_id(), 3);
        assert_eq!(t.tree.leaves(), vec![1, 3, 2]);
        assert_eq!(t.tree.path_to(3), Some(vec![0, 1]));
        assert!(!t.zoomed);
    }

    #[::core::prelude::v1::test]
    fn removing_moves_focus_to_the_previous_pane_in_tree_order() {
        let mut t = tab(1, 2); // 1 | 100 | 101, focus on 101
        t.remove_pane(2);
        assert_eq!((t.focus_id(), t.tree.leaves()), (100, vec![1, 100]));
        t.focus = 0; // pane 1: nothing before it, the next one inherits
        t.remove_pane(0);
        assert_eq!(
            (t.panes.len(), t.focus_id(), t.tree),
            (1, 100, Tree::Leaf(100))
        );
        // Removing an unfocused pane leaves focus on the same pane.
        let mut t = tab(1, 2);
        t.focus = 1;
        t.remove_pane(0);
        assert_eq!(t.focus_id(), 100);
    }

    #[::core::prelude::v1::test]
    fn exited_panes_close_then_empty_tabs_then_nothing_is_left() {
        let mut tabs = vec![tab(1, 1), tab(2, 0)];
        tabs[0].panes[0].exited = true; // one of two panes
        assert!(prune_exited(&mut tabs));
        assert_eq!((tabs.len(), tabs[0].panes.len()), (2, 1));
        assert_eq!(tabs[0].tree, Tree::Leaf(100));
        tabs[1].panes[0].exited = true; // the only pane of a tab
        assert!(prune_exited(&mut tabs));
        assert_eq!(tabs.len(), 1);
        tabs[0].panes[0].exited = true;
        assert!(prune_exited(&mut tabs) && tabs.is_empty());
        assert!(!prune_exited(&mut tabs));
    }
}
