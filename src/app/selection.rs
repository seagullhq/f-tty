//! Scrollback navigation and text selection.

use crate::app::TerminalView;
use crate::terminal::Term;
use crate::ui::theme::{SELECTION, color_of};
use crate::ui::views::terminal::text::line_len;
use gpui::*;
use std::time::Duration;

/// A selection end, anchored to the buffer so it follows the text.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Point {
    /// `Term::evicted` + buffer line index.
    pub(crate) line: u64,
    pub(crate) col: usize,
    /// Pointer on the right half of the cell.
    pub(crate) right: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Mode {
    Char,
    Word,
    Line,
}

pub(crate) struct Selection {
    pub(crate) anchor: Point,
    pub(crate) cursor: Point,
    pub(crate) mode: Mode,
    /// Text selected when the drag ended: if the program rewrites those
    /// cells, the highlight is dropped instead of pointing at other text.
    pub(crate) text: String,
}

/// (line, column) boundaries; the end column is exclusive.
type Span = ((u64, usize), (u64, usize));

/// Characters that end a double-click word.
const SEPARATORS: &str = ",|:\"'`()[]{}<>│";

impl TerminalView {
    /// Positive lines = go back in history, negative = return to the present.
    pub(crate) fn scroll_active(&mut self, lines: f32, cx: &mut Context<Self>) {
        if self.settings_open {
            return;
        }
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        let target = apply_scroll(
            tab.scroll,
            tab.emu.term.history_len(),
            lines,
            &mut tab.scroll_acc,
        );
        if target != tab.scroll {
            tab.scroll = target;
            cx.notify();
        }
    }

    pub(crate) fn scroll_page(&mut self, up: bool, cx: &mut Context<Self>) {
        let page = self
            .tabs
            .get(self.active)
            .map(|tab| tab.emu.term.rows.saturating_sub(1).max(1))
            .unwrap_or(1) as f32;
        self.scroll_active(if up { page } else { -page }, cx);
    }

    pub(crate) fn cell_at(&self, position: gpui::Point<Pixels>) -> (usize, usize) {
        let term = &self.tabs[self.active].emu.term;
        let origin = self.text_origin();
        let col = ((position.x - origin.x) / self.cell_width).floor();
        let row = ((position.y - origin.y) / self.line_height).floor();
        (
            (row.max(0.) as usize).min(term.rows.saturating_sub(1)),
            (col.max(0.) as usize).min(term.cols.saturating_sub(1)),
        )
    }

    /// Buffer position under the pointer, in the focused pane.
    pub(crate) fn point_at(&self, position: gpui::Point<Pixels>) -> Point {
        let pane = &self.tabs[self.active];
        let term = &pane.emu.term;
        let (row, col) = self.cell_at(position);
        let x = (position.x - self.text_origin().x) / self.cell_width;
        Point {
            line: term.evicted + (term.visible_top(pane.scroll) + row) as u64,
            col,
            right: x - col as f32 >= 0.5,
        }
    }

    /// Starts a drag, or extends the current selection with Shift.
    pub(crate) fn start_selection(&mut self, ev: &MouseDownEvent, cx: &mut Context<Self>) {
        let point = self.point_at(ev.position);
        match &mut self.selection {
            Some(selection) if ev.modifiers.shift => selection.cursor = point,
            _ => {
                self.selection = Some(Selection {
                    anchor: point,
                    cursor: point,
                    mode: match ev.click_count {
                        0 | 1 => Mode::Char,
                        2 => Mode::Word,
                        _ => Mode::Line,
                    },
                    text: String::new(),
                })
            }
        }
        self.selecting = true;
        self.drag_pos = ev.position;
        self.drag_seq += 1;
        let seq = self.drag_seq;
        // Keeps scrolling while the pointer rests above or below the text.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(50))
                    .await;
                let live = this.update(cx, |view, cx| {
                    let live = view.selecting && view.drag_seq == seq;
                    if live {
                        view.autoscroll_selection(cx);
                    }
                    live
                });
                if !matches!(live, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn drag_selection(&mut self, position: gpui::Point<Pixels>, cx: &mut Context<Self>) {
        self.drag_pos = position;
        let point = self.point_at(position);
        if let Some(selection) = &mut self.selection {
            if selection.cursor != point {
                selection.cursor = point;
                cx.notify();
            }
        }
    }

    fn autoscroll_selection(&mut self, cx: &mut Context<Self>) {
        let pane = &self.tabs[self.active];
        if pane.emu.term.in_alt_screen() {
            return;
        }
        let top = self.text_origin().y;
        let bottom = top + self.line_height * pane.emu.term.rows as f32;
        let lines = if self.drag_pos.y < top {
            1.
        } else if self.drag_pos.y >= bottom {
            -1.
        } else {
            return;
        };
        self.scroll_active(lines, cx);
        self.drag_selection(self.drag_pos, cx);
    }

    pub(crate) fn finish_selection(&mut self, cx: &mut Context<Self>) {
        self.selecting = false;
        match self.selected_text() {
            Some(text) => {
                if let Some(selection) = &mut self.selection {
                    selection.text = text;
                }
            }
            None => self.selection = None,
        }
        cx.notify();
    }

    fn selected_text(&self) -> Option<String> {
        let term = &self.tabs.get(self.active)?.emu.term;
        let span = span(term, self.selection.as_ref()?)?;
        Some(selection_text(term, span))
    }

    /// Clears a finished selection whose text was overwritten.
    pub(crate) fn drop_stale_selection(&mut self) -> bool {
        if self.selecting || self.selection.is_none() {
            return false;
        }
        let stale = self.selected_text() != self.selection.as_ref().map(|s| s.text.clone());
        if stale {
            self.selection = None;
        }
        stale
    }

    /// Highlights the selection with translucent rectangles above the text:
    /// text layout does not change, so dragging stays smooth. `top` is the
    /// first visible buffer line.
    pub(crate) fn selection_overlays(&self, term: &Term, top: usize) -> Vec<Div> {
        let Some(span) = self.selection.as_ref().and_then(|s| span(term, s)) else {
            return Vec::new();
        };
        let color = color_of(SELECTION).opacity(0.4);
        (0..term.rows)
            .filter_map(|row| {
                let (from, to) = highlight(term, span, top + row)?;
                Some(
                    div()
                        .absolute()
                        .left(self.cell_width * from as f32)
                        .top(self.line_height * row as f32)
                        .w(self.cell_width * (to - from) as f32)
                        .h(self.line_height)
                        .bg(color),
                )
            })
            .collect()
    }

    pub(crate) fn copy_selection(&self, cx: &mut Context<Self>) {
        match self.selected_text() {
            Some(text) if !text.is_empty() => {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
            _ => {}
        }
    }

    /// Copies the output of the last command finished (OSC 133 C / D).
    pub(crate) fn copy_last_output(&self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        if let Some(text) = last_output(&tab.emu.term) {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }
}

/// Text between the output start and end marks of the last command. Lines
/// that scrolled out of the history are skipped.
fn last_output(term: &Term) -> Option<String> {
    let (from, to) = term.last_output?;
    let oldest = term.evicted;
    let newest = term.absolute_line(term.rows - 1) + 1;
    let (from, to) = (from.max(oldest), to.min(newest));
    if from >= to {
        return None;
    }
    let text = selection_text(term, ((from, 0), (to - 1, term.cols)));
    (!text.is_empty()).then_some(text)
}

/// What a selection covers, or `None` when it covers nothing.
fn span(term: &Term, selection: &Selection) -> Option<Span> {
    let (first, last) = (
        term.evicted,
        term.evicted + (term.history_len() + term.rows) as u64 - 1,
    );
    let (mut a, mut b) = (selection.anchor, selection.cursor);
    if (b.line, b.col, b.right) < (a.line, a.col, a.right) {
        std::mem::swap(&mut a, &mut b);
    }
    if b.line < first || a.line > last {
        return None;
    }
    if a.line < first {
        a = Point {
            line: first,
            col: 0,
            right: false,
        };
    }
    b.line = b.line.min(last);
    let index = |line: u64| (line - first) as usize;
    match selection.mode {
        Mode::Char => {
            let start = (a.line, a.col + usize::from(a.right));
            let end = (b.line, b.col + usize::from(b.right));
            (start < end).then_some((start, end))
        }
        Mode::Word => {
            let class = |line: u64, col: usize| {
                let ch = term.line(index(line)).get(col).map_or(' ', |c| c.ch);
                !(ch.is_whitespace() || SEPARATORS.contains(ch))
            };
            let (mut line, mut col) = (a.line, a.col);
            while class(a.line, a.col) {
                if col > 0 && class(line, col - 1) {
                    col -= 1;
                } else if col == 0
                    && line > first
                    && term.is_wrapped(index(line))
                    && class(line - 1, term.cols - 1)
                {
                    (line, col) = (line - 1, term.cols - 1);
                } else {
                    break;
                }
            }
            let start = (line, col);
            let (mut line, mut col) = (b.line, b.col);
            while class(b.line, b.col) {
                if col + 1 < term.cols && class(line, col + 1) {
                    col += 1;
                } else if col + 1 == term.cols
                    && line < last
                    && term.is_wrapped(index(line + 1))
                    && class(line + 1, 0)
                {
                    (line, col) = (line + 1, 0);
                } else {
                    break;
                }
            }
            Some((start, (line, col + 1)))
        }
        Mode::Line => {
            let (mut from, mut to) = (a.line, b.line);
            while from > first && term.is_wrapped(index(from)) {
                from -= 1;
            }
            while to < last && term.is_wrapped(index(to + 1)) {
                to += 1;
            }
            Some(((from, 0), (to, term.cols)))
        }
    }
}

/// Columns to highlight on buffer line `index`. Only printed text is covered;
/// a line the selection runs through shows at least one cell, so empty lines
/// do not look skipped.
fn highlight(term: &Term, (start, end): Span, index: usize) -> Option<(usize, usize)> {
    let line = term.evicted + index as u64;
    if line < start.0 || line > end.0 {
        return None;
    }
    let from = if line == start.0 { start.1 } else { 0 };
    let printed = line_len(term.line(index), None);
    let to = if line == end.0 {
        end.1.min(printed)
    } else {
        printed.max(from + 1)
    };
    let to = to.min(term.cols);
    (from < to).then_some((from, to))
}

/// Applies a delta in lines (positive = back), keeping touchpad fractional
/// remainders; the result is always within the history.
fn apply_scroll(scroll: usize, history: usize, delta: f32, acc: &mut f32) -> usize {
    let total = *acc + delta;
    let whole = total.trunc();
    *acc = total - whole;
    (scroll as f32 + whole).clamp(0., history as f32) as usize
}

/// Text of a span: soft-wrapped lines are joined as they were printed, real
/// line ends become newlines with trailing spaces trimmed.
fn selection_text(term: &Term, (start, end): Span) -> String {
    let mut text = String::new();
    for line in start.0..=end.0 {
        let index = (line - term.evicted) as usize;
        let from = if line == start.0 { start.1 } else { 0 };
        let to = if line == end.0 { end.1 } else { term.cols };
        let cells = term.line(index);
        let part: String = (from..to)
            .map(|col| cells.get(col).map_or(' ', |c| c.ch))
            .collect();
        if line < end.0 && term.is_wrapped(index + 1) {
            text.push_str(&part);
        } else {
            text.push_str(part.trim_end());
            if line < end.0 {
                text.push('\n');
            }
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::{Emulator, MAX_SCROLLBACK};

    #[::core::prelude::v1::test]
    fn last_output_is_the_text_between_c_and_d() {
        let mut emu = Emulator::new(20, 5);
        emu.feed(b"$ ls\r\n\x1b]133;C\x07a\r\nb\r\n\x1b]133;D\x07$ ");
        assert_eq!(last_output(&emu.term).as_deref(), Some("a\nb"));
        // A command with no output copies nothing.
        emu.feed(b"\x1b]133;C\x07\x1b]133;D\x07");
        assert_eq!(last_output(&emu.term), None);
    }

    #[::core::prelude::v1::test]
    fn scroll_offset_clamps_and_accumulates() {
        let mut acc = 0.;
        assert_eq!(apply_scroll(0, 10, 2., &mut acc), 2);
        assert_eq!(apply_scroll(2, 10, -5., &mut acc), 0);
        assert_eq!(apply_scroll(0, 10, 1.5, &mut acc), 1);
        assert_eq!(apply_scroll(1, 10, 0.6, &mut acc), 2);
        assert_eq!(apply_scroll(2, 10, 100., &mut acc), 10);
    }

    fn select(mode: Mode, a: (u64, usize, bool), b: (u64, usize, bool)) -> Selection {
        let point = |(line, col, right)| Point { line, col, right };
        Selection {
            anchor: point(a),
            cursor: point(b),
            mode,
            text: String::new(),
        }
    }

    fn text(term: &Term, selection: &Selection) -> Option<String> {
        span(term, selection).map(|s| selection_text(term, s))
    }

    #[::core::prelude::v1::test]
    fn char_selection_rounds_to_the_nearest_cell_edge() {
        let mut emu = Emulator::new(8, 3);
        emu.feed(b"abcd\r\nefgh");
        let t = &emu.term;
        let pick = |a, b| text(t, &select(Mode::Char, a, b));
        // A click selects nothing; half a cell of drag selects that cell.
        assert_eq!(pick((0, 1, false), (0, 1, false)), None);
        assert_eq!(pick((0, 1, false), (0, 1, true)).as_deref(), Some("b"));
        // Starting on a right half skips that cell, in either direction.
        assert_eq!(pick((0, 1, true), (1, 1, true)).as_deref(), Some("cd\nef"));
        assert_eq!(pick((1, 1, true), (0, 1, true)).as_deref(), Some("cd\nef"));
    }

    #[::core::prelude::v1::test]
    fn wrapped_lines_join_and_words_cross_them() {
        let mut emu = Emulator::new(4, 4);
        emu.feed(b"ab cdefgh\r\nz");
        let t = &emu.term;
        let all = select(Mode::Char, (0, 0, false), (3, 0, true));
        assert_eq!(text(t, &all).as_deref(), Some("ab cdefgh\nz"));
        let word = select(Mode::Word, (1, 1, false), (1, 1, false));
        assert_eq!(text(t, &word).as_deref(), Some("cdefgh"));
        let line = select(Mode::Line, (2, 0, false), (2, 0, false));
        assert_eq!(text(t, &line).as_deref(), Some("ab cdefgh"));
        // Erasing the screen forgets the wraps.
        emu.feed(b"\x1b[2J");
        assert!((0..4).all(|i| !emu.term.is_wrapped(i)));
    }

    #[::core::prelude::v1::test]
    fn selection_follows_the_text_through_history_and_eviction() {
        let mut emu = Emulator::new(8, 2);
        emu.feed(b"keep");
        let selection = select(Mode::Word, (0, 0, false), (0, 0, false));
        emu.feed(&b"\r\n".repeat(50));
        assert_eq!(text(&emu.term, &selection).as_deref(), Some("keep"));
        emu.feed(&b"\r\n".repeat(MAX_SCROLLBACK));
        assert!(emu.term.evicted > 0);
        assert_eq!(text(&emu.term, &selection), None);
    }

    #[::core::prelude::v1::test]
    fn highlight_stops_at_text_but_marks_empty_lines() {
        let mut emu = Emulator::new(8, 3);
        emu.feed(b"ab\r\n\r\ncd");
        let t = &emu.term;
        let s = span(t, &select(Mode::Char, (0, 0, false), (2, 7, true))).unwrap();
        let rows: Vec<_> = (0..3).map(|i| highlight(t, s, i)).collect();
        assert_eq!(rows, [Some((0, 2)), Some((0, 1)), Some((0, 2))]);
    }
}
