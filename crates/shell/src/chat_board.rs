//! The chat board: popped out, Models › LLM shows every open chat side by
//! side, in columns whose edges can be dragged. One column is the chat on
//! screen, with its message box and model; the others show the end of their
//! conversations, live while they work, and a click makes one the chat on
//! screen without anything moving.

use super::*;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

/// Narrowest a column gets. More chats than fit scroll sideways.
const MIN_COLUMN: f32 = 280.;
/// Width of the strip between two columns.
const EDGE: f32 = 8.;
/// Messages drawn in a column that isn't the chat on screen.
const RECENT: usize = 30;

/// The edge between two chats' columns, being dragged.
#[derive(Clone, Copy)]
struct Edge {
    left: chats::ChatId,
    right: chats::ChatId,
}

#[derive(Default)]
pub(super) struct Board {
    /// Each column's share of the width; all the same until dragged.
    shares: BTreeMap<chats::ChatId, f32>,
    /// Where the columns were last drawn.
    drawn: Rc<RefCell<BTreeMap<chats::ChatId, gpui::Bounds<gpui::Pixels>>>>,
    /// The messages of chats that aren't running, read once.
    saved: BTreeMap<chats::ChatId, Vec<Item>>,
    scrolls: BTreeMap<chats::ChatId, ScrollHandle>,
}

/// Moves the edge between two columns to `x`; both keep a usable width.
fn drag_edge(left: (f32, f32), right: (f32, f32), x: f32) -> (f32, f32) {
    // Their widths alone: the strip between them isn't theirs to share.
    let span = (left.1 - left.0) + (right.1 - right.0);
    let min = MIN_COLUMN.min(span / 2.);
    let width = (x - EDGE / 2. - left.0).clamp(min, span - min);
    (width, span - width)
}

impl Board {
    fn share(&self, id: chats::ChatId) -> f32 {
        self.shares.get(&id).copied().unwrap_or_else(|| {
            if self.shares.is_empty() { 1. } else { self.shares.values().sum::<f32>() / self.shares.len() as f32 }
        })
    }

    fn drag(&mut self, edge: Edge, x: f32) {
        let drawn = self.drawn.borrow();
        let sides = |id| drawn.get(&id).map(|b| (f32::from(b.left()), f32::from(b.right())));
        let (Some(left), Some(right)) = (sides(edge.left), sides(edge.right)) else { return };
        // From here on the shares are the widths in pixels.
        let mut shares: BTreeMap<_, _> = drawn.iter().map(|(id, b)| (*id, f32::from(b.size.width))).collect();
        let (l, r) = drag_edge(left, right, x);
        shares.insert(edge.left, l);
        shares.insert(edge.right, r);
        drop(drawn);
        self.shares = shares;
    }

    /// Whether `id`'s column shows the end of its conversation.
    pub(super) fn follows(&self, id: chats::ChatId) -> bool {
        self.scrolls.get(&id).is_some_and(|s| at_end(s.offset().y, s.max_offset().height))
    }

    pub(super) fn follow(&self, id: chats::ChatId) {
        if let Some(s) = self.scrolls.get(&id) {
            s.scroll_to_bottom();
        }
    }
}

impl Shell {
    /// The chats are side by side instead of one at a time.
    pub(super) fn board_open(&self) -> bool {
        self.sidebar.popped_out && self.tab == SidebarTab::Chat && !self.chat_list_open
    }

    /// Reads what the other columns show, and forgets chats that are gone.
    pub(super) fn prepare_board(&mut self) {
        let open: Vec<_> = self.lists.open_chats(&self.chats).iter().map(|c| c.id).collect();
        let (active, background) = (self.chat.chat_id, &self.background);
        let other = |id: &chats::ChatId| *id != active && open.contains(id);
        let board = &mut self.board;
        board.saved.retain(|id, _| other(id) && !background.contains_key(id));
        board.scrolls.retain(|id, _| other(id));
        board.shares.retain(|id, _| open.contains(id));
        board.drawn.borrow_mut().retain(|id, _| open.contains(id));
        for id in open.iter().copied().filter(|id| *id != active) {
            if !background.contains_key(&id) {
                board.saved.entry(id).or_insert_with(|| load_items(&self.chats, id));
            }
            board.scrolls.entry(id).or_insert_with(|| {
                let scroll = ScrollHandle::new();
                scroll.scroll_to_bottom();
                scroll
            });
        }
    }

    pub(super) fn render_board(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let open = self.lists.open_chats(&self.chats);
        let alone = open.len() < 2;
        let mut columns = Vec::new();
        for (i, chat) in open.iter().enumerate() {
            if i > 0 {
                columns.push(self.board_edge(Edge { left: open[i - 1].id, right: chat.id }, i, cx));
            }
            columns.push(self.board_column(chat, alone, cx));
        }
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .child(
                div().flex_none().px_3().py_2().border_b_1().border_color(rgb(theme::RULE)).child(self.chat_buttons(cx)),
            )
            .child(
                div()
                    .id("chat-board")
                    .flex()
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_x_scroll()
                    .when(alone, |d| d.justify_center())
                    .on_drag_move(cx.listener(|this, ev: &gpui::DragMoveEvent<Edge>, _, cx| {
                        let edge = *ev.drag(cx);
                        this.board.drag(edge, f32::from(ev.event.position.x));
                        cx.notify();
                    }))
                    .children(columns),
            )
            .into_any_element()
    }

    /// The strip between two columns: drag to resize, double-click to make
    /// them all the same width again.
    fn board_edge(&self, edge: Edge, i: usize, cx: &mut Context<Self>) -> gpui::AnyElement {
        div()
            .id(("board-edge", i))
            .debug_selector(move || format!("board-edge-{i}"))
            .group("board-edge")
            .w(px(EDGE))
            .h_full()
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgb(theme::BG))
            .cursor(gpui::CursorStyle::ResizeLeftRight)
            .child(
                div().w(px(3.)).h(px(44.)).rounded_full().bg(rgb(theme::RULE)).group_hover("board-edge", |s| s.bg(rgb(theme::ACCENT))),
            )
            .on_drag(edge, |_, _, _, cx| cx.new(|_| sidebar_width::Ghost))
            .on_click(cx.listener(|this, ev: &gpui::ClickEvent, _, cx| {
                if ev.click_count() == 2 {
                    this.board.shares.clear();
                    cx.notify();
                }
            }))
            .into_any_element()
    }

    fn board_column(&self, chat: &chats::Chat, alone: bool, cx: &mut Context<Self>) -> gpui::AnyElement {
        let id = chat.id;
        let active = id == self.chat.chat_id;
        let color = self.chat_color(id);
        let live = if active { Some(&self.chat) } else { self.background.get(&id) };
        let state = match live {
            Some(c) if (!active && c.waiting(cx)) || !c.approvals.is_empty() => Some(("Your turn", theme::WARN)),
            Some(c) if c.busy => Some(("● Working", color)),
            _ => None,
        };
        let header = div()
            .flex()
            .items_center()
            .gap_2()
            .flex_none()
            .px_3()
            .py_2()
            .text_xs()
            .border_b_1()
            .border_color(rgb(theme::RULE))
            .bg(theme::tint(color, if active { 0x24 } else { 0x0d }))
            .child(
                div()
                    .id("board-title")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.))
                    // Double-click the title to rename the chat.
                    .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, window, cx| {
                        if ev.click_count() >= 2 {
                            this.start_rename(id, false, window, cx);
                        }
                    }))
                    .child(
                        div()
                            .text_sm()
                            .when(active, |d| d.font_weight(gpui::FontWeight::SEMIBOLD))
                            .text_color(rgb(if active { theme::FG } else { theme::MUTED }))
                            .child(self.strip_title(id, chat.title.clone(), cx)),
                    )
                    .children(self.chat_model(chat).map(|m| {
                        div().text_size(px(10.)).font_family(theme::MONO).text_color(rgb(color)).child(theme::one_line(m))
                    })),
            )
            .children(state.map(|(label, color)| div().flex_none().text_color(rgb(color)).child(label)))
            .child(
                self.icons
                    .button(SharedString::from(format!("board-close-{id}")), "Close chat", cx)
                    .flex_none()
                    .px_1()
                    .rounded_sm()
                    .text_color(rgb(theme::MUTED))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(theme::HOVER)).text_color(rgb(theme::FG)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.close_chat(id, false, cx);
                    }))
                    .child("×"),
            );
        let drawn = self.board.drawn.clone();
        let mut column = div()
            .id(SharedString::from(format!("board-chat-{id}")))
            .debug_selector(move || format!("board-chat-{id}"))
            .relative()
            .flex()
            .flex_col()
            .h_full()
            .flex_shrink_0()
            .flex_basis(px(0.))
            .min_w(px(MIN_COLUMN))
            .when(alone, |d| d.max_w(px(POPPED_WIDTH)).border_x_1().border_color(rgb(theme::RULE)))
            .bg(rgb(if active { theme::PANE } else { theme::BG }))
            .child(
                gpui::canvas(
                    move |bounds, _, _| {
                        drawn.borrow_mut().insert(id, bounds);
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(div().h(px(2.)).flex_none().bg(theme::tint(color, if active { 255 } else { 90 })))
            .child(header);
        column.style().flex_grow = Some(self.board.share(id));
        if active {
            return column
                .child(self.render_conversation(cx))
                .child(self.render_model_bar(cx))
                .when(self.model_menu.open && !self.model_menu.new_chat, |d| {
                    // Above the backdrop that closes it.
                    d.child(gpui::deferred(self.render_model_menu(cx)).with_priority(1))
                })
                .into_any_element();
        }
        column
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, window, cx| {
                this.switch_from_strip(id, window, cx);
                this.focus_chat_pending = true;
                cx.notify();
            }))
            .child(self.board_messages(id, cx))
            .child(self.board_message_box(id, live))
            .into_any_element()
    }

    /// The end of a conversation that isn't the one on screen.
    fn board_messages(&self, id: chats::ChatId, cx: &mut Context<Self>) -> gpui::AnyElement {
        let items = match self.background.get(&id) {
            Some(chat) => chat.items.as_slice(),
            None => self.board.saved.get(&id).map(Vec::as_slice).unwrap_or_default(),
        };
        let skipped = items.len().saturating_sub(RECENT);
        let rows: Vec<_> =
            items.iter().enumerate().skip(skipped).map(|(i, item)| self.render_item(i, item, false, cx).into_any_element()).collect();
        let note = |text: String| div().text_xs().text_color(rgb(theme::chat::SECONDARY)).child(text);
        div()
            .id("board-messages")
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .gap_3()
            .p_3()
            .overflow_y_scroll()
            .when_some(self.board.scrolls.get(&id), |d, scroll| d.track_scroll(scroll))
            .when(skipped > 0, |d| d.child(note(format!("Click to see {skipped} earlier messages"))))
            .when(items.is_empty(), |d| d.child(note("Nothing here yet.".into())))
            .children(rows)
            .into_any_element()
    }

    /// Stands where the message box appears once the column is clicked,
    /// with the draft left there.
    fn board_message_box(&self, id: chats::ChatId, live: Option<&background::ChatSession>) -> gpui::AnyElement {
        let draft = self.recovery.memory.get(&id).cloned().unwrap_or_default();
        let (text, color) = match live {
            Some(c) if !c.approvals.is_empty() => ("The agent needs your OK. Click to review.".to_string(), theme::WARN),
            Some(c) if c.busy && draft.is_empty() => {
                (if c.status.is_empty() { "Working…".into() } else { c.status.to_string() }, theme::chat::SECONDARY)
            }
            _ if draft.is_empty() => ("Click to write here…".to_string(), theme::chat::SECONDARY),
            _ => (draft, theme::chat::USER),
        };
        div()
            .flex_none()
            .p_3()
            .border_t_1()
            .border_color(rgb(theme::RULE))
            .child(div().px_3().py_2().rounded_md().bg(rgb(theme::PANE)).text_sm().text_color(rgb(color)).child(theme::one_line(text)))
            .into_any_element()
    }
}

/// Two arrows pointing apart, corner to corner: pop the sidebar out.
pub(super) fn pop_out_icon() -> impl IntoElement {
    gpui::canvas(
        |_, _, _| {},
        |bounds, _, window, _| {
            let at = |(x, y): (f32, f32)| bounds.origin + gpui::point(px(x), px(y));
            for line in [
                &[(11., 3.), (17., 3.), (17., 9.)],
                &[(17., 3.), (11.5, 8.5), (11.5, 8.5)],
                &[(9., 17.), (3., 17.), (3., 11.)],
                &[(3., 17.), (8.5, 11.5), (8.5, 11.5)],
            ] {
                let mut path = gpui::PathBuilder::stroke(px(1.8));
                path.move_to(at(line[0]));
                path.line_to(at(line[1]));
                if line[2] != line[1] {
                    path.line_to(at(line[2]));
                }
                if let Ok(path) = path.build() {
                    window.paint_path(path, rgb(theme::FG));
                }
            }
        },
    )
    .size(px(20.))
    .flex_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_edge_moves_between_two_columns_and_leaves_both_usable() {
        assert_eq!(drag_edge((0., 500.), (508., 1008.), 704.), (700., 300.));
        assert_eq!(drag_edge((0., 500.), (508., 1008.), 20.), (MIN_COLUMN, 1000. - MIN_COLUMN));
        assert_eq!(drag_edge((100., 300.), (308., 508.), 9999.), (200., 200.));
    }
}
