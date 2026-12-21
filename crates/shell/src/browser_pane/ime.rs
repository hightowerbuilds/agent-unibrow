//! Forward Linux input-method preedit and commits to Chromium. Never expose
//! a website's surrounding field text (in particular password values).
use super::*;
use gpui::{EntityInputHandler, UTF16Selection};
use std::ops::Range;

impl EntityInputHandler for BrowserPane {
    fn text_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        None
    }
    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.preedit..self.preedit,
            reversed: false,
        })
    }
    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        (self.preedit > 0).then_some(0..self.preedit)
    }
    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.cancel_composition();
    }
    fn replace_text_in_range(&mut self, _: Option<Range<usize>>, text: &str, _: &mut Window, cx: &mut Context<Self>) {
        #[cfg(debug_assertions)]
        self.resize_guard.input();
        self.user_took_over(None, cx);
        self.preedit = 0;
        if let Some(view) = self.view() {
            view.commit_text(text);
        }
    }
    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        selection: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        #[cfg(debug_assertions)]
        self.resize_guard.input();
        self.user_took_over(None, cx);
        self.preedit = text.encode_utf16().count();
        if let Some(view) = self.view() {
            view.preedit(text, selection.unwrap_or(self.preedit..self.preedit));
        }
    }
    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(bounds)
    }
    fn character_index_for_point(
        &mut self,
        _: gpui::Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

impl BrowserPane {
    pub(super) fn cancel_composition(&mut self) {
        if std::mem::take(&mut self.preedit) != 0 && let Some(v) = self.view() {
            v.preedit("", 0..0);
        }
    }
}
