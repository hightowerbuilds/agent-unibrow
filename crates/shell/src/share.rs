//! The drawer shown before a message leaves the app with more than its own
//! text: what would be shared, and with which provider.

use super::{Shell, chat_view, theme};
use gpui::{Context, div, prelude::*, px, rgb};
use trace::Kind;

/// A message on its way to the agent or to Jev.
pub(super) struct Request {
    pub text: String,
    pub display: Option<String>,
    pub site: Option<browsing::jev_sites::JevSite>,
    pub page: Option<String>,
}

impl Shell {
    pub(super) fn sharing(&self) -> bool {
        self.recap_preview.is_some()
    }

    pub(super) fn cancel_share(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = self.recap_preview.take().map(|r| r.display.unwrap_or(r.text)) {
            self.input.update(cx, |i, cx| i.set_text(&text, cx));
        }
        self.chat.trace.push(Kind::Info, "Sharing cancelled locally", None);
        cx.notify();
    }

    pub(super) fn share_drawer(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let request = self.recap_preview.as_ref()?;
        let prompt = request.display.as_ref().unwrap_or(&request.text);
        let mut details = div()
            .id("share-details")
            .flex_1()
            .min_w(px(0.))
            .max_h(px(72.))
            .line_height(px(18.))
            .overflow_y_scroll()
            .track_scroll(&self.share_scroll);
        let recipient = if let Some(site) = &request.site {
            details = details.child(div().child(format!(
                "Your question and page or search results from {}. No chat history, visits or attachments.",
                site.site
            )));
            "Jev".to_owned()
        } else {
            let count = self.chat.pending_recap.as_deref().unwrap_or_default().chars().count()
                + self.chat.jev_context.iter().map(|t| t.chars().count()).sum::<usize>();
            details =
                details
                    .when(count > 0, |d| {
                        d.child(div().child(format!("Earlier messages · {count} characters")))
                    })
                    .child(div().child(
                        "Includes focus sites and any pending task or undo notes. No browsing history or new attachments.",
                    ))
                    .child(div().child("The provider may have earlier session context."))
                    .when(request.page.is_none(), |d| {
                        d.child(div().child("No page included in this recap."))
                    });
            format!(
                "{} · {}",
                self.chat.settings.backend.label(),
                self.model_label(self.chat.settings.backend)
            )
        };
        if let Some(url) = &request.page {
            details = details.child(div().child(format!("Page · {url}")));
        }
        let summary = router::args::first_line(prompt, 40);
        if &summary != prompt {
            details = details.child(div().text_color(rgb(theme::FG)).child(prompt.clone()));
        }
        let button = |id: &'static str, label: &'static str, primary| {
            chat_view::decision_button(id.into(), primary, None)
                .debug_selector(move || id.to_owned())
                .child(label)
        };
        let drawer = div()
            .id("share-drawer")
            .debug_selector(|| "share-drawer".into())
            .relative()
            .flex()
            .flex_col()
            .gap_1()
            .px_3()
            .py_2()
            .border_t_1()
            .border_color(rgb(theme::WARN))
            .bg(rgb(theme::RAISED))
            .text_xs()
            .child(div().text_color(rgb(theme::WARN)).child(format!("Send to {recipient}?")))
            .child(div().text_color(rgb(theme::FG)).truncate().child(summary))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .text_color(rgb(theme::MUTED))
                    .child(details)
                    .child(chat_view::detail_indicator(self.share_scroll.clone())),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .mt_1()
                    .child(button("share-stop", "Cancel", false).on_click(cx.listener(|s, _, _, cx| {
                        s.focus_chat_pending = true;
                        s.cancel_share(cx);
                    })))
                    .child(button("share-send", "Send", true).on_click(cx.listener(|s, _, _, cx| {
                        if let Some(request) = s.recap_preview.take() {
                            s.confirm_message(request, cx)
                        }
                    }))),
            );
        Some(chat_view::slide_up("share-slide".into(), drawer))
    }
}
