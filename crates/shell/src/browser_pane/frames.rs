//! A frame owns its arrangement. The tabs themselves stay in the normal
//! strip and keep their browser, history and stable ID across switches.
use super::*;
use rail_browser::bridge::MAX_SPLIT;
use serde::{Deserialize, Serialize};

// Use live tab IDs in the window and strip indices in session checkpoints.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Frame<T> {
    pub tabs: Vec<T>,
    pub focused: T,
    pub layout: split::Layout,
    pub widths: split::Widths,
}

impl<T: Copy> Frame<T> {
    pub(super) fn remap<U>(&self, map: impl Fn(T) -> Option<U>) -> Option<Frame<U>> {
        Some(Frame {
            tabs: self.tabs.iter().copied().map(&map).collect::<Option<_>>()?,
            focused: map(self.focused)?,
            layout: self.layout,
            widths: self.widths.clone(),
        })
    }
}

impl BrowserPane {
    pub(super) fn frame_of(&self, id: u32) -> Option<usize> {
        self.frames.iter().position(|f| f.tabs.contains(&id))
    }

    pub(super) fn split(&self) -> &[u32] {
        self.frames.get(self.selected_frame).map_or(&[], |f| &f.tabs)
    }

    pub(super) fn focus_frame_tab(&mut self, id: u32) {
        if let Some(index) = self.frame_of(id) {
            self.selected_frame = index;
            let frame = &mut self.frames[index];
            frame.focused = id;
            self.layouts[frame.tabs.len() - 2] = frame.layout;
        }
    }

    pub(super) fn remove_frame(&mut self, index: usize) {
        self.frames.remove(index);
        if self.selected_frame > index || self.selected_frame >= self.frames.len() {
            self.selected_frame = self.selected_frame.saturating_sub(1);
        }
    }

    // Removing a member from a hidden frame must not disturb the visible one.
    pub(super) fn split_forget(&mut self, id: u32) {
        let Some(index) = self.frame_of(id) else { return };
        let frame = &mut self.frames[index];
        frame.tabs.retain(|t| *t != id);
        if frame.tabs.len() < 2 {
            self.remove_frame(index);
        } else {
            if frame.focused == id {
                frame.focused = frame.tabs[0];
            }
            frame.layout = self.layouts[frame.tabs.len() - 2];
        }
    }

    /// Start with the active solo tab and its nearest free neighbor. If
    /// already in a frame, use two free tabs. Fill empty slots with Home.
    pub(super) fn new_frame(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        let mut ids: Vec<_> = self
            .tabs
            .iter()
            .cycle()
            .skip(self.active)
            .take(self.tabs.len())
            .map(|t| t.id)
            .filter(|id| self.frame_of(*id).is_none())
            .take(2)
            .collect();
        let home = crate::preferences::homepage();
        let views = (ids.len()..2)
            .map(|_| self.user_tab_view(&home, false))
            .collect::<Result<Vec<_>, _>>()?;
        for view in views {
            ids.push(self.add_tab(view, &home, false, None, cx));
        }
        self.show_page(cx);
        self.set_split(ids, cx)
    }

    pub(super) fn frame_bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if self.frames.is_empty() {
            return None;
        }
        let visible = !self.split_shown().is_empty() && !self.sidebar_tab_shown();
        let buttons = self.frames.iter().enumerate().map(|(i, frame)| {
            let selected = visible && self.selected_frame == i;
            let focus = frame.focused;
            let title = frame
                .tabs
                .iter()
                .filter_map(|id| self.index_of(*id))
                .map(|j| {
                    let tab = &self.tabs[j].chrome;
                    if tab.title.is_empty() {
                        tab.url.as_str()
                    } else {
                        tab.title.as_str()
                    }
                })
                .collect::<Vec<_>>()
                .join(" · ");
            self.icons
                .button(
                    ("frame", i),
                    format!("Frame {} · {}", i + 1, title.chars().take(80).collect::<String>()),
                    cx,
                )
                .debug_selector(move || format!("frame-{i}"))
                .flex_none()
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .bg(rgb(if selected { theme::JOINED_ACTIVE } else { theme::RAISED }))
                .text_color(rgb(if selected { theme::FG } else { theme::MUTED }))
                .hover(|s| s.bg(rgb(theme::JOINED)))
                .child(format!("Frame {}", i + 1))
                .child(
                    div()
                        .text_color(rgb(theme::ACCENT))
                        .child("•".repeat(frame.tabs.len().min(MAX_SPLIT))),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(index) = this.index_of(focus) {
                        this.show_page(cx);
                        this.activate(index, cx);
                    }
                }))
        });
        Some(
            div()
                .key_context(crate::tooltip::CONTEXT)
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py_1()
                .bg(rgb(theme::PANE))
                .text_xs()
                .child(
                    div()
                        .id("frame-list")
                        .flex()
                        .items_center()
                        .min_w(px(0.))
                        .gap_1()
                        .overflow_x_scroll()
                        .children(buttons),
                )
                .child(
                    self.icons
                        .button("new-frame", "New frame", cx)
                        .flex_none()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .cursor_pointer()
                        .text_color(rgb(theme::ACCENT))
                        .hover(|s| s.bg(rgb(theme::JOINED)))
                        .child("+ New frame")
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Err(reason) = this.new_frame(cx) {
                                this.notice = Some((reason, Instant::now()));
                                cx.notify();
                            }
                        })),
                ),
        )
    }
}
