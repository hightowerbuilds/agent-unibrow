//! Joined tabs share one layout for rendering, resizing and input.
//! The split is the selected frame. It's on screen while the active tab is one
//! of them; clicking a tab outside it shows that tab alone, and clicking a
//! tab in it brings the grid back. The active tab is the focused pane: it
//! gets the keyboard and drives the toolbar, and a click in another pane
//! focuses that one. Ctrl+click in the tab strip adds a tab to the split or
//! takes it out; the toolbar's split button starts or ends one. The agent
//! sets one up with `browser_tabs` (split / unsplit).
//!
//! Each tab is laid out at its own pane's size, so the pages reflow to fit.

use super::*;
use gpui::AnyElement;

use rail_browser::bridge::MAX_SPLIT;
/// Height of a pane's header, logical px.
const HEADER: f32 = 24.0;
/// Rows have a small gap. Columns reserve a draggable gutter so that the
/// handle never covers a page's scrollbar.
const GAP: f32 = 2.0;
const GUTTER: f32 = 8.;
const MIN_WIDTH: f32 = 120.;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Divider {
    cols: usize,
    index: usize,
}

/// Store divider positions as fractions of the available width. Rows with
/// matching column counts line up, even after the window changes size.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub(super) struct Widths {
    cuts: std::collections::BTreeMap<usize, Vec<f32>>,
}

impl Widths {
    pub(super) fn valid(&self) -> bool {
        self.cuts.iter().all(|(&cols, cuts)| {
            (2..=MAX_SPLIT).contains(&cols) && cuts.len() == cols - 1
                && cuts.iter().all(|x| *x > 0. && *x < 1.)
                && cuts.windows(2).all(|pair| pair[0] < pair[1])
        })
    }

    fn min_step(span: f32, cols: usize) -> f32 {
        // Leave room to drag even in a narrow window with five columns.
        (MIN_WIDTH + GUTTER).min((span / cols as f32 * 0.65).floor())
    }

    // Column starts, counting a trailing gutter after the last column.
    fn edges(&self, cols: usize, width: f32) -> [f32; MAX_SPLIT + 1] {
        let span = width + GUTTER;
        let min = Self::min_step(span, cols);
        let mut edges = [0.; MAX_SPLIT + 1];
        for i in 1..cols {
            let fraction = self.cuts.get(&cols).map_or(i as f32 / cols as f32, |v| v[i - 1]);
            let limit = span - min * (cols - i) as f32;
            edges[i] = (fraction * span).round().min(limit).max(edges[i - 1] + min);
        }
        edges[cols] = span;
        edges
    }

    fn move_to(&mut self, Divider { cols, index }: Divider, width: f32, x: f32) {
        let span = width + GUTTER;
        let min = Self::min_step(span, cols);
        let mut edges = self.edges(cols, width);
        edges[index] = (x + GUTTER / 2.).round().clamp(edges[index - 1] + min, edges[index + 1] - min);
        self.cuts.insert(cols, edges[1..cols].iter().map(|x| x / span).collect());
    }
}

/// Where a pane's page goes, in logical px from the page area's corner
/// (its header sits just above).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Cell {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    right: Option<Divider>,
}

impl Cell {
    fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
}

pub(super) use rail_browser::bridge::{SplitLayout as Layout, DEFAULT_LAYOUTS};

trait PaneGeometry {
    fn cells(self, n: usize, w: f32, h: f32, gap: f32, header: f32) -> Vec<Cell> where Self: Sized {
        self.arrange(n, w, h, gap, header, None)
    }
    fn arrange(self, n: usize, w: f32, h: f32, gap: f32, header: f32, widths: Option<&Widths>) -> Vec<Cell>;
}

impl PaneGeometry for Layout {
    fn arrange(self, n: usize, w: f32, h: f32, gap: f32, header: f32, widths: Option<&Widths>) -> Vec<Cell> {
        // Each pane has its own horizontal and vertical track count. A
        // full-width or full-height pane simply occupies one whole track.
        let track = |size: f32, index: usize, count: usize| {
            let step = ((size + gap) / count as f32).floor();
            let start = index as f32 * step;
            let end = if index + 1 == count { size } else { start + step - gap };
            (start, end - start)
        };
        (0..n).map(|i| {
            let (col, cols, row, rows) = match self {
                Self::Columns => (i, n, 0, 1),
                Self::Rows => (0, 1, i, n),
                Self::Grid => {
                    let across = n.div_ceil(2);
                    if i < across { (i, across, 0, 2) } else { (i - across, n - across, 1, 2) }
                }
                Self::Top if i == 0 => (0, 1, 0, 2),
                Self::Top => (i - 1, n - 1, 1, 2),
                Self::Left if i == 0 => (0, 2, 0, 1),
                Self::Left => (1, 2, i - 1, n - 1),
                // Preserve the existing row-major order: the large right pane is second.
                Self::Right if i == 1 => (1, 2, 0, 1),
                Self::Right => (0, 2, i.saturating_sub(1), n - 1),
            };
            let (x, width) = if let Some(widths) = widths {
                let edges = widths.edges(cols, w);
                (edges[col], edges[col + 1] - edges[col] - GUTTER)
            } else {
                track(w, col, cols)
            };
            let (y, height) = track(h, row, rows);
            let right = (col + 1 < cols).then_some(Divider { cols, index: col + 1 });
            Cell { x, y: y + header, w: width.max(1.), h: (height - header).max(1.), right }
        }).collect()
    }
}

/// Paints a page frame (device pixels) at its logical size at `bounds`'
/// corner, and an open dropdown over it.
pub(super) fn paint_frame(
    bounds: Bounds<Pixels>,
    image: Option<Arc<RenderImage>>,
    popup: Option<(f32, f32, Arc<RenderImage>)>,
    window: &mut Window,
) -> bool {
    let Some(img) = image else { return false };
    let s = window.scale_factor().max(0.01);
    let fs = img.size(0);
    let logical = size(px(fs.width.0 as f32 / s), px(fs.height.0 as f32 / s));
    let paint = |window: &mut Window| {
        window.paint_image(Bounds::new(bounds.origin, logical), Corners::default(), img, 0, false).is_ok()
    };
    #[cfg(unibrow_gpu)]
    let painted = {
        let mut clip = bounds;
        if gpu::synthetic() { clip.size.width -= px(32.); }
        window.with_content_mask(Some(gpui::ContentMask { bounds: clip }), paint)
    };
    #[cfg(not(unibrow_gpu))]
    let painted = paint(window);
    if let Some((px_, py_, pimg)) = popup {
        let ps = pimg.size(0);
        let psize = size(px(ps.width.0 as f32 / s), px(ps.height.0 as f32 / s));
        let at = point(bounds.origin.x + px(px_), bounds.origin.y + px(py_));
        let _ = window.paint_image(Bounds::new(at, psize), Corners::default(), pimg, 0, false);
    }
    painted
}

impl BrowserPane {
    /// The tabs on screen side by side, in grid order; empty when one tab
    /// fills the page.
    pub(super) fn split_shown(&self) -> &[u32] {
        let active = self.tabs.get(self.active).map(|t| t.id);
        if !self.fullscreen && active.is_some_and(|a| self.split().contains(&a)) {
            self.split()
        } else {
            &[]
        }
    }

    /// Whether tab `id` is on screen (the active tab, or in the split shown).
    pub(super) fn on_screen(&self, id: u32) -> bool {
        self.tabs.get(self.active).is_some_and(|t| t.id == id) || self.split_shown().contains(&id)
    }

    /// Each tab on screen in split view, with its pane.
    pub(super) fn split_cells(&self) -> Vec<(usize, Cell)> {
        let shown = self.split_shown();
        let Some(b) = self.geometry.get().bounds.filter(|_| !shown.is_empty()) else { return Vec::new() };
        let cells = self.layout().arrange(shown.len(), f32::from(b.size.width), f32::from(b.size.height), GAP, HEADER, Some(&self.frames[self.selected_frame].widths));
        shown.iter().zip(cells).filter_map(|(id, c)| Some((self.index_of(*id)?, c))).collect()
    }

    /// Tab `i`'s pane, or the whole page area.
    fn cell_of(&self, i: usize) -> Option<Cell> {
        let cells = self.split_cells();
        if cells.is_empty() {
            let b = self.geometry.get().bounds?;
            return (i == self.active).then(|| Cell { x: 0.0, y: 0.0, w: f32::from(b.size.width), h: f32::from(b.size.height), right: None });
        }
        cells.into_iter().find(|(j, _)| *j == i).map(|(_, c)| c)
    }

    /// The tab under window point `p` and the point in its page, or `None`
    /// over a header or the space between panes.
    pub(super) fn hit(&self, p: gpui::Point<Pixels>) -> Option<(usize, f32, f32)> {
        let origin = self.geometry.get().bounds.map(|b| b.origin).unwrap_or_default();
        let (x, y) = (f32::from(p.x - origin.x), f32::from(p.y - origin.y));
        let cells = self.split_cells();
        if cells.is_empty() {
            return (self.active < self.tabs.len()).then_some((self.active, x, y));
        }
        cells.into_iter().find(|(_, c)| c.contains(x, y)).map(|(i, c)| (i, x - c.x, y - c.y))
    }

    /// Window point `p` in tab `i`'s page.
    pub(super) fn local_in(&self, i: usize, p: gpui::Point<Pixels>) -> (f32, f32) {
        let origin = self.geometry.get().bounds.map(|b| b.origin).unwrap_or_default();
        let c = self.cell_of(i).unwrap_or(Cell { x: 0.0, y: 0.0, w: 0.0, h: 0.0, right: None });
        (f32::from(p.x - origin.x) - c.x, f32::from(p.y - origin.y) - c.y)
    }

    /// Lays each tab out at its size: its pane's in split view, the whole
    /// page area otherwise.
    pub(super) fn resize_tabs(&mut self, w: i32, h: i32, scale: f32) {
        #[cfg(debug_assertions)]
        if self.resize_guard.defer(Instant::now(), scale) {
            return;
        }
        let pct = (scale * 100.0) as u32;
        let cells = self.split_cells();
        for (i, t) in self.tabs.iter_mut().enumerate() {
            let cell = cells.iter().find(|(j, _)| *j == i);
            // Only desktop splits use the buffered meter here. Release the
            // extra frame as soon as a tab goes offscreen or becomes solo.
            #[cfg(debug_assertions)]
            if self.desktop_port && cell.is_some() != t.meter.is_some() {
                t.view.buffer_trial_paints(cell.is_some());
                t.meter = cell.map(|_| beam::Meter::buffered());
            }
            // Hidden pages need the new size only when they wake. Avoid
            // Chromium relayout across every inactive tab during a resize.
            if i != self.active && cell.is_none() && t.view.visibility() == Visibility::Hidden { continue; }
            let wanted = match cell {
                Some((_, c)) => (c.w as i32, c.h as i32, pct),
                None => (w, h, pct),
            };
            if t.applied != wanted {
                t.view.resize(wanted.0, wanted.1, scale);
                t.applied = wanted;
            }
        }
    }

    /// After what's on screen changed: tabs that left the screen drop their
    /// last frame, so they show a fresh one (at the right size) next time.
    pub(super) fn screen_changed(&mut self, cx: &mut Context<Self>) {
        self.sync_visibility();
        let active = self.tabs.get(self.active).map(|t| t.id);
        let split = self.split_shown().to_vec();
        for t in self.tabs.iter_mut().filter(|t| Some(t.id) != active && !split.contains(&t.id)) {
            if let Some(old) = t.image.take() {
                self.retired.push(old);
            }
            // An image discarded before drawing can never be acknowledged.
            #[cfg(debug_assertions)]
            if let Some(meter) = &t.meter { meter.discard_pending(); }
            t.last_seq = u64::MAX;
        }
        // Panes change size: lay the tabs out again on the next tick.
        if let Some((w, h, scale)) = self.size {
            self.resize_tabs(w, h, scale);
        }
        cx.notify();
    }

    /// Shows `ids` side by side (the agent's split, or the toolbar's),
    /// focusing the first.
    pub(super) fn set_split(&mut self, ids: Vec<u32>, cx: &mut Context<Self>) -> Result<(), String> {
        self.set_frame(ids, None, cx)
    }

    pub(super) fn set_frame(&mut self, ids: Vec<u32>, layout: Option<Layout>, cx: &mut Context<Self>) -> Result<(), String> {
        if ids.len() < 2 || ids.len() > MAX_SPLIT {
            return Err(format!("Split view shows 2 to {MAX_SPLIT} tabs."));
        }
        let first = self.index_of(ids[0]).ok_or_else(|| format!("No tab {}.", ids[0]))?;
        if let Some(id) = ids.iter().find(|id| self.index_of(**id).is_none()) {
            return Err(format!("No tab {id}."));
        }
        if ids.iter().enumerate().any(|(i, id)| ids[..i].contains(id)) {
            return Err("Choose distinct tabs for each pane.".into());
        }
        if let Some(index) = self.frames.iter().position(|f| f.tabs == ids) {
            if let Some(layout) = layout {
                self.frames[index].layout = layout;
            }
        } else {
            // An explicit browser_tabs arrangement may reuse existing tabs.
            // Leave unrelated frames intact.
            for &id in &ids {
                self.split_forget(id);
            }
            self.push_frame(frames::Frame {
                name: String::new(),
                layout: layout.unwrap_or(self.layouts[ids.len() - 2]),
                focused: ids[0], tabs: ids, widths: Widths::default(), collapsed: false, color: None,
            });
        }
        self.focus_frame_tab(self.tabs[first].id);
        if first != self.active {
            self.activate(first, cx);
        } else {
            self.screen_changed(cx);
        }
        Ok(())
    }

    /// Back to one tab on screen, the focused one.
    pub(super) fn unsplit(&mut self, cx: &mut Context<Self>) {
        if !self.split_shown().is_empty() {
            self.remove_frame(self.selected_frame);
        }
        self.screen_changed(cx);
    }

    /// Membership survives a solo detour. Joining from outside the group
    /// brings it back with the new member focused, without dropping siblings.
    pub(super) fn toggle_split_member(&mut self, id: u32, cx: &mut Context<Self>) {
        let Some(active) = self.tabs.get(self.active).map(|t| t.id) else { return };
        let Some(index) = self.index_of(id) else { return };
        if let Some(frame) = self.frame_of(id) {
            let other = self.frames[frame].tabs.iter().copied().find(|s| *s != id);
            self.split_forget(id);
            if id == active && let Some(i) = other.and_then(|n| self.index_of(n)) {
                self.activate(i, cx);
                return;
            }
        } else if self.frame_of(active).is_none() && id != active {
            let _ = self.set_split(vec![active, id], cx);
            return;
        } else if self.split().len() >= MAX_SPLIT {
            self.notice = Some((format!("Join up to {MAX_SPLIT} tabs"), Instant::now()));
            cx.notify();
            return;
        } else if !self.frames.is_empty() {
            let outside = !self.split().contains(&active);
            self.add_to_frame(self.selected_frame, id);
            if outside {
                self.activate(index, cx);
                return;
            }
        }
        self.screen_changed(cx);
    }

    /// End the visible group, join an existing one from a solo tab,
    /// or start a pair with a neighbor (a new tab if needed).
    pub(super) fn toggle_split(&mut self, cx: &mut Context<Self>) {
        if !self.split_shown().is_empty() {
            self.unsplit(cx);
            return;
        }
        let Some(active) = self.tabs.get(self.active).map(|t| t.id) else { return };
        if !self.split().is_empty() {
            self.toggle_split_member(active, cx);
            return;
        }
        let other = self.tabs.get(self.active + 1).or_else(|| self.active.checked_sub(1).and_then(|i| self.tabs.get(i))).map(|t| t.id);
        let other = match other {
            Some(o) => o,
            None => match self.open_tab(&crate::preferences::homepage(), false, cx) {
                Ok(o) => o,
                Err(_) => return,
            },
        };
        let _ = self.set_split(vec![active, other], cx);
    }

    pub(super) fn layout(&self) -> Layout {
        self.frames.get(self.selected_frame).map(|frame| frame.layout).unwrap_or_default()
    }

    pub(super) fn choose_layout(&mut self, layout: Layout, cx: &mut Context<Self>) {
        let n = self.split_shown().len();
        if Layout::choices(n).iter().any(|(kind, _)| *kind == layout) {
            self.layouts[n - 2] = layout;
            self.frames[self.selected_frame].layout = layout;
            self.screen_changed(cx);
        }
        self.tab_menu = None;
        cx.notify();
    }

    fn layout_focus(&self, layout: Layout) -> Option<gpui::FocusHandle> {
        self.icons.focus_handle(("layout-dots", layout as usize))
    }

    #[cfg(test)]
    pub(crate) fn selected_layout_focus(&self) -> gpui::FocusHandle {
        self.layout_focus(self.layout()).unwrap()
    }

    /// One dot per pane. Draw both the preview and live page from the same cells.
    pub(super) fn layout_dots(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let n = self.split_shown().len();
        if n < 2 { return None; }
        let selected = self.layout();
        let choices = Layout::choices(n);
        let buttons = choices.iter().enumerate().map(|(index, &(layout, title))| {
            let chosen = layout == selected;
            let color = if chosen { theme::ACCENT } else { theme::MUTED };
            let dots = layout.cells(n, 20., 20., 0., 0.).into_iter().map(|cell| {
                let x = cell.x + cell.w / 2.;
                let y = cell.y + cell.h / 2.;
                div().absolute().left(px(x - 1.5)).top(px(y - 1.5)).size(px(3.)).rounded_full().bg(rgb(color))
            });
            self.icons.button(("layout-dots", layout as usize), title, cx)
                .size(px(27.)).flex_none().flex().items_center().justify_center()
                .rounded_md().cursor_pointer().hover(|s| s.bg(rgb(theme::HOVER)))
                .when(chosen, |d| d.bg(rgb(theme::JOINED)))
                .child(div().relative().size(px(20.)).children(dots))
                .on_click(cx.listener(move |this, _, _, cx| this.choose_layout(layout, cx)))
                .on_key_down(cx.listener(move |this, ev: &gpui::KeyDownEvent, window, cx| {
                    let next = match ev.keystroke.key.as_str() {
                        "left" => (index + choices.len() - 1) % choices.len(),
                        "right" => (index + 1) % choices.len(),
                        "enter" | "space" => index,
                        _ => return,
                    };
                    cx.stop_propagation();
                    let target = choices[next].0;
                    this.choose_layout(target, cx);
                    if let Some(handle) = this.layout_focus(target) {
                        window.focus(&handle);
                    }
                }))
        });
        Some(div().id("pane-layouts").flex().flex_none().items_center().gap(px(1.)).children(buttons))
    }

    pub(super) fn change_membership(&mut self, cx: &mut Context<Self>) {
        let Some((id, _)) = self.tab_menu.take() else { return };
        let Some(index) = self.index_of(id) else { return };
        if self.tabs.len() < 2 {
            cx.notify();
            return;
        }
        self.show_page(cx);
        if index == self.active && self.split().is_empty() {
            self.toggle_split(cx);
        } else {
            self.toggle_split_member(id, cx);
        }
    }

    pub(super) fn tab_menu_view(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let (id, at) = self.tab_menu?;
        let n = self.split_shown().len();
        let mut menu = div().id("tab-menu").occlude().w(px(202.)).p_1().rounded_md()
            .text_sm().text_color(rgb(theme::FG))
            .bg(rgb(theme::RAISED)).shadow_lg()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.tab_menu = None;
                cx.notify();
            }));
        {
            let i = self.index_of(id)?;
            let member = self.frame_of(id).is_some();
            let active = i == self.active;
            let starts_frame = !member && !active && n == 0 && !self.frames.is_empty();
            let enabled = member || starts_frame || (self.split().len() < MAX_SPLIT && self.tabs.len() > 1);
            let label = match (member, enabled, active) {
                (true, _, _) => "Separate tab",
                (_, false, _) if self.split().len() == MAX_SPLIT => "Join · 5 tabs maximum",
                (_, false, _) => "Join · open another tab",
                (_, _, _) if starts_frame => "Join in new frame",
                (_, _, _) if !self.frames.is_empty() => "Join group",
                (_, _, true) => "Join adjacent tab",
                _ => "Join tabs",
            };
            menu = menu.child(div().id("tab-membership").px_2().py_1().rounded_sm().child(label)
                .when(!enabled, |d| d.text_color(rgb(theme::MUTED)))
                .when(enabled, |d| d.cursor_pointer().hover(|s| s.bg(rgb(theme::RAISED)))
                    .on_click(cx.listener(|this, _, _, cx| this.change_membership(cx)))));
            if member {
                menu = menu.child(div().id("tab-collapse").px_2().py_1().rounded_sm().child("Collapse frame")
                    .cursor_pointer().hover(|s| s.bg(rgb(theme::HOVER)))
                    .on_click(cx.listener(move |this, _, _, cx| this.collapse_frame(id, true, cx))));
                menu = menu.child(div().id("tab-rename-frame").debug_selector(|| "tab-rename-frame".into()).px_2().py_1().rounded_sm().child("Rename frame")
                    .cursor_pointer().hover(|s| s.bg(rgb(theme::HOVER)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.tab_menu = None;
                        if let Some(index) = this.frame_of(id) {
                            this.rename_frame(index, window, cx);
                        }
                    })));
            }
        }
        if n >= 2 {
            menu = menu.child(div().px_2().py_1().text_xs().text_color(rgb(theme::MUTED)).child("Pane layout"));
            for &(layout, title) in Layout::choices(n) {
                let chosen = self.layout() == layout;
                let color = rgb(if chosen { theme::ACCENT } else { theme::MUTED });
                let preview = div().relative().w(px(36.)).h(px(22.)).children(
                    layout.cells(n, 36., 22., 2., 0.).into_iter().map(|cell| {
                        div().absolute().left(px(cell.x)).top(px(cell.y)).w(px(cell.w)).h(px(cell.h))
                            .border_1().border_color(color).rounded_sm()
                    }));
                menu = menu.child(div().id(("choose-layout", layout as usize)).flex().items_center()
                    .px_2().py_2().gap_2().rounded_sm().cursor_pointer()
                    .when(chosen, |d| d.text_color(color).bg(rgb(theme::RAISED)))
                    .hover(|s| s.bg(rgb(theme::HOVER))).child(preview).child(title)
                    .on_click(cx.listener(move |this, _, _, cx| this.choose_layout(layout, cx))));
            }
        }
        Some(gpui::deferred(gpui::anchored().position(at).snap_to_window_with_margin(px(4.)).child(menu)).with_priority(2))
    }

    /// The toolbar's split button: two boxes side by side.
    pub(super) fn split_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let on = !self.split_shown().is_empty();
        let color = rgb(if on { theme::ACCENT } else { theme::MUTED });
        let half = || div().w(px(7.)).h(px(12.)).border_1().border_color(color).rounded_sm();
        let label = match (on, self.split().len()) {
            (true, _) => "Close split view",
            (_, 0) => "Split view",
            (_, MAX_SPLIT) => "Group full · 5 tabs",
            _ => "Join group",
        };
        self.icons.button("split-view", label, cx)
            .w(px(28.))
            .h(px(28.))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(2.))
            .rounded_md()
            .cursor_pointer()
            .when(on, |d| d.bg(rgb(theme::RAISED)))
            .hover(|s| s.bg(rgb(theme::RAISED)))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_split(cx)))
            .child(half())
            .child(half())
    }

    pub(super) fn resize_split(&mut self, ev: &gpui::DragMoveEvent<Divider>, _: &mut Window, cx: &mut Context<Self>) {
        let divider = *ev.drag(cx);
        if !self.split_cells().iter().any(|(_, cell)| cell.right == Some(divider)) {
            return;
        }
        let x = f32::from(ev.event.position.x - ev.bounds.left());
        self.frames[self.selected_frame].widths.move_to(divider, f32::from(ev.bounds.size.width), x);
        // The browser pump applies the new viewport sizes on its next tick.
        cx.stop_propagation();
        cx.notify();
    }

    fn divider(&self, i: usize, c: Cell, divider: Divider, cx: &mut Context<Self>) -> AnyElement {
        div().id(("split-divider", i))
            .debug_selector(move || format!("split-divider-{i}"))
            .absolute().left(px(c.x + c.w)).top(px(c.y - HEADER))
            .w(px(GUTTER)).h(px(c.h + HEADER))
            .flex().items_center().justify_center()
            .cursor(gpui::CursorStyle::ResizeLeftRight)
            .bg(rgb(theme::PANE)).hover(|s| s.bg(rgb(theme::JOINED_ACTIVE)))
            .child(div().w(px(3.)).h(px(36.)).rounded_full().bg(rgb(self.frames.get(self.selected_frame).map_or(theme::ACCENT, |f| f.color()))))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_drag(divider, |_, _, _, cx| cx.new(|_| crate::sidebar_width::Ghost))
            .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                if ev.click_count() == 2 {
                    this.frames[this.selected_frame].widths.cuts.remove(&divider.cols);
                    cx.notify();
                }
            }))
            .into_any_element()
    }

    /// The panes of the split shown: each a header and the tab's page.
    pub(super) fn split_panes(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let color = self.frames.get(self.selected_frame).map_or(theme::ACCENT, |f| f.color());
        self.split_cells()
            .into_iter()
            .flat_map(|(i, c)| {
                let t = &self.tabs[i];
                let id = t.id;
                let focused = i == self.active;
                let cover = rail_browser::app_pages::is_app_page(&t.chrome.url) && !t.painted;
                let image = if cover { None } else { t.image.clone() };
                #[cfg(debug_assertions)]
                let probe = t.meter.as_ref().zip(image.as_ref()).map(|(meter, img)| meter.snapshot(img));
                let popup = if focused { self.popup.clone() } else { None };
                let title = if t.chrome.title.is_empty() { t.chrome.url.clone() } else { t.chrome.title.clone() };
                let header = div()
                    .id(("split-header", id as usize))
                    .debug_selector(move || format!("pane-header-{i}"))
                    .on_drag(frames::TabDrag::new(id, &title), frames::TabDrag::preview)
                    .h(px(HEADER))
                    .flex()
                    .items_center()
                    .gap_1()
                    .pl_2()
                    .pr_1()
                    .text_xs()
                    .bg(rgb(theme::wash(color, focused)))
                    .text_color(rgb(if focused { theme::FG } else { theme::MUTED }))
                    .border_b_2()
                    .border_color(rgb(if focused { color } else { theme::wash(color, false) }))
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(i) = this.index_of(id) {
                            this.activate(i, cx);
                        }
                    }))
                    .child(div().flex_1().min_w(px(0.)).child(theme::one_line(title)))
                    .child(
                        self.icons.button(("split-close", id as usize), "Remove from split view", cx)
                            .px_1()
                            .rounded_sm()
                            .text_color(rgb(theme::MUTED))
                            .hover(|s| s.bg(rgb(theme::HOVER)).text_color(rgb(theme::FG)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.toggle_split_member(id, cx);
                            }))
                            .child("✕"),
                    );
                let pane = div()
                    .absolute()
                    .left(px(c.x))
                    .top(px(c.y - HEADER))
                    .w(px(c.w))
                    .h(px(c.h + HEADER))
                    .flex()
                    .flex_col()
                    .bg(rgb(theme::BG))
                    .child(header)
                    .child(
                        div().flex_1().overflow_hidden().bg(rgb(if cover { theme::BG } else { 0xffffff })).child(
                            canvas(|_, _, _| {}, move |bounds, _, window, _| {
                                if paint_frame(bounds, image, popup, window) {
                                    #[cfg(debug_assertions)]
                                    if let Some(mark) = probe { mark(); }
                                }
                            })
                                .size_full(),
                        ),
                    )
                    .when(cfg!(unibrow_gpu) && crate::test_hooks::var("UNIBROW_TEXTURE_TRIAL").as_deref() == Some("synthetic"), |pane| {
                        pane.child(div().absolute().top(px(80.)).left(px(40.)).bg(rgb(0x000080))
                            .text_color(rgb(0xffffff)).p_2().child("GPU texture"))
                    })
                    .into_any_element();
                std::iter::once(pane).chain(c.right.map(|d| self.divider(i, c, d, cx)))
            })
            .collect()
    }

    /// Wraps overlays that belong to the focused tab (dialogs, the crash
    /// screen, the context menu) so they sit over its pane.
    pub(super) fn over_focused(&self, children: Vec<AnyElement>) -> AnyElement {
        let cell = self.split_cells().into_iter().find(|(i, _)| *i == self.active).map(|(_, c)| c);
        match cell {
            Some(c) => div().absolute().left(px(c.x)).top(px(c.y)).w(px(c.w)).h(px(c.h)).children(children).into_any_element(),
            None => div().absolute().top_0().left_0().size_full().children(children).into_any_element(),
        }
    }

    /// Where tab `i`'s page starts in the page area (its pane's corner).
    pub(super) fn page_origin(&self, i: usize) -> Option<(f32, f32)> {
        self.cell_of(i).map(|c| (c.x, c.y))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_arrangement_has_a_distinct_dot_pattern() {
        for n in 2..=MAX_SPLIT {
            let mut patterns = std::collections::HashSet::new();
            for &(layout, _) in Layout::choices(n) {
                let mut centers = layout.cells(n, 20., 20., 0., 0.).into_iter()
                    .map(|c| ((2. * c.x + c.w) as i32, (2. * c.y + c.h) as i32))
                    .collect::<Vec<_>>();
                centers.sort_unstable();
                centers.dedup();
                assert_eq!(centers.len(), n);
                assert!(patterns.insert(centers), "{layout:?} for {n} panes");
            }
            assert_eq!(patterns.len(), if n == 2 { 2 } else { 6 });
        }
    }

    #[test]
    fn dragging_a_column_only_resizes_its_neighbors_and_scales_with_the_window() {
        let mut widths = Widths::default();
        let columns = |w, widths: &Widths| Layout::Columns.arrange(3, w, 600., GAP, HEADER, Some(widths));
        let initial = columns(1000., &widths);
        let divider = initial[0].right.unwrap();
        widths.move_to(divider, 1000., 200.);
        let moved = columns(1000., &widths);
        assert_eq!(moved[0].w, 196.);
        assert_eq!(moved[1].x, 204.);
        assert_eq!(moved[2], initial[2]);
        assert_eq!(columns(2008., &widths)[1].x, 408.);
        widths.move_to(divider, 1000., -100.);
        assert_eq!(columns(1000., &widths)[0].w, MIN_WIDTH);
        widths.move_to(divider, 1000., 1500.);
        assert_eq!(columns(1000., &widths)[1].w, MIN_WIDTH);
    }

    #[test]
    fn grid_dividers_align_matching_rows_and_leave_other_rows_alone() {
        for n in [3, 4, 5] {
            let grid = |widths: &Widths| Layout::Grid.arrange(n, 1200., 600., GAP, HEADER, Some(widths));
            let mut widths = Widths::default();
            let before = grid(&widths);
            widths.move_to(before[0].right.unwrap(), 1200., 280.);
            let after = grid(&widths);
            assert_eq!(after[0].w, 276.);
            if n == 4 {
                assert_eq!(after[0].w, after[2].w);
                assert_eq!(after[1].x, after[3].x);
            } else {
                assert_eq!(before[n.div_ceil(2)..], after[n.div_ceil(2)..]);
            }
        }
    }

    #[test]
    fn panes_cover_odd_and_even_sizes_without_overlap() {
        for n in 2..=MAX_SPLIT {
            for &(layout, _) in Layout::choices(n) {
                for (w,h) in [(801.,603.), (1110.,550.), (312.,240.)] {
                    let mut widths = Widths::default();
                    for cell in layout.arrange(n,w,h,GAP,HEADER,Some(&widths)) {
                        if let Some(divider) = cell.right {
                            widths.move_to(divider, w, if divider.index % 2 == 0 { -w } else { 2. * w });
                        }
                    }
                    let cells = layout.arrange(n,w,h,GAP,HEADER,Some(&widths));
                    assert_eq!(cells.len(),n);
                    for (i,c) in cells.iter().enumerate() {
                        assert!(c.x >= 0. && c.y >= HEADER && c.x + c.w <= w && c.y + c.h <= h);
                        assert_eq!(cells.iter().position(|p| p.contains(c.x + c.w/2., c.y + c.h/2.)), Some(i));
                        for other in &cells[..i] {
                            assert!(other.x + other.w <= c.x || c.x + c.w <= other.x ||
                                other.y + other.h <= c.y - HEADER || c.y + c.h <= other.y - HEADER);
                        }
                    }
                    if layout == Layout::Left { assert_eq!(cells[0].h, h - HEADER); }
                    if layout == Layout::Right { assert_eq!(cells[1].h, h - HEADER); }
                    if layout == Layout::Rows { assert_eq!(cells[1].w, w); }
                }
            }
        }
    }

    #[test]
    fn grids() {
        let two = Layout::Columns.cells(2, 1002., 800., GAP, HEADER);
        assert_eq!(two.len(), 2);
        assert_eq!((two[0].x, two[0].w), (0., 500.));
        assert_eq!((two[1].x, two[1].y, two[1].h), (502., HEADER, 800. - HEADER));
        let three = Layout::Columns.cells(3, 904., 600., GAP, HEADER);
        assert_eq!(three.iter().map(|c| c.x).collect::<Vec<_>>(), [0., 302., 604.]);
        let four = Layout::Grid.cells(4, 802., 602., GAP, HEADER);
        assert_eq!(four.iter().map(|c| (c.x, c.y)).collect::<Vec<_>>(), [(0., HEADER), (402., HEADER), (0., 302. + HEADER), (402., 302. + HEADER)]);
        assert!(four.iter().all(|c| c.w == 400. && c.h == 300. - HEADER));
        // Point lookups: the header and gaps aren't in any page.
        assert!(two[1].contains(600., 100.));
        assert!(!two[1].contains(600., 10.));
        assert!(!two[0].contains(501., 100.) && !two[1].contains(501., 100.));
    }
}
