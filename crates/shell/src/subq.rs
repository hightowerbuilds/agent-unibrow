//! One read-only question about the current chat, focus site and visible page.

use super::{ItemKind, RECAP_CHARS, Shell, site_of, test_hooks, theme};
use agent_core::subq;
use browsing::HistoryQuery;
use gpui::{AnyElement, Context, SharedString, div, prelude::*, rgb};
use serde_json::json;
use std::time::Duration;
use trace::Kind;

pub(super) struct Request {
    pub text: String,
    pub display: Option<String>,
    pub site: Option<browsing::jev_sites::JevSite>,
    pub page: Option<String>,
}

pub(super) struct Preview {
    question: String,
    site: String,
    url: String,
    snapshot: futures::channel::oneshot::Receiver<Result<serde_json::Value, String>>,
    include: [bool; 3],
}

enum Update {
    Text(String),
    Finished(Result<(), String>),
}

impl Shell {
    pub(super) fn ask_subq(&mut self, question: String, cx: &mut Context<Self>) -> bool {
        if self.busy || self.needs_key || self.sharing() || self.preview.is_some() {
            self.notice("Finish the current request or key entry before asking SubQ.".into());
            cx.notify();
            return false;
        }
        let pane = self.browser.read(cx);
        let (url, _) = pane.location();
        let Some(site) = site_of(&url).filter(|s| self.store.is_focused(s)) else {
            self.notice("Open a page on a focus site to ask SubQ about it.".into());
            cx.notify();
            return false;
        };
        if question.trim().is_empty() {
            self.notice(format!(
                "Type a question, then click Ask SubQ to review sharing the current page on {site}."
            ));
            cx.notify();
            return false;
        }
        // Capture this exact view now. Switching tabs while the model works
        // must never substitute another tab's page.
        let Some(snapshot) = pane.subq_snapshot() else {
            self.notice("The current browser page is unavailable.".into());
            cx.notify();
            return false;
        };
        self.share = Some(Preview {
            question: router::privacy::redact(&question),
            site,
            url,
            snapshot,
            include: [false; 3],
        });
        self.chat_list_open = false;
        self.tab = super::SidebarTab::Chat;
        self.sidebar_open = true;
        if let Some(mode) = test_hooks::var("UNIBROW_TEST_SHARE") {
            if mode == "switch" {
                self.browser.update(cx, |b, cx| b.open_in_new_tab("about:blank", cx));
            }
            if mode == "cancel" {
                self.cancel_share(cx);
                self.trace
                    .push(Kind::Assistant, "Turn finished (share cancelled)", None);
            } else {
                self.share.as_mut().unwrap().include =
                    ["chat", "map", "visits"].map(|k| mode == "all" || mode.contains(k));
                self.send_subq(cx);
            }
        }
        cx.notify();
        true
    }

    pub(super) fn sharing(&self) -> bool {
        self.share.is_some() || self.recap_preview.is_some()
    }

    pub(super) fn cancel_share(&mut self, cx: &mut Context<Self>) {
        let draft = self
            .share
            .take()
            .map(|p| format!("/subq {}", p.question))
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
            card = card
                .child(format!("Share with SubQ · {}", subq::MODEL))
                .child(div().truncate().child(p.question.clone()))
                .child(format!("Page text, title and URL · {} · No attachments", p.site))
                .child(div().truncate().text_color(rgb(theme::MUTED)).child(p.url.clone()));
            if self.strict_reads() {
                card = card.child("Strict reads · Page only");
            } else {
                let mut options = div().flex().flex_wrap().gap_1().child(
                    Self::small_button("page-only".into(), "Page only", !p.include.contains(&true)).on_click(
                        cx.listener(|s, _, _, cx| {
                            if let Some(p) = s.share.as_mut() {
                                p.include = [false; 3]
                            }
                            cx.notify();
                        }),
                    ),
                );
                for (i, label) in ["Prior chat", "Site map", "Visits"].into_iter().enumerate() {
                    options = options.child(
                        Self::small_button(SharedString::from(format!("include-{i}")), label, p.include[i]).on_click(
                            cx.listener(move |s, _, _, cx| {
                                if let Some(p) = s.share.as_mut() {
                                    p.include[i] = !p.include[i]
                                }
                                cx.notify();
                            }),
                        ),
                    );
                }
                card = card.child(options).child(
                    "Optional sources include earlier messages, learned paths or up to 1,000 visits to this site.",
                );
            }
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

    fn send_subq(&mut self, cx: &mut Context<Self>) {
        let Some(Preview {
            question,
            site,
            url,
            snapshot,
            mut include,
        }) = self.share.take()
        else {
            return;
        };
        if !self.store.is_focused(&site) || self.busy {
            self.notice("Sharing stopped. Check the focus site and try again.".into());
            cx.notify();
            return;
        }
        if self.strict_reads() {
            include = [false; 3];
        }
        let (tx, rx) = async_channel::unbounded();
        let chats = self.chats.clone();
        let store = self.store.clone();
        let chat_id = self.chat_id;
        self.push(ItemKind::User, question.clone());
        let question_id = self.items.last().and_then(|item| item.db);
        self.push(ItemKind::SubqSource, url.clone());
        self.trace
            .push(Kind::User, format!("Ask SubQ · {site}"), Some(question.clone()));
        self.can_continue = false;
        self.chat_list_open = false;
        self.input.update(cx, |i, cx| i.set_disabled(true, cx));
        self.scroll_to_bottom();
        std::thread::spawn(move || {
            let run = async {
                let (endpoint, key) = connection()?;
                let value = tokio::time::timeout(Duration::from_secs(20), snapshot)
                    .await
                    .map_err(|_| "Timed out reading the current page.")?
                    .map_err(|_| "The page closed before SubQ could read it.")??;
                let page = &value["result"]["value"];
                if page["url"].as_str() != Some(url.as_str()) {
                    return Err("The page changed before it could be read. Ask again on the intended page.".into());
                }
                if page["tooLarge"] == true {
                    return Err("The current page is too large to send in full.".into());
                }
                let mut sources = json!({"site":site,"current_page":page});
                if include[0] {
                    let messages: Vec<_> = chats
                        .items(chat_id)
                        .into_iter()
                        .filter(|m| {
                            question_id.is_some_and(|id| m.id < id)
                                && matches!(
                                    m.kind.as_str(),
                                    "user" | "assistant" | "steer" | "steer_late" | "subq_source"
                                )
                        })
                        .map(|m| json!({"label": format!("Chat {}", m.id), "kind": m.kind, "text": m.text}))
                        .collect();
                    sources["chat"] = json!(messages);
                }
                if include[1] {
                    let map = store.site_map(&site);
                    let pages: Vec<_> = map
                        .pages
                        .iter()
                        .map(|p| json!({"pattern": p.pattern, "title": p.title, "kind": p.kind}))
                        .collect();
                    sources["site_map"] = json!({"pages":pages,"paths":map.paths});
                }
                if include[2] {
                    let visits: Vec<_> = store
                        .history(&HistoryQuery {
                            site: Some(site.clone()),
                            limit: 1000,
                            ..Default::default()
                        })
                        .into_iter()
                        .map(|v| json!({"label":format!("Visit {}", v.id), "title":v.title, "url":v.url, "at":v.at}))
                        .collect();
                    sources["recent_visits"] = json!(visits);
                }
                if tx.is_closed() {
                    return Ok(());
                }
                subq::stream(&endpoint, &key, sources, &question, |text| {
                    let _ = tx.try_send(Update::Text(text));
                })
                .await
            };
            let result = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| e.to_string())
                .and_then(|rt| {
                    rt.block_on(async {
                        tokio::select! { biased; _ = tx.closed() => Ok(()), result = run => result }
                    })
                });
            let _ = tx.try_send(Update::Finished(result));
        });
        self.subq_task = Some(cx.spawn(async move |this, cx| {
            loop {
                let update = rx
                    .recv()
                    .await
                    .unwrap_or_else(|_| Update::Finished(Err("The SubQ worker stopped.".into())));
                let finished = matches!(update, Update::Finished(_));
                if this
                    .update(cx, |s, cx| match update {
                        Update::Text(t) => {
                            s.append_delta(&t);
                            s.scroll_to_bottom();
                            cx.notify();
                        }
                        Update::Finished(result) => s.finish_subq(result, cx),
                    })
                    .is_err()
                    || finished
                {
                    break;
                }
            }
        }));
        self.set_busy(true, "Reading with SubQ…", cx);
        cx.notify();
    }

    pub(super) fn finish_subq(&mut self, result: Result<(), String>, cx: &mut Context<Self>) {
        self.subq_task.take();
        let reply = self
            .streaming
            .and_then(|i| self.items.get(i))
            .map(|i| i.text.clone())
            .unwrap_or_default();
        self.end_stream();
        let status = match result {
            Ok(()) => "success",
            Err(message) => {
                self.trace.push(Kind::Info, message.clone(), None);
                self.push(ItemKind::System, message);
                "incomplete"
            }
        };
        self.trace.push(
            Kind::Assistant,
            format!("Turn finished (SubQ {status})"),
            Some(format!("{reply}\n\nmodel: {}", subq::MODEL)),
        );
        // The regular agent did not see this exchange in its backend session.
        self.pending_recap = self.chats.recap(self.chat_id, RECAP_CHARS);
        self.input.update(cx, |i, cx| i.set_disabled(false, cx));
        self.set_busy(false, "", cx);
        self.scroll_to_bottom();
        cx.notify();
    }
}

fn connection() -> Result<(String, String), String> {
    if std::env::var_os("UNIBROW_DATA_DIR").is_some() && !super::experiment() {
        let port = test_hooks::var("UNIBROW_TEST_SUBQ_PORT")
            .and_then(|port| port.parse::<u16>().ok())
            .ok_or("This isolated instance has no SubQ fixture server.")?;
        return Ok((format!("http://127.0.0.1:{port}/v1/chat/completions"), "fixture".into()));
    }
    let key = rail_browser::jev::key_for(rail_browser::jev::Model::SubQ)
        .ok_or("Set SUBQ_API_KEY or save a SubQ key in the app's keyring to use Ask SubQ.")?;
    Ok((subq::ENDPOINT.into(), key))
}
