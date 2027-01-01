//! Popped out in a wide window, a sidebar page fills the whole window: its
//! sub-tabs down the left edge, lists beside what's chosen in them, and
//! panels in columns. Narrower, it keeps the sidebar's own layout.

use super::*;
use gpui::AnyElement;

/// Narrowest window that gets the full layout.
const ROOMY: f32 = 900.;
const MENU_WIDTH: f32 = 180.;

/// What is opened out beside each list. `None`: the first one.
#[derive(Default)]
pub(super) struct Picked {
    pub(super) visit: Option<i64>,
    pub(super) trace: Option<usize>,
    pub(super) change: Option<i64>,
}

/// A list and, beside it, what's chosen in it. The list scrolls itself;
/// `key` names the choice, so each one opens at its top.
pub(super) fn panes(id: &'static str, key: impl std::fmt::Display, list: impl IntoElement, detail: impl IntoElement) -> gpui::Div {
    div()
        .flex()
        .flex_1()
        .min_h(px(0.))
        .child(
            div()
                .debug_selector(move || format!("{id}-list"))
                .flex()
                .flex_col()
                .h_full()
                .min_w(px(0.))
                .flex_basis(gpui::relative(0.56))
                .child(list),
        )
        .child(
            div()
                .id(SharedString::from(format!("{id}-detail-{key}")))
                .debug_selector(move || format!("{id}-detail"))
                .h_full()
                .min_w(px(0.))
                .flex_basis(gpui::relative(0.44))
                .border_l_1()
                .border_color(rgb(theme::RULE))
                .overflow_y_scroll()
                .child(div().flex().flex_col().gap_3().p_4().child(detail)),
        )
}

/// Sub-tabs and the page chosen in them: a menu down the left edge when
/// full, a row above the page in the sidebar.
pub(super) fn pages(full: bool, tabs: impl IntoIterator<Item = gpui::Stateful<gpui::Div>>, body: AnyElement) -> AnyElement {
    let menu = div().flex().gap_1().border_color(rgb(theme::RULE)).children(tabs);
    let page = div().flex().flex_1().min_h(px(0.));
    if full {
        page.child(menu.debug_selector(|| "full-menu".into()).flex_col().flex_none().w(px(MENU_WIDTH)).h_full().p_2().border_r_1())
            .child(div().debug_selector(|| "full-page".into()).flex().flex_col().flex_1().min_w(px(0.)).h_full().child(body))
            .into_any_element()
    } else {
        page.flex_col().child(menu.flex_wrap().items_center().px_2().py_1().border_b_1()).child(body).into_any_element()
    }
}

/// One of the sub-tabs for `pages`.
pub(super) fn page_tab(id: impl Into<SharedString>, label: impl Into<SharedString>, selected: bool, full: bool) -> gpui::Stateful<gpui::Div> {
    let id: SharedString = id.into();
    div()
        .id(id.clone())
        .debug_selector(move || id.to_string())
        .px_3()
        .py(px(3.))
        .rounded_md()
        .text_xs()
        .when(full, |d| d.py_2().text_sm())
        .text_color(rgb(if selected { theme::FG } else { theme::MUTED }))
        .when(selected, |d| d.bg(rgb(theme::RAISED)))
        .when(!selected, |d| d.cursor_pointer().hover(|s| s.text_color(rgb(theme::FG))))
        .child(label.into())
}

/// Panels in `count` columns, each put in the shortest one so far. With
/// every panel comes roughly how tall it is.
pub(super) fn columns(count: usize, panels: impl IntoIterator<Item = (usize, AnyElement)>) -> gpui::Div {
    let mut cols: Vec<(usize, gpui::Div)> =
        (0..count.max(1)).map(|_| (0, div().flex().flex_col().flex_1().min_w(px(0.)).gap_3())).collect();
    for (tall, panel) in panels {
        let (i, (so_far, col)) = cols.iter_mut().enumerate().min_by_key(|(_, (t, _))| *t).map(|(i, c)| (i, std::mem::replace(c, (0, div())))).unwrap();
        cols[i] = (so_far + tall + 1, col.child(panel));
    }
    div().flex().items_start().flex_none().w_full().gap_3().children(cols.into_iter().map(|(_, c)| c))
}

pub(super) fn panel() -> gpui::Div {
    div().flex().flex_col().flex_none().gap_2().bg(rgb(theme::BG)).rounded_lg().p_4()
}

/// What a value is, and the value.
pub(super) fn fact(label: &'static str, value: impl Into<SharedString>) -> gpui::Div {
    div()
        .flex()
        .gap_3()
        .text_sm()
        .child(div().w(px(120.)).flex_none().text_color(rgb(theme::MUTED)).child(label))
        .child(div().flex_1().min_w(px(0.)).text_color(rgb(theme::FG)).child(value.into()))
}

pub(super) fn note(text: impl Into<SharedString>) -> gpui::Div {
    div().text_xs().text_color(rgb(theme::MUTED)).child(text.into())
}

/// The name of what's opened out.
pub(super) fn title(text: impl Into<SharedString>) -> gpui::Div {
    div().text_size(px(20.)).text_color(rgb(theme::FG)).child(text.into())
}

/// A line in a list, marked when it's the one opened out.
pub(super) fn line(id: impl Into<gpui::ElementId>, chosen: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .gap_3()
        .px_3()
        .py_2()
        .rounded_md()
        .border_l_2()
        .border_color(theme::tint(theme::ACCENT, if chosen { 255 } else { 0 }))
        .when(chosen, |d| d.bg(rgb(theme::RAISED)))
        .when(!chosen, |d| d.cursor_pointer().hover(|s| s.bg(rgb(theme::BG))))
}

impl Shell {
    /// The page showing fills the window.
    pub(super) fn full_screen(&self) -> bool {
        self.sidebar.popped_out && self.sidebar.span >= ROOMY
    }

    /// How many columns of panels fit beside the menu.
    pub(super) fn full_columns(&self) -> usize {
        if self.sidebar.span >= 1700. { 3 } else { 2 }
    }
}
