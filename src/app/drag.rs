//! Drag and drop of tabs and panes.
//!
//! A tab is dragged by its chip, a pane with Ctrl+Shift+drag (plain drags
//! select text). Dropped on the tab list they reorder or turn into a tab; on
//! a pane edge they split it; a pane on another pane's middle swaps the two.
//! Escape, a right click or a release over nothing cancels.
//!
//! State is tracked by hand (not with GPUI's drag and drop) because a pane
//! drag depends on modifiers, and so the drop rules stay pure and tested.

use super::tree::{Dir, Rect, Tree};
use super::{MAX_PANES, Tab, TerminalView, layout};
use crate::ui::theme::{self, color_of};
use gpui::prelude::FluentBuilder;
use gpui::*;

/// Pointer travel before a press becomes a drag.
const THRESHOLD: f32 = 8.;
/// Slack around the tab list and the panes, so the strips between them and
/// the edges of the bar still count.
const LIST_SLACK: f32 = 8.;
const PANE_SLACK: f32 = 6.;
/// A pane dropped within this fraction of every edge of another one swaps.
const CENTER: f32 = 0.3;

/// What is being dragged, by stable id: tabs and panes can close mid-drag.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Item {
    Tab(usize),
    Pane(usize),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Target {
    /// Position in the tab list: before the tab now at this index.
    Slot(usize),
    /// Move a pane into the tab with this id.
    IntoTab(usize),
    /// Split the pane with this id, on that side.
    Beside(usize, Dir),
    /// Trade places with the pane with this id.
    Swap(usize),
}

pub(crate) struct Drag {
    pub(crate) item: Item,
    start: Point<Pixels>,
    pos: Point<Pixels>,
    /// Past the threshold.
    live: bool,
    target: Option<Target>,
    /// Tab to show again if the drag ends without a drop.
    restore: Option<usize>,
}

fn contains(r: Rect, x: f32, y: f32) -> bool {
    x >= r.0 && x < r.0 + r.2 && y >= r.1 && y < r.1 + r.3
}

/// Which corners of `rect` (top left, top right, bottom left, bottom right)
/// are also corners of `area`.
fn card_corners(rect: Rect, area: Rect) -> [bool; 4] {
    let near = |a: f32, b: f32| (a - b).abs() < 1.;
    let left = near(rect.0, area.0);
    let top = near(rect.1, area.1);
    let right = near(rect.0 + rect.2, area.0 + area.2);
    let bottom = near(rect.1 + rect.3, area.1 + area.3);
    [top && left, top && right, bottom && left, bottom && right]
}

/// Drop target on the tab list, whose chips are at `chips` (tab id, bounds) in
/// list order. The whole row (or column) of the list counts, gaps included.
fn list_target(
    item: Item,
    owner: usize,
    chips: &[(usize, Rect)],
    vertical: bool,
    (x, y): (f32, f32),
) -> Option<Option<Target>> {
    let across = |r: &Rect| {
        if vertical {
            (r.0, r.2, x)
        } else {
            (r.1, r.3, y)
        }
    };
    let in_band = chips.iter().any(|(_, r)| {
        let (start, len, p) = across(r);
        p >= start - LIST_SLACK && p < start + len + LIST_SLACK
    });
    if !in_band {
        return None;
    }
    // Over the middle of another tab, a pane moves into it.
    if let Item::Pane(_) = item {
        let hit = chips.iter().find(|(_, r)| {
            let inner = if vertical {
                (r.0, r.1 + r.3 * 0.25, r.2, r.3 * 0.5)
            } else {
                (r.0 + r.2 * 0.25, r.1, r.2 * 0.5, r.3)
            };
            contains(inner, x, y)
        });
        if let Some((id, _)) = hit {
            return Some((*id != owner).then_some(Target::IntoTab(*id)));
        }
    }
    let slot = chips
        .iter()
        .filter(|(_, r)| {
            if vertical {
                y > r.1 + r.3 / 2.
            } else {
                x > r.0 + r.2 / 2.
            }
        })
        .count();
    Some(Some(Target::Slot(slot)))
}

/// Drop target on the visible panes.
fn pane_target(item: Item, panes: &[(usize, Rect)], (x, y): (f32, f32)) -> Option<Target> {
    let grown = |r: &Rect| {
        let s = PANE_SLACK;
        (r.0 - s, r.1 - s, r.2 + 2. * s, r.3 + 2. * s)
    };
    let &(id, r) = panes
        .iter()
        .find(|(_, r)| contains(*r, x, y))
        .or_else(|| panes.iter().find(|(_, r)| contains(grown(r), x, y)))?;
    if item == Item::Pane(id) {
        return None;
    }
    let nx = ((x - r.0) / r.2).clamp(0., 1.);
    let ny = ((y - r.1) / r.3).clamp(0., 1.);
    let edges = [
        (nx, Dir::Left),
        (1. - nx, Dir::Right),
        (ny, Dir::Up),
        (1. - ny, Dir::Down),
    ];
    let (distance, dir) = edges.into_iter().min_by(|a, b| a.0.total_cmp(&b.0))?;
    if matches!(item, Item::Pane(_)) && distance > CENTER {
        Some(Target::Swap(id))
    } else {
        Some(Target::Beside(id, dir))
    }
}

/// Index of the tab holding pane `id`.
fn tab_of(tabs: &[Tab], id: usize) -> Option<usize> {
    tabs.iter().position(|t| t.index_of(id).is_some())
}

/// Layout after tab `from` is merged beside `pane` of tab `to`, if allowed.
fn merged(
    tabs: &[Tab],
    from: usize,
    to: usize,
    pane: usize,
    dir: Dir,
    fits: &dyn Fn(&Tree) -> bool,
) -> Option<Tree> {
    if from == to || tabs[from].panes.len() + tabs[to].panes.len() > MAX_PANES {
        return None;
    }
    let mut tree = tabs[to].tree.clone();
    let done = tree.insert_beside(pane, tabs[from].tree.clone(), dir);
    (done && fits(&tree)).then_some(tree)
}

/// Layout after pane `id` moves beside `pane` of the same tab, if that is
/// allowed and changes anything.
fn moved(
    tab: &Tab,
    id: usize,
    pane: usize,
    dir: Dir,
    fits: &dyn Fn(&Tree) -> bool,
) -> Option<Tree> {
    let mut tree = tab.tree.clone();
    let done = id != pane && tree.remove_leaf(id) && tree.insert_beside(pane, Tree::Leaf(id), dir);
    (done && !tree.same_shape(&tab.tree) && fits(&tree)).then_some(tree)
}

/// Layout of tab `to` after pane `id` of tab `from` joins it, if allowed.
fn joined(
    tabs: &[Tab],
    from: usize,
    to: usize,
    id: usize,
    fits: &dyn Fn(&Tree) -> bool,
) -> Option<Tree> {
    if from == to || tabs[to].panes.len() >= MAX_PANES {
        return None;
    }
    let mut tree = tabs[to].tree.clone();
    let done = tree.insert_beside(tabs[to].focus_id(), Tree::Leaf(id), Dir::Right);
    (done && fits(&tree)).then_some(tree)
}

/// The target as it can really be carried out, so the preview never promises
/// a drop that would do nothing. A pane that cannot move beside another one
/// (it is already there, or it would not fit) trades places with it.
fn usable(
    tabs: &[Tab],
    item: Item,
    target: Target,
    fits: &dyn Fn(&Tree) -> bool,
) -> Option<Target> {
    let ok = match (item, target) {
        (Item::Tab(id), Target::Slot(slot)) => {
            let from = tabs.iter().position(|t| t.id == id)?;
            slot != from && slot != from + 1
        }
        (Item::Tab(id), Target::Beside(pane, dir)) => {
            let from = tabs.iter().position(|t| t.id == id)?;
            merged(tabs, from, tab_of(tabs, pane)?, pane, dir, fits).is_some()
        }
        (Item::Pane(id), Target::Beside(pane, dir)) => {
            let tab = &tabs[tab_of(tabs, id)?];
            if moved(tab, id, pane, dir, fits).is_none() {
                return Some(Target::Swap(pane));
            }
            true
        }
        (Item::Pane(id), Target::IntoTab(dest)) => {
            let to = tabs.iter().position(|t| t.id == dest)?;
            joined(tabs, tab_of(tabs, id)?, to, id, fits).is_some()
        }
        (Item::Pane(id), Target::Slot(slot)) => {
            let from = tab_of(tabs, id)?;
            tabs[from].panes.len() > 1 || (slot != from && slot != from + 1)
        }
        _ => true,
    };
    ok.then_some(target)
}

/// Carries out a drop. Returns the id of the tab to show, or `None` when the
/// drop is not possible, leaving everything as it was. `fits` says whether a
/// layout leaves every pane usable; `new_id` names a tab created by the drop.
pub(crate) fn apply(
    tabs: &mut Vec<Tab>,
    active: usize,
    item: Item,
    target: Target,
    new_id: usize,
    fits: &dyn Fn(&Tree) -> bool,
) -> Option<usize> {
    let shown = tabs.get(active)?.id;
    match (item, target) {
        (Item::Tab(id), Target::Slot(slot)) => {
            let from = tabs.iter().position(|t| t.id == id)?;
            let to = if slot > from { slot - 1 } else { slot };
            if to == from || to >= tabs.len() {
                return None;
            }
            let tab = tabs.remove(from);
            tabs.insert(to, tab);
            Some(shown)
        }
        (Item::Tab(id), Target::Beside(pane, dir)) => {
            let from = tabs.iter().position(|t| t.id == id)?;
            let to = tab_of(tabs, pane)?;
            let tree = merged(tabs, from, to, pane, dir, fits)?;
            let focus = tabs[from].focus_id();
            let source = tabs.remove(from);
            let at = tab_of(tabs, pane)?;
            let dest = &mut tabs[at];
            dest.tree = tree;
            dest.panes.extend(source.panes);
            dest.attention |= source.attention;
            dest.settle(focus);
            Some(dest.id)
        }
        (Item::Pane(id), Target::Swap(other)) => {
            let at = tab_of(tabs, id)?;
            if id == other || tab_of(tabs, other)? != at {
                return None;
            }
            let tab = &mut tabs[at];
            tab.tree.swap_leaves(id, other);
            tab.settle(id);
            Some(tab.id)
        }
        (Item::Pane(id), Target::Beside(pane, dir)) => {
            let at = tab_of(tabs, id)?;
            if tab_of(tabs, pane)? != at {
                return None;
            }
            let tree = moved(&tabs[at], id, pane, dir, fits)?;
            let tab = &mut tabs[at];
            tab.tree = tree;
            tab.settle(id);
            Some(tab.id)
        }
        (Item::Pane(id), Target::IntoTab(dest_id)) => {
            let from = tab_of(tabs, id)?;
            let to = tabs.iter().position(|t| t.id == dest_id)?;
            let tree = joined(tabs, from, to, id, fits)?;
            let index = tabs[from].index_of(id)?;
            let pane = if tabs[from].panes.len() > 1 {
                let pane = tabs[from].remove_pane(index);
                tabs[from].broadcast &= tabs[from].panes.len() > 1;
                pane
            } else {
                tabs.remove(from).panes.pop()?
            };
            let dest = tabs.iter_mut().find(|t| t.id == dest_id)?;
            dest.tree = tree;
            dest.panes.push(pane);
            dest.settle(id);
            Some(dest_id)
        }
        (Item::Pane(id), Target::Slot(slot)) => {
            let from = tab_of(tabs, id)?;
            if tabs[from].panes.len() < 2 {
                // A tab's only pane is the tab: reorder it.
                let tab = tabs[from].id;
                return apply(tabs, active, Item::Tab(tab), target, new_id, fits);
            }
            let index = tabs[from].index_of(id)?;
            let pane = tabs[from].remove_pane(index);
            tabs[from].broadcast &= tabs[from].panes.len() > 1;
            let used: Vec<u32> = tabs.iter().map(|t| t.tint).collect();
            let tab = Tab::around(new_id, pane, layout::pick_tint(&used));
            tabs.insert(slot.min(tabs.len()), tab);
            Some(new_id)
        }
        _ => None,
    }
}

impl TerminalView {
    /// A press that may become a drag.
    pub(crate) fn start_drag(&mut self, item: Item, position: Point<Pixels>) {
        self.drag = Some(Drag {
            item,
            start: position,
            pos: position,
            live: false,
            target: None,
            restore: None,
        });
    }

    pub(crate) fn cancel_drag(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(drag) = self.drag.take() else {
            return false;
        };
        self.show_tab(drag.restore);
        cx.notify();
        true
    }

    fn show_tab(&mut self, id: Option<usize>) {
        if let Some(index) = self.tabs.iter().position(|t| Some(t.id) == id) {
            self.active = index;
        }
    }

    /// The shown tab cannot be dropped into itself: once it is dragged over
    /// the panes, its neighbour is shown so that there is somewhere to drop it.
    fn reveal_neighbour(&mut self, item: Item, position: Point<Pixels>) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let at = (f32::from(position.x), f32::from(position.y));
        if item != Item::Tab(tab.id)
            || self.tabs.len() < 2
            || self.settings_open
            || !contains(tab.rect, at.0, at.1)
            || self.list_hit(item, at).is_some()
        {
            return;
        }
        let shown = tab.id;
        let next = if self.active > 0 { self.active - 1 } else { 1 };
        // Panes of a tab never shown yet have no area: it is the same one.
        let rect = tab.rect;
        self.tabs[next].rect = rect;
        self.active = next;
        self.selection = None;
        self.selecting = false;
        if let Some(drag) = &mut self.drag {
            drag.restore = Some(shown);
        }
    }

    fn list_hit(&self, item: Item, at: (f32, f32)) -> Option<Option<Target>> {
        let owner = match item {
            Item::Tab(id) => id,
            Item::Pane(id) => self.tabs[tab_of(&self.tabs, id)?].id,
        };
        let vertical = matches!(
            self.tabs_position,
            super::TabPosition::Left | super::TabPosition::Right
        );
        list_target(item, owner, &self.tab_chips.borrow(), vertical, at)
    }

    fn drag_target(&self, item: Item, position: Point<Pixels>) -> Option<Target> {
        let at = (f32::from(position.x), f32::from(position.y));
        if let Some(target) = self.list_hit(item, at) {
            return target;
        }
        let tab = self.tabs.get(self.active)?;
        // A tab cannot be dropped into itself; zoom and settings hide the layout.
        if self.settings_open || tab.zoomed || item == Item::Tab(tab.id) {
            return None;
        }
        let gap = f32::from(theme::SPLIT_GAP);
        pane_target(item, &tab.tree.layout(tab.rect, gap).panes, at)
    }

    /// Whether every pane of `tree` keeps a usable size in the terminal area.
    fn fits(&self) -> impl Fn(&Tree) -> bool + use<> {
        let (min_w, min_h) = self.min_pane();
        let gap = f32::from(theme::SPLIT_GAP);
        let rect = self
            .tabs
            .get(self.active)
            .map_or((0., 0., 0., 0.), |t| t.rect);
        move |tree: &Tree| {
            tree.min_extent(Axis::Horizontal, min_w, min_h, gap) <= rect.2
                && tree.min_extent(Axis::Vertical, min_w, min_h, gap) <= rect.3
        }
    }

    pub(crate) fn drag_move(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        // The release can be lost when the pointer leaves the window.
        if ev.pressed_button != Some(MouseButton::Left) {
            self.cancel_drag(cx);
            return;
        }
        let Some(drag) = &self.drag else {
            return;
        };
        let (item, start) = (drag.item, drag.start);
        let travel = ev.position - start;
        let live = drag.live || f32::from(travel.x).hypot(f32::from(travel.y)) >= THRESHOLD;
        if !live {
            return;
        }
        self.reveal_neighbour(item, ev.position);
        let target = self
            .drag_target(item, ev.position)
            .and_then(|t| usable(&self.tabs, item, t, &self.fits()));
        if let Some(drag) = &mut self.drag {
            drag.pos = ev.position;
            drag.live = true;
            drag.target = target;
            cx.notify();
        }
    }

    pub(crate) fn drop_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = self.drag.take() else {
            return;
        };
        cx.notify();
        let Some(target) = drag.target.filter(|_| drag.live) else {
            self.show_tab(drag.restore);
            return;
        };
        let fits = self.fits();
        let Some(shown) = apply(
            &mut self.tabs,
            self.active,
            drag.item,
            target,
            self.next_id,
            &fits,
        ) else {
            self.show_tab(drag.restore);
            return;
        };
        if shown == self.next_id {
            self.next_id += 1;
        }
        self.active = self.tabs.iter().position(|t| t.id == shown).unwrap_or(0);
        // A reorder returns to the tab that was on screen before the drag.
        if matches!((drag.item, target), (Item::Tab(_), Target::Slot(_))) {
            self.show_tab(drag.restore);
        }
        // Reordering keeps what is on screen; anything else moves text around.
        if !matches!((drag.item, target), (Item::Tab(_), Target::Slot(_))) {
            self.settings_open = false;
            self.selection = None;
            self.selecting = false;
            self.split_drag = None;
            self.close_search(window, cx);
        }
    }

    /// The drop preview and the label that follows the pointer.
    pub(crate) fn drag_overlay(&self) -> Option<Div> {
        let drag = self.drag.as_ref().filter(|d| d.live)?;
        let title = match drag.item {
            Item::Tab(id) => self.tabs.iter().find(|t| t.id == id)?.title.clone(),
            Item::Pane(id) => {
                let tab = &self.tabs[tab_of(&self.tabs, id)?];
                let pane = &tab.panes[tab.index_of(id)?];
                pane.emu.term.display_title(id)
            }
        };
        // On the tab list the highlight takes the shape of a chip. On a pane
        // only the corners that fall on the card's corners are rounded, with
        // the card's inner radius; every other edge is square, like the panes.
        let area = self.tabs[self.active].rect;
        let on_list = matches!(drag.target, Some(Target::IntoTab(_) | Target::Slot(_)));
        let highlight = move |rect: Rect| {
            let (x, y, w, h) = rect;
            let shape = div()
                .absolute()
                .left(px(x))
                .top(px(y))
                .w(px(w))
                .h(px(h))
                .bg(color_of(theme::ACCENT).opacity(0.3));
            if on_list {
                return shape.rounded(theme::TAB_RADIUS);
            }
            let [top_left, top_right, bottom_left, bottom_right] = card_corners(rect, area);
            let radius = theme::SURFACE_RADIUS - px(1.);
            shape
                .when(top_left, |d| d.rounded_tl(radius))
                .when(top_right, |d| d.rounded_tr(radius))
                .when(bottom_left, |d| d.rounded_bl(radius))
                .when(bottom_right, |d| d.rounded_br(radius))
        };
        let chips = self.tab_chips.borrow();
        let pane_rect = |id| {
            let tab = &self.tabs[self.active];
            let layout = tab.tree.layout(tab.rect, f32::from(theme::SPLIT_GAP));
            layout.panes.into_iter().find(|p| p.0 == id).map(|p| p.1)
        };
        let preview = drag.target.and_then(|target| {
            Some(match target {
                Target::Swap(id) => pane_rect(id)?,
                Target::Beside(id, dir) => {
                    let (x, y, w, h) = pane_rect(id)?;
                    match dir {
                        Dir::Left => (x, y, w / 2., h),
                        Dir::Right => (x + w / 2., y, w / 2., h),
                        Dir::Up => (x, y, w, h / 2.),
                        Dir::Down => (x, y + h / 2., w, h / 2.),
                    }
                }
                Target::IntoTab(id) => chips.iter().find(|c| c.0 == id)?.1,
                // A thin line where the tab would land.
                Target::Slot(slot) => {
                    let vertical = matches!(
                        self.tabs_position,
                        super::TabPosition::Left | super::TabPosition::Right
                    );
                    let (_, (x, y, w, h)) = *chips.get(slot).or(chips.last())?;
                    let after = slot >= chips.len();
                    if vertical {
                        (x, if after { y + h } else { y - 2. }, w, 2.)
                    } else {
                        (if after { x + w } else { x - 2. }, y, 2., h)
                    }
                }
            })
        });
        Some(
            div()
                .absolute()
                .top(px(0.))
                .left(px(0.))
                .size_full()
                .children(preview.map(highlight))
                .child(
                    div()
                        .absolute()
                        .left(drag.pos.x + px(12.))
                        .top(drag.pos.y + px(12.))
                        .max_w(theme::TAB_WIDTH)
                        .truncate()
                        .px(px(8.))
                        .py(px(3.))
                        .rounded(theme::CHIP_RADIUS)
                        .border_1()
                        .border_color(color_of(theme::BORDER))
                        .bg(gpui::rgb(theme::ACTIVE))
                        .text_xs()
                        .text_color(color_of(crate::terminal::DEFAULT_FG))
                        .child(title),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::shells::Shell;

    /// A tab holding panes `ids` side by side, without processes.
    fn tab(ids: &[usize]) -> Tab {
        let shell = Shell {
            name: "none".into(),
            program: "/nonexistent/shell".into(),
        };
        let mut tab = Tab::terminal(ids[0], &shell, 0, None);
        for &id in &ids[1..] {
            assert!(tab.add_pane(
                super::super::Pane::spawn(id, &shell, None),
                Axis::Horizontal
            ));
        }
        tab
    }

    fn shape(tabs: &[Tab]) -> Vec<(usize, Vec<usize>)> {
        tabs.iter()
            .map(|t| {
                let mut ids: Vec<_> = t.panes.iter().map(|p| p.id).collect();
                ids.sort();
                let mut leaves = t.tree.leaves();
                leaves.sort();
                assert_eq!(ids, leaves, "tree and panes agree");
                assert!(t.focus < t.panes.len());
                (t.id, t.tree.leaves())
            })
            .collect()
    }

    fn drop(tabs: &mut Vec<Tab>, active: usize, item: Item, target: Target) -> Option<usize> {
        apply(tabs, active, item, target, 90, &|_| true)
    }

    #[::core::prelude::v1::test]
    fn tabs_reorder_and_the_shown_one_follows() {
        let mut tabs = vec![tab(&[1]), tab(&[2]), tab(&[3])];
        assert_eq!(drop(&mut tabs, 0, Item::Tab(1), Target::Slot(3)), Some(1));
        assert_eq!(tabs.iter().map(|t| t.id).collect::<Vec<_>>(), [2, 3, 1]);
        // Dropping next to itself changes nothing.
        assert_eq!(drop(&mut tabs, 0, Item::Tab(3), Target::Slot(1)), None);
        assert_eq!(drop(&mut tabs, 0, Item::Tab(3), Target::Slot(2)), None);
    }

    #[::core::prelude::v1::test]
    fn a_tab_merges_into_a_pane_edge() {
        let mut tabs = vec![tab(&[1, 2]), tab(&[3, 4])];
        let shown = drop(&mut tabs, 0, Item::Tab(3), Target::Beside(1, Dir::Left));
        assert_eq!(shown, Some(1));
        assert_eq!(shape(&tabs), [(1, vec![3, 4, 1, 2])]);
        assert_eq!(tabs[0].focus_id(), 4, "the dragged tab's focus is kept");
        assert_eq!(
            drop(&mut tabs, 0, Item::Tab(1), Target::Beside(1, Dir::Left)),
            None
        );
    }

    #[::core::prelude::v1::test]
    fn panes_move_and_swap_inside_a_tab() {
        let mut tabs = vec![tab(&[1, 2, 3])];
        drop(&mut tabs, 0, Item::Pane(3), Target::Beside(1, Dir::Left)).unwrap();
        assert_eq!(shape(&tabs), [(1, vec![3, 1, 2])]);
        drop(&mut tabs, 0, Item::Pane(3), Target::Swap(2)).unwrap();
        assert_eq!(shape(&tabs), [(1, vec![2, 1, 3])]);
        assert_eq!(tabs[0].focus_id(), 3);
        // A move that would not fit leaves the layout alone.
        let refused = apply(
            &mut tabs,
            0,
            Item::Pane(3),
            Target::Beside(1, Dir::Up),
            90,
            &|_| false,
        );
        assert_eq!(refused, None);
        assert_eq!(shape(&tabs), [(1, vec![2, 1, 3])]);
    }

    #[::core::prelude::v1::test]
    fn a_pane_becomes_a_tab_or_joins_another() {
        let mut tabs = vec![tab(&[1, 2]), tab(&[3])];
        // Extracting the pane whose id equals the tab id still gives unique ids.
        assert_eq!(drop(&mut tabs, 0, Item::Pane(1), Target::Slot(2)), Some(90));
        assert_eq!(shape(&tabs), [(1, vec![2]), (3, vec![3]), (90, vec![1])]);
        assert_eq!(
            drop(&mut tabs, 0, Item::Pane(2), Target::IntoTab(3)),
            Some(3)
        );
        assert_eq!(shape(&tabs), [(3, vec![3, 2]), (90, vec![1])]);
        // The only pane of a tab dragged along the list just reorders it.
        assert!(drop(&mut tabs, 0, Item::Pane(1), Target::Slot(0)).is_some());
        assert_eq!(shape(&tabs), [(90, vec![1]), (3, vec![3, 2])]);
    }

    #[::core::prelude::v1::test]
    fn only_the_corners_on_the_card_are_rounded() {
        let area = (5., 35., 200., 100.);
        assert_eq!(card_corners(area, area), [true; 4]);
        // Right half: its left corners are inside the card.
        let half = (105., 35., 100., 100.);
        assert_eq!(card_corners(half, area), [false, true, false, true]);
        let middle = (60., 35., 40., 50.);
        assert_eq!(card_corners(middle, area), [false; 4]);
    }

    #[::core::prelude::v1::test]
    fn targets_follow_the_pointer() {
        let chips = [(1, (0., 0., 100., 20.)), (2, (104., 0., 100., 20.))];
        let list = |item, x| list_target(item, 1, &chips, false, (x, 10.));
        assert_eq!(list(Item::Tab(1), 10.), Some(Some(Target::Slot(0))));
        assert_eq!(list(Item::Tab(1), 500.), Some(Some(Target::Slot(2))));
        assert_eq!(list(Item::Pane(7), 150.), Some(Some(Target::IntoTab(2))));
        assert_eq!(list(Item::Pane(7), 50.), Some(None), "its own tab");
        assert_eq!(list(Item::Pane(7), 195.), Some(Some(Target::Slot(2))));
        assert_eq!(
            list_target(Item::Tab(1), 1, &chips, false, (10., 90.)),
            None
        );

        let panes = [(5, (0., 0., 100., 100.))];
        let at = |item, x, y| pane_target(item, &panes, (x, y));
        assert_eq!(at(Item::Pane(6), 50., 50.), Some(Target::Swap(5)));
        assert_eq!(
            at(Item::Pane(6), 5., 50.),
            Some(Target::Beside(5, Dir::Left))
        );
        assert_eq!(
            at(Item::Pane(6), 50., 95.),
            Some(Target::Beside(5, Dir::Down))
        );
        assert_eq!(at(Item::Tab(9), 50., 40.), Some(Target::Beside(5, Dir::Up)));
        assert_eq!(at(Item::Pane(5), 50., 50.), None);
        assert_eq!(at(Item::Pane(6), 150., 50.), None);
        // Just outside a pane, or near the list, still counts.
        let right = Some(Target::Beside(5, Dir::Right));
        assert_eq!(at(Item::Pane(6), 104., 50.), right);
        let edge = list_target(Item::Tab(1), 1, &chips, false, (10., 25.));
        assert_eq!(edge, Some(Some(Target::Slot(0))));
    }

    #[::core::prelude::v1::test]
    fn the_preview_only_offers_drops_that_do_something() {
        let tabs = vec![tab(&[1, 2]), tab(&[3])];
        let offer = |item, target| usable(&tabs, item, target, &|_| true);
        // Already left of 2: dropping there swaps instead of doing nothing.
        let there = Target::Beside(2, Dir::Left);
        assert_eq!(offer(Item::Pane(1), there), Some(Target::Swap(2)));
        let below = Target::Beside(2, Dir::Down);
        assert_eq!(offer(Item::Pane(1), below), Some(below));
        assert_eq!(offer(Item::Tab(1), Target::Slot(1)), None);
        let refused = usable(&tabs, Item::Tab(3), there, &|_| false);
        assert_eq!(refused, None);
    }
}
