//! The card shown before a message leaves the app with more than its own
//! text: what would be shared, and with which provider.

use super::{Shell, theme};
use gpui::{AnyElement, Context, div, prelude::*, rgb};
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
        self.share.is_some() || self.recap_preview.is_some()
    }

    pub(super) fn cancel_share(&mut self, cx: &mut Context<Self>) {
        let draft = self
            .share
            .take()
            .map(|p| p.draft())
            .or_else(|| self.recap_preview.take().map(|r| r.display.unwrap_or(r.text)));
        if let Some(text) = draft {
            self.input.update(cx, |i, cx| i.set_text(&text, cx));
        }
        self.trace.push(Kind::Info, "Sharing cancelled locally", None);
        cx.notify();
    }

    pub(super) fn share_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut card = div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .text_xs()
            .rounded_md()
            .border_1()
            .border_color(rgb(theme::RULE))
            .bg(rgb(theme::RAISED));
        if let Some(p) = &self.share {
            card = self.subq_rows(card, p, cx);
        } else if let Some(r) = &self.recap_preview {
            let prompt = r.display.as_ref().unwrap_or(&r.text).clone();
            if let Some(site) = &r.site {
                card = card.child("Share with Jev or SubQ Snap").child(format!(
                    "Your question and page or search results from {}. No chat history, visits or attachments.",
                    site.site
                ));
            } else {
                let count = self.pending_recap.as_deref().unwrap_or_default().chars().count()
                    + self.jev_context.iter().map(|t| t.chars().count()).sum::<usize>();
                card = card
                    .child(format!("Share with {} · {}", self.settings.backend.label(), self.model_label(self.settings.backend)))
                    .child(format!("Earlier messages · {count} characters. Includes focus sites and any pending task or undo notes."))
                    .child("No browsing history or new attachments. The provider may also have earlier session context.");
                if r.page.is_none() {
                    card = card.child("No page included in this recap.");
                }
            }
            if let Some(url) = &r.page {
                card = card.child(div().truncate().child(format!("Page · {url}")));
            }
            card = card.child(div().truncate().child(prompt));
        }
        card.child(
            div()
                .flex()
                .gap_2()
                .child(
                    Self::small_button("share-send".into(), "Send", true).on_click(cx.listener(|s, _, _, cx| {
                        if let Some(request) = s.recap_preview.take() {
                            s.confirm_message(request, cx)
                        } else {
                            s.send_subq(cx)
                        }
                    })),
                )
                .child(
                    Self::small_button("share-stop".into(), "Cancel", false)
                        .on_click(cx.listener(|s, _, _, cx| s.cancel_share(cx))),
                ),
        )
        .into_any_element()
    }
}
