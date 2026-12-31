//! A frame owns its arrangement. The tabs themselves stay in the normal
//! strip and keep their browser, history and stable ID across switches.
use super::tab_icons::TabIcon;
use super::*;
use rail_browser::bridge::{MAX_FRAME_NAME, MAX_SPLIT};
use serde::{Deserialize, Serialize};

pub(super) struct TabDrag {
    id: u32,
    label: SharedString,
}

impl TabDrag {
    pub(super) fn new(id: u32, title: &str) -> Self {
        Self {
            id,
            label: title.chars().take(48).collect::<String>().into(),
        }
    }

    pub(super) fn preview(&self, offset: gpui::Point<Pixels>, _: &mut Window, cx: &mut App) -> Entity<TabPreview> {
        cx.new(|_| TabPreview {
            offset,
            label: self.label.clone(),
        })
    }
}

pub(super) struct TabPreview {
    offset: gpui::Point<Pixels>,
    label: SharedString,
}

impl Render for TabPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        // GPUI anchors the preview to the source. Keep the drop target visible under the pointer.
        div().child(
            div()
                .absolute()
                .left(self.offset.x + px(12.))
                .top(self.offset.y + px(18.))
                .w(px(190.))
                .truncate()
                .rounded_md()
                .px_2()
                .py_1()
                .shadow_md()
                .bg(rgb(theme::JOINED_ACTIVE))
                .font_family(theme::SANS)
                .text_xs()
                .text_color(rgb(theme::FG))
                .child(self.label.clone()),
        )
    }
}

/// A frame's button while tab `id` is held over it.
fn drop_style(s: gpui::StyleRefinement, members: &[u32], id: u32) -> gpui::StyleRefinement {
    if members.contains(&id) {
        s
    } else if members.len() == MAX_SPLIT {
        s.bg(rgb(theme::ERROR)).text_color(rgb(theme::BG))
    } else {
        s.bg(rgb(theme::ACCENT)).text_color(rgb(theme::BG))
    }
}

fn clean_name(text: &str) -> String {
    text.trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_FRAME_NAME)
        .collect::<String>()
        .trim()
        .to_owned()
}

// Use live tab IDs in the window and strip indices in session checkpoints.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Frame<T> {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    pub tabs: Vec<T>,
    pub focused: T,
    pub layout: split::Layout,
    pub widths: split::Widths,
    /// Shown as one button in the tab bar instead of a tab for each page.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub collapsed: bool,
    /// Which of [`theme::MARKS`] it's marked with. Older sessions have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<u8>,
}

impl<T: Copy> Frame<T> {
    pub(super) fn valid_name(&self) -> bool {
        self.name == clean_name(&self.name)
    }

    pub(super) fn valid_color(&self) -> bool {
        self.color.is_none_or(|c| usize::from(c) < theme::MARKS.len())
    }

    pub(super) fn color(&self) -> u32 {
        theme::MARKS[usize::from(self.color.unwrap_or_default()) % theme::MARKS.len()]
    }

    pub(super) fn label(&self, index: usize) -> String {
        if self.name.is_empty() {
            format!("Frame {}", index + 1)
        } else {
            format!("{} · {}", index + 1, self.name)
        }
    }

    pub(super) fn remap<U>(&self, map: impl Fn(T) -> Option<U>) -> Option<Frame<U>> {
        Some(Frame {
            name: self.name.clone(),
            tabs: self.tabs.iter().copied().map(&map).collect::<Option<_>>()?,
            focused: map(self.focused)?,
            layout: self.layout,
            widths: self.widths.clone(),
            collapsed: self.collapsed,
            color: self.color,
        })
    }
}

impl BrowserPane {
    /// Adds a frame, in the color fewest others have unless it has its own.
    pub(super) fn push_frame(&mut self, mut frame: Frame<u32>) {
        frame.color.get_or_insert_with(|| theme::next_mark(self.frames.iter().filter_map(|f| f.color)));
        self.frames.push(frame);
    }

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
        self.renaming_frame = self.renaming_frame.and_then(|editing| match editing.cmp(&index) {
            std::cmp::Ordering::Equal => None,
            std::cmp::Ordering::Greater => Some(editing - 1),
            std::cmp::Ordering::Less => Some(editing),
        });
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

    /// Use an existing member as the destination anchor. Removing a tab
    /// from a pair can dissolve its frame and shift the destination index.
    fn move_to_frame(&mut self, id: u32, anchor: u32, cx: &mut Context<Self>) {
        let Some(tab) = self.index_of(id) else { return };
        let Some(target) = self.frame_of(anchor) else { return };
        if self.frames[target].tabs.contains(&id) {
            return;
        }
        if self.frames[target].tabs.len() >= MAX_SPLIT {
            self.notice = Some((format!("Frame full · {MAX_SPLIT} tabs maximum"), Instant::now()));
            cx.notify();
            return;
        }
        self.split_forget(id);
        let target = self
            .frame_of(anchor)
            .expect("removing a different frame keeps the destination");
        self.add_to_frame(target, id);
        self.show_page(cx);
        self.activate(tab, cx);
    }

    pub(super) fn add_to_frame(&mut self, index: usize, id: u32) {
        let frame = &mut self.frames[index];
        frame.tabs.push(id);
        frame.layout = self.layouts[frame.tabs.len() - 2];
    }

    pub(super) fn rename_tab_frame(&mut self, id: u32, name: &str, cx: &mut Context<Self>) -> Result<(), String> {
        let index = self.frame_of(id).ok_or_else(|| format!("Tab {id} is not in a frame. List tabs to check membership."))?;
        if self.renaming_frame == Some(index) {
            return Err("The user is editing this frame name.".into());
        }
        self.frames[index].name = clean_name(name);
        cx.notify();
        Ok(())
    }

    fn rename_frame(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(frame) = self.frames.get(index) else { return };
        self.renaming_frame = Some(index);
        self.frame_name
            .update(cx, |input, cx| input.set_text_selected(&frame.name, cx));
        window.focus(&self.frame_name.focus_handle(cx));
        cx.notify();
    }

    pub(super) fn finish_frame_name(&mut self, name: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.renaming_frame.take() else { return };
        if let Some(name) = name {
            self.frames[index].name = clean_name(name);
        }
        window.focus(&self.page_focus);
        cx.notify();
    }

    /// Folds the frame that tab `id` is in to one tab bar button, or opens it out.
    pub(super) fn collapse_frame(&mut self, id: u32, collapsed: bool, cx: &mut Context<Self>) {
        if let Some(index) = self.frame_of(id) {
            self.frames[index].collapsed = collapsed;
            self.tab_menu = None;
            cx.notify();
        }
    }

    /// Silences every tab of the frame, or if all are silent, none.
    fn toggle_frame_mute(&mut self, id: u32, cx: &mut Context<Self>) {
        let Some(index) = self.frame_of(id) else { return };
        let ids = self.frames[index].tabs.clone();
        let sounding = |t: &&mut Tab| ids.contains(&t.id) && t.sounds();
        let muted = !self.tabs.iter_mut().filter(sounding).all(|t| t.audio.muted);
        for t in self.tabs.iter_mut().filter(sounding) {
            t.view.set_audio_muted(muted);
            t.audio.muted = muted;
        }
        cx.notify();
    }

    /// The titles of a frame's tabs, for its tooltip.
    fn frame_titles(&self, frame: &Frame<u32>) -> String {
        let titles: Vec<_> = frame
            .tabs
            .iter()
            .filter_map(|id| self.index_of(*id))
            .map(|i| {
                let tab = &self.tabs[i].chrome;
                if tab.title.is_empty() { tab.url.as_str() } else { tab.title.as_str() }
            })
            .collect();
        titles.join(" · ").chars().take(80).collect()
    }

    /// A collapsed frame's button in the tab bar: its number and name, its
    /// tabs' icons, sound, and the arrow that opens it out again.
    pub(super) fn collapsed_frame(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let frame = &self.frames[index];
        let (focus, members) = (frame.focused, frame.tabs.clone());
        let active = !self.sidebar_shown && self.tabs.get(self.active).is_some_and(|t| members.contains(&t.id));
        let agents = self.agent_marked().is_some_and(|id| members.contains(&id));
        let tabs = || frame.tabs.iter().filter_map(|id| self.index_of(*id)).map(|i| &self.tabs[i]);
        let sound = tabs().any(|t| t.sounds()).then(|| {
            let muted = tabs().filter(|t| t.sounds()).all(|t| t.audio.muted);
            let audible = tabs().any(|t| t.audio.audible && !t.audio.muted);
            let name = if muted { "Unmute frame" } else { "Mute frame" };
            self.tab_icon_button(("frame-sound", focus as usize), name, TabIcon::sound(audible, muted), cx)
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_frame_mute(focus, cx)))
        });
        div()
            .debug_selector(move || format!("collapsed-frame-{index}"))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(2.))
            .px_1()
            .py_1()
            .rounded_t_md()
            .border_t_2()
            .border_color(rgb(frame.color()))
            .text_xs()
            .bg(rgb(theme::wash(frame.color(), active)))
            .text_color(rgb(theme::FG))
            .drag_over::<TabDrag>(move |s, drag, _, _| drop_style(s, &members, drag.id))
            .on_drop(cx.listener(move |this, drag: &TabDrag, _, cx| this.move_to_frame(drag.id, focus, cx)))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                    this.rename_frame(index, window, cx);
                }),
            )
            .child(
                self.icons
                    .button(
                        ("collapsed-frame", focus as usize),
                        format!("{} · {}", frame.label(index), self.frame_titles(frame)),
                        cx,
                    )
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_1()
                    .rounded_sm()
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(theme::HOVER)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(i) = this.index_of(focus) {
                            this.show_page(cx);
                            this.activate(i, cx);
                        }
                    }))
                    .child(div().flex_none().text_color(rgb(frame.color())).child(format!("◫ {}", index + 1)))
                    .when(!frame.name.is_empty(), |d| d.child(div().max_w(px(100.)).truncate().child(frame.name.clone())))
                    .children(tabs().map(|t| t.icon())),
            )
            .when(agents, |d| d.child(tabs::agent_badge()))
            .children(sound)
            .child(
                self.tab_icon_button(("expand-frame", focus as usize), "Expand frame", TabIcon::Expand, cx)
                    .on_click(cx.listener(move |this, _, _, cx| this.collapse_frame(focus, false, cx))),
            )
    }

    fn name_editor(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .bg(rgb(theme::PANE))
            .text_xs()
            .on_action(cx.listener(|this, _: &crate::StopAgent, window, cx| {
                this.finish_frame_name(None, window, cx);
            }))
            .child(div().flex_1().min_w(px(0.)).max_w(px(370.)).child(self.frame_name.clone()))
            .child(
                self.icons
                    .button("frame-save", "Save frame name", cx)
                    .cursor_pointer()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(rgb(theme::JOINED_ACTIVE))
                    .text_color(rgb(theme::FG))
                    .hover(|s| s.bg(rgb(theme::HOVER)))
                    .child("Save")
                    .on_click(cx.listener(|this, _, window, cx| {
                        let name = this.frame_name.read(cx).text().to_owned();
                        this.finish_frame_name(Some(&name), window, cx);
                    })),
            )
            .child(
                self.icons
                    .button("frame-cancel", "Cancel rename", cx)
                    .cursor_pointer()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .text_color(rgb(theme::MUTED))
                    .hover(|s| s.bg(rgb(theme::HOVER)))
                    .child("Cancel")
                    .on_click(cx.listener(|this, _, window, cx| this.finish_frame_name(None, window, cx))),
            )
    }

    pub(super) fn frame_bar(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        if self.frames.is_empty() {
            return None;
        }
        if self.renaming_frame.is_some() {
            return Some(self.name_editor(cx).into_any_element());
        }
        let visible = !self.split_shown().is_empty() && !self.sidebar_tab_shown();
        let buttons = self.frames.iter().enumerate().map(|(i, frame)| {
            let selected = visible && self.selected_frame == i;
            let focus = frame.focused;
            let label = frame.label(i);
            let members = frame.tabs.clone();
            self.icons
                .button(
                    ("frame", i),
                    format!("{label} · {}", self.frame_titles(frame)),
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
                .bg(rgb(theme::RAISED))
                .when(selected, |d| d.font_weight(gpui::FontWeight::SEMIBOLD))
                .text_color(rgb(if selected { theme::FG } else { theme::MUTED }))
                .hover(|s| s.bg(rgb(theme::HOVER)))
                .drag_over::<TabDrag>(move |s, drag, _, _| drop_style(s, &members, drag.id))
                .on_drop(cx.listener(move |this, drag: &TabDrag, _, cx| this.move_to_frame(drag.id, focus, cx)))
                .child(div().max_w(px(160.)).truncate().child(label))
                .child(
                    div()
                        .text_color(rgb(frame.color()))
                        .child("•".repeat(frame.tabs.len().min(MAX_SPLIT))),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, _, window, cx| {
                        // Keep the button's default mouse focus out of the editor.
                        window.prevent_default();
                        cx.stop_propagation();
                        this.rename_frame(i, window, cx);
                    }),
                )
                .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, window, cx| {
                    if ev.click_count() == 2 {
                        this.rename_frame(i, window, cx);
                        return;
                    }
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
                .bg(theme::surface())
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
                .when(visible, |bar| {
                    bar.child(
                        self.icons
                            .button("frame-rename", "Rename frame", cx)
                            .flex_none()
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .cursor_pointer()
                            .text_color(rgb(theme::MUTED))
                            .hover(|s| s.bg(rgb(theme::HOVER)).text_color(rgb(theme::FG)))
                            .child("Rename")
                            .on_click(cx.listener(|this, _, window, cx| this.rename_frame(this.selected_frame, window, cx))),
                    )
                })
                .child(
                    self.icons
                        .button("new-frame", "New frame", cx)
                        .flex_none()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .cursor_pointer()
                        .text_color(rgb(theme::MUTED))
                        .hover(|s| s.bg(rgb(theme::HOVER)).text_color(rgb(theme::FG)))
                        .child("+ New frame")
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Err(reason) = this.new_frame(cx) {
                                this.notice = Some((reason, Instant::now()));
                                cx.notify();
                            }
                        })),
                )
                .into_any_element(),
        )
    }
}
