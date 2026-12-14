//! One read-only question about the current chat, focus site and visible page.

use super::{ItemKind, RECAP_CHARS, Shell, site_of, test_hooks};
use agent_core::subq;
use browsing::HistoryQuery;
use gpui::Context;
use serde_json::json;
use std::time::Duration;
use trace::Kind;

enum Update {
    Text(String),
    Finished(Result<(), String>),
}

impl Shell {
    pub(super) fn ask_subq(&mut self, question: String, cx: &mut Context<Self>) -> bool {
        if self.busy || self.needs_key {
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
            self.notice(format!("Type a question, then click Ask SubQ to share this chat and the current page on {site}."));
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
        let (tx, rx) = async_channel::unbounded();
        let chats = self.chats.clone();
        let store = self.store.clone();
        let chat_id = self.chat_id;
        self.push(ItemKind::User, question.clone());
        let question_id = self.items.last().and_then(|item| item.db);
        self.push(ItemKind::SubqSource, url.clone());
        self.trace.push(
            Kind::User,
            format!("Ask SubQ · {site}"),
            Some(question.clone()),
        );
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
                    return Err(
                        "The page changed before it could be read. Ask again on the intended page."
                            .into(),
                    );
                }
                if page["tooLarge"] == true {
                    return Err("The current page is too large to send in full.".into());
                }
                let messages: Vec<_> = chats.items(chat_id).into_iter()
                    .filter(|m| question_id.is_some_and(|id| m.id < id) && matches!(m.kind.as_str(), "user" | "assistant" | "steer" | "steer_late" | "subq_source"))
                    .map(|m| json!({"label": format!("Chat {}", m.id), "kind": m.kind, "text": m.text})).collect();
                let visits: Vec<_> = store.history(&HistoryQuery { site: Some(site.clone()), limit: 1000, ..Default::default() })
                    .into_iter().map(|v| json!({"label": format!("Visit {}", v.id), "title": v.title, "url": v.url, "at": v.at})).collect();
                let map = store.site_map(&site);
                let pages: Vec<_> = map
                    .pages
                    .iter()
                    .map(|p| json!({"pattern": p.pattern, "title": p.title, "kind": p.kind}))
                    .collect();
                let sources = json!({"chat": messages, "site": site, "recent_visits": visits,
                    "site_map": {"pages": pages, "paths": map.paths}, "current_page": page});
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
        true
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
        return Ok((
            format!("http://127.0.0.1:{port}/v1/chat/completions"),
            "fixture".into(),
        ));
    }
    let key = rail_browser::jev::key_for(rail_browser::jev::Model::SubQ)
        .ok_or("Set SUBQ_API_KEY or save a SubQ key in the app's keyring to use Ask SubQ.")?;
    Ok((subq::ENDPOINT.into(), key))
}
