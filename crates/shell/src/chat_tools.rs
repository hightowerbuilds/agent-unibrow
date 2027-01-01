//! Chat extras (chats roadmap "Later"): renaming a chat, searching across
//! chats, and exporting one to Markdown. Also draws the All chats list.
//!
//! - **Rename**: double-click a chat's title in the strip, or Rename in All
//!   chats. Enter or clicking away keeps the new name; Escape cancels.
//! - **Search**: the box at the top of All chats matches titles and message
//!   text (`chats::Chats::search`).
//! - **Export**: Export in All chats writes the chat as Markdown to the
//!   workspace's Chats folder (`~/Desktop/unibrow-workspace/Chats`, or
//!   inside `$UNIBROW_DATA_DIR` for test instances).
//!
//! Test hook (isolated instances only): `UNIBROW_TEST_SHELL` is a list of
//! `;`-separated steps run once the first turn is over, each logged to the
//! trace as "Shell test: …": `rename:<title>`, `export`, `search:<text>`,
//! `page_warnings` (counts visible warnings in the conversation),
//! `icons` (which visited sites have an icon for the History list),
//! `interrupt_race:<text>` (Interrupt & send pressed just as a turn ends on
//! its own), `idle` (waits up to a minute for the agent to finish),
//! `popout`, `popin` and `openurl:<address>` (Pop out to a tab, back, and
//! a sidebar link, which shows the page), `sidebarwidth:<px>` (the end of
//! a drag of the sidebar's edge), and the change log's `changes` and
//! `undo_turn` (change_log.rs).

use crate::text_input::{Changed, Submit, TextInput};
use crate::{Shell, StopAgent, theme};
use gpui::{
    AnyElement, Context, Entity, Focusable, MouseButton, SharedString, Subscription, Window, div, prelude::*, px, rgb,
};
use trace::Kind;

/// Most chats listed for a search.
const SEARCH_LIMIT: usize = 200;

pub struct ChatTools {
    rename_input: Entity<TextInput>,
    /// The chat whose title is being edited.
    renaming: Option<chats::ChatId>,
    /// ...in the All chats list (else in the strip).
    rename_in_list: bool,
    search: Entity<TextInput>,
    /// What the last export did, shown at the top of All chats.
    status: Option<String>,
}

impl ChatTools {
    pub fn new(window: &mut Window, cx: &mut Context<Shell>) -> (Self, Vec<Subscription>) {
        let rename_input = cx.new(|cx| TextInput::new("Chat name", cx));
        let search = cx.new(|cx| TextInput::new("Search chats: titles and messages", cx));
        let focus = rename_input.focus_handle(cx);
        let subs = vec![
            cx.subscribe_in(&rename_input, window, |this: &mut Shell, _, ev: &Submit, window, cx| {
                this.finish_rename(Some(ev.0.clone()), cx);
                window.focus(&this.input.focus_handle(cx));
            }),
            // Clicking away keeps what was typed.
            cx.on_blur(&focus, window, |this: &mut Shell, _, cx| {
                let text = this.chat_tools.rename_input.read(cx).text().to_string();
                this.finish_rename(Some(text), cx);
            }),
            cx.subscribe(&search, |_: &mut Shell, _, _: &Changed, cx| cx.notify()),
        ];
        (Self { rename_input, renaming: None, rename_in_list: false, search, status: None }, subs)
    }
}

impl Shell {
    /// Starts editing chat `id`'s title, in the list or in the strip.
    pub(crate) fn start_rename(&mut self, id: chats::ChatId, in_list: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(chat) = self.chats.get(id) else { return };
        let t = &mut self.chat_tools;
        t.renaming = Some(id);
        t.rename_in_list = in_list;
        t.rename_input.update(cx, |i, cx| i.set_text_selected(&chat.title, cx));
        window.focus(&t.rename_input.focus_handle(cx));
        cx.notify();
    }

    /// Ends a rename: keeps `title` (if it isn't blank), or cancels with `None`.
    pub(crate) fn finish_rename(&mut self, title: Option<String>, cx: &mut Context<Self>) {
        let Some(id) = self.chat_tools.renaming.take() else { return };
        if let Some(title) = title && self.chats.rename(id, &title) {
            self.chat.trace.push(Kind::Info, "Renamed a chat", None);
        }
        cx.notify();
    }

    /// Saves chat `id` as Markdown in the workspace's Chats folder and says where.
    pub(crate) fn export_chat(&mut self, id: chats::ChatId, cx: &mut Context<Self>) -> Result<std::path::PathBuf, String> {
        let r = self.chats.export_to(id, &rail_browser::workspace::Folder::Chats.dir());
        let text = match &r {
            Ok(path) => {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                self.chat.trace.push(Kind::Info, "Exported a chat", None);
                format!("Exported “{name}” to {}", path.parent().map(|p| p.display().to_string()).unwrap_or_default())
            }
            Err(e) => format!("Couldn't export the chat: {e}"),
        };
        self.chat_tools.status = Some(text.clone());
        self.notice(text);
        self.scroll_to_bottom();
        cx.notify();
        r
    }

    /// A chat's title in the strip: the title, or the rename box.
    pub(crate) fn strip_title(&self, id: chats::ChatId, title: String, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.chat_tools;
        if t.renaming == Some(id) && !t.rename_in_list {
            self.rename_box(140., cx)
        } else {
            theme::one_line(title).into_any_element()
        }
    }

    fn rename_box(&self, width: f32, cx: &mut Context<Self>) -> AnyElement {
        div()
            .w(px(width))
            .flex_none()
            // Clicks in the box edit text; they don't switch chats.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_action(cx.listener(|this, _: &StopAgent, window, cx| {
                this.finish_rename(None, cx);
                window.focus(&this.input.focus_handle(cx));
            }))
            .child(self.chat_tools.rename_input.clone())
            .into_any_element()
    }

    /// Every saved chat, newest first (C2.2), or the ones matching the search.
    pub(crate) fn render_chat_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let query = self.chat_tools.search.read(cx).text().trim().to_string();
        let hits = self.chats.search(&query, if query.is_empty() { usize::MAX >> 1 } else { SEARCH_LIMIT });
        let today = chrono::Local::now().date_naive();
        let empty = if !query.is_empty() {
            "No chats match."
        } else {
            "No chats yet."
        };
        let status = self.chat_tools.status.clone();
        let retention = self.chats.retention_days();
        let choices = [(0, "Forever"), (7, "7 days"), (30, "30 days"), (90, "90 days")].into_iter().map(|(days, label)| {
            Self::small_button(SharedString::from(format!("keep-{days}")), label, days == retention).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.chat_tools.status = this.chats.set_retention(days).err();
                    cx.notify();
                },
            ))
        });
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_3()
                    .border_b_1()
                    .border_color(rgb(theme::RULE))
                    .child(self.chat_tools.search.clone())
                    .child(div().text_xs().text_color(rgb(theme::MUTED)).child("Inactive chat retention · applied at launch"))
                    .child(div().flex().flex_wrap().gap_1().children(choices))
                    .child(div().text_xs().text_color(rgb(theme::MUTED)).child("Expiry and deletion erase messages, receipts, traces, screenshots, decisions, resume data and Undo. Files, exports, browser history and provider sessions remain."))
                    .when(self.confirm_delete.is_some(), |d| d.child(div().text_xs().text_color(rgb(theme::WARN))
                        .child("Delete this chat and permanently lose its evidence and Undo history?")))
                    .children(status.map(|s| div().text_xs().text_color(rgb(theme::OK)).child(s))),
            )
            .child(
                div()
                    .id("chat-list")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .when(hits.is_empty(), |d| d.child(div().p_3().text_sm().text_color(rgb(theme::MUTED)).child(empty)))
                    .children(hits.into_iter().map(|hit| self.chat_row(hit, today, cx))),
            )
    }

    fn chat_row(&self, hit: chats::SearchHit, today: chrono::NaiveDate, cx: &mut Context<Self>) -> AnyElement {
        let c = hit.chat;
        let id = c.id;
        let active = id == self.chat.chat_id;
        let confirming = self.confirm_delete == Some(id);
        let renaming = self.chat_tools.renaming == Some(id) && self.chat_tools.rename_in_list;
        let when = if c.updated.date_naive() == today {
            c.updated.format("%-I:%M %p").to_string()
        } else {
            c.updated.format("%b %-d").to_string()
        };
        let meta = format!(
            "{}{} message{} · {when}{}",
            self.chat_model(&c).map(|m| format!("{m} · ")).unwrap_or_default(),
            c.items,
            if c.items == 1 { "" } else { "s" },
            if active { " · open now" } else if c.open { " · in the strip" } else { "" }
        );
        let title: AnyElement = if renaming {
            self.rename_box(220., cx)
        } else {
            div()
                .id(SharedString::from(format!("chat-row-{id}")))
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, window, cx| this.switch_from_strip(id, window, cx)))
                .child(
                    div()
                        .text_sm()
                        .text_color(rgb(if active { theme::ACCENT } else { theme::FG }))
                        .child(theme::one_line(c.title.clone())),
                )
                .children(hit.snippet.map(|s| div().text_xs().text_color(rgb(theme::FG)).opacity(0.8).child(theme::one_line(s))))
                .child(div().text_xs().text_color(rgb(theme::MUTED)).child(meta))
                .into_any_element()
        };
        div()
            .flex()
            .items_center()
            .gap_1()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(rgb(theme::RULE))
            .child(title)
            .when(renaming, |d| d.child(div().flex_1()))
            .when(!renaming && !confirming, |d| {
                d.child(
                    Self::small_button(SharedString::from(format!("chat-rename-{id}")), "Rename", false)
                        .on_click(cx.listener(move |this, _, window, cx| this.start_rename(id, true, window, cx))),
                )
                .child(
                    Self::small_button(SharedString::from(format!("chat-export-{id}")), "Export", false)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let _ = this.export_chat(id, cx);
                        })),
                )
            })
            .child(
                Self::small_button(
                    SharedString::from(format!("chat-delete-{id}")),
                    if confirming { "Confirm delete" } else { "Delete" },
                    confirming,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.confirm_delete == Some(id) {
                        this.close_chat(id, true, cx);
                        this.chat_list_open = true;
                    } else {
                        this.confirm_delete = Some(id);
                    }
                    cx.notify();
                })),
            )
            .into_any_element()
    }

    /// `UNIBROW_TEST_SHELL` (see the module docs): runs the steps once the
    /// first message's turn is over.
    pub(crate) fn spawn_chat_test(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(spec) = crate::test_hooks::var("UNIBROW_TEST_SHELL") else { return };
        let desktop = spec.starts_with("desktop;");
        let handle = window.window_handle();
        let steps: Vec<String> = spec.split(';').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(500)).await;
                // The first message is saved and its turn is over.
                let ready = this.update(cx, |s, _| {
                    desktop || !s.chat.busy && s.chat.items.iter().any(|i| i.kind == crate::ItemKind::User && i.db.is_some())
                });
                match ready {
                    Ok(true) => break,
                    Ok(false) => {}
                    Err(_) => return,
                }
            }
            for step in steps {
                if step == "quit" {
                    let _ = this.update(cx, |s, cx| s.prepare_exit(cx));
                    let _ = cx.update_window(handle, |_, window, _| window.remove_window());
                    return;
                }
                if step == "parallel" {
                    let _ = cx.update_window(handle, |_, window, cx| {
                        let _ = this.update(cx, |s, cx| {
                            s.new_chat(window, cx);
                            window.refresh();
                        });
                        window.draw(cx).clear();
                    });
                    continue;
                }
                if step == "idle" {
                    for _ in 0..120 {
                        if !this.update(cx, |s, _| s.chat.busy).unwrap_or(false) {
                            break;
                        }
                        cx.background_executor().timer(std::time::Duration::from_millis(500)).await;
                    }
                }
                if step == "icons" {
                    // Wait up to 15 seconds for the page's history icon.
                    for _ in 0..30 {
                        let ready = this.update(cx, |s, _| {
                            let visits = s.store.history(&browsing::HistoryQuery { limit: 50, ..Default::default() });
                            visits.iter().any(|v| s.store.favicon(&v.site).is_some())
                        });
                        if ready.unwrap_or(true) {
                            break;
                        }
                        cx.background_executor().timer(std::time::Duration::from_millis(500)).await;
                    }
                }
                if step == "page_warnings" {
                    // The compositor can stop scheduling frames on the
                    // hidden eval workspace. Lay out the latest messages.
                    let _ = cx.update_window(handle, |_, window, cx| window.draw(cx).clear());
                }
                let _ = this.update(cx, |s, cx| s.run_chat_test_step(&step, cx));
                cx.background_executor().timer(std::time::Duration::from_millis(300)).await;
            }
            let _ = this.update(cx, |s, cx| {
                s.chat.trace.push(Kind::Info, "Shell test: done", None);
                cx.notify();
            });
        })
        .detach();
    }

    fn run_chat_test_step(&mut self, step: &str, cx: &mut Context<Self>) {
        let (name, arg) = step.split_once(':').unwrap_or((step, ""));
        let id = self.chat.chat_id;
        let line = match name {
            "newchatmenu" => {
                self.open_new_chat_menu(cx);
                "Opened the new chat menu".into()
            }
            "recovery" => {
                self.toggle_recovery(cx);
                "Changed recovery setting".into()
            }
            "restore" => {
                self.answer_recovery(true, cx);
                "Answered restore prompt".into()
            }
            "desktop" => "Desktop test".into(),
            "parallel-check" => {
                let Some((&other, state)) = self.background.iter().next() else { return };
                eprintln!("parallel locations: {:?} {:?}", state.browser.read(cx).location(), self.chat.browser.read(cx).location());
                let distinct = state.browser != self.chat.browser
                    && state.browser.read(cx).location().0.ends_with("/one")
                    && self.chat.browser.read(cx).location().0.ends_with("/two");
                let waiting = state.waiting(cx);
                let foreground = self.chat.chat_id;
                self.switch_chat(other, cx);
                format!("separate pages={distinct} waiting={waiting} switched={} approvals={}", self.chat.chat_id != foreground, self.chat.approvals.len())
            }
            "parallel-page" => {
                self.chat.browser.update(cx, |b,cx| b.navigate(arg,cx));
                "Second page".into()
            }

            "ad-dashboard" => {
                self.open_ad_profile(cx);
                "Opened simulation".into()
            }
            // Jev's card for a private page; its answer goes nowhere.
            "sample-jev-approval" => {
                let (respond, answer) = futures::channel::oneshot::channel();
                self.set_busy(true, "Waiting for approval", cx);
                self.on_event(agent_core::AgentEvent::ApprovalNeeded {
                    id: "jev-test-only".into(), name: "jev_ask".into(),
                    reason: "Jev runs on TypeSafe's servers, so the text of this page would be sent there.".into(),
                    description: "secure.bank.example · banking or money\nTo answer: “When is my payment due?”".into(),
                    image: None, kind: router::kind::JEV, respond,
                }, cx);
                cx.background_spawn(async move { let _ = answer.await; }).detach();
                "Synthetic Jev card".into()
            }
            "sample-approval" => {
                let (respond, answer) = futures::channel::oneshot::channel();
                let owner = id;
                let id = "desktop-test-only".to_string();
                self.set_busy(true, "Waiting for approval", cx);
                self.on_event(agent_core::AgentEvent::ApprovalNeeded {
                    id: id.clone(), name: "browser_click".into(),
                    reason: "Purchase: place sample order for $13.98".into(),
                    description: "Test shop · Order UB-2041 · Total $13.98".into(),
                    image: None, kind: "", respond,
                }, cx);
                cx.spawn(async move |this,cx| {
                    let approval = answer.await.unwrap_or(agent_core::Approval::Deny);
                    let _ = this.update(cx, |s,cx| {
                        s.route_event(owner, agent_core::AgentEvent::ApprovalDecided {id, name:"browser_click".into(),approval},cx);
                        if owner == s.chat.chat_id { s.set_busy(false,"",cx); }
                        cx.notify();
                    });
                }).detach();
                "Synthetic test approval".into()
            }
            "check-draft" => format!("draft matches={} pending={}", self.input.read(cx).text() == arg, self.chat.approvals.len()),
            "draft" => {
                self.input.update(cx, |i, cx| i.set_text(arg, cx));
                "Draft entered".into()
            }
            "rename" => {
                // As the user would: open the box, type, press Enter.
                self.chat_tools.renaming = Some(id);
                self.chat_tools.rename_in_list = false;
                self.finish_rename(Some(arg.to_string()), cx);
                let strip: Vec<String> = self.chats.open_chats().into_iter().map(|c| c.title).collect();
                format!("renamed; strip shows {strip:?}")
            }
            "export" => match self.export_chat(id, cx) {
                Ok(path) => {
                    let text = std::fs::read_to_string(&path).unwrap_or_default();
                    let first = text.lines().next().unwrap_or("").to_string();
                    format!("exported {} ({} bytes, first line {first:?})", path.display(), text.len())
                }
                Err(e) => format!("export failed: {e}"),
            },
            "search" => {
                self.chat_list_open = true;
                self.chat_tools.search.update(cx, |s, cx| s.set_text(arg, cx));
                let hits = self.chats.search(arg, SEARCH_LIMIT);
                let shown: Vec<String> = hits
                    .iter()
                    .map(|h| format!("{} | {}", h.chat.title, h.snippet.clone().unwrap_or_default()))
                    .collect();
                format!("search {arg:?}: {} hit(s) {shown:?}", hits.len())
            }
            "page_warnings" => {
                let viewport = self.conv_scroll.bounds();
                let count = self.chat.items.iter().enumerate().filter(|(ix, item)| {
                    item.kind == crate::ItemKind::PageWarning && self.chat_select.registry.visible(*ix, viewport)
                }).count();
                format!("visible page warnings: {count}")
            }
            "interrupt_race" => {
                // The turn's end arrives before the Stop that Interrupt sends
                // reaches the agent.
                self.set_busy(true, "Thinking…", cx);
                self.input.update(cx, |i, cx| i.set_text(arg, cx));
                self.interrupt(cx);
                let done = agent_core::AgentEvent::Done { stop_reason: "end_turn".into(), model: None, usage: serde_json::Value::Null };
                self.on_event(done, cx);
                format!("interrupt race: busy={} queued={}", self.chat.busy, self.queued_steering().len())
            }
            "idle" => format!("idle: busy={} queued={}", self.chat.busy, self.queued_steering().len()),
            // tab:<chat|jev|permissions|history|focus|bookmarks|studio|settings>: as a click on the sidebar tab.
            "tab" => {
                self.sidebar.open = true;
                self.tab = match arg {
                    "history" => crate::SidebarTab::History,
                    "focus" | "alerts" => crate::SidebarTab::Watches,
                    "bookmarks" => {
                        self.history_sub = crate::HistorySub::Bookmarks;
                        crate::SidebarTab::History
                    }
                    "jev" => crate::SidebarTab::Jev,
                    "permissions" => crate::SidebarTab::Permissions,
                    "studio" => {
                        self.refresh_videos(cx);
                        crate::SidebarTab::Studio
                    }
                    "settings" => crate::SidebarTab::Settings,
                    _ => crate::SidebarTab::Chat,
                };
                format!("tab: {arg}")
            }
            // jevask:<question>|<answers>[|find|check|pick]: as typed in Models › Jev.
            "jevask" => {
                let mut parts = arg.split('|');
                let (question, answers) = (parts.next().unwrap_or_default(), parts.next().unwrap_or_default());
                self.jev.mode = Some(match parts.next() {
                    Some("check") => crate::jev_learning::JevMode::Check,
                    Some("pick") => crate::jev_learning::JevMode::Pick,
                    Some(_) => crate::jev_learning::JevMode::Find,
                    None => crate::jev_learning::JevMode::Decide,
                });
                self.jev_answers.update(cx, |i, cx| i.set_text(answers, cx));
                self.ask_jev_typed(question.into(), cx);
                format!("asked Jev: {:?}", self.jev.hint)
            }
            // alert:<drops|stock|changes>: as picked in Long Cron for the open page.
            "alert" => {
                self.set_alert(crate::alerts_tab::Alert::ALL.into_iter().find(|a| a.id() == format!("alert-{arg}")).unwrap(), cx);
                "setting an alert".into()
            }
            // activity:<days>: opens Activity on that period. activityask:
            // a question for Jev there. activitylast: what the page holds.
            "activity" => {
                self.open_activity(false, cx);
                if let Some(range) = crate::activity::Range::ALL.into_iter().find(|r| r.days().to_string() == arg) {
                    self.set_activity_range(range, cx);
                }
                self.activity_text()
            }
            "activityfull" => {
                self.open_activity(true, cx);
                "activity filling the window".into()
            }
            "activityend" => {
                self.activity.show_end();
                cx.notify();
                "the end of activity".into()
            }
            "activityoff" => {
                self.set_activity_tracking(false, cx);
                self.activity_text()
            }
            "activityask" => {
                self.ask_jev_activity(arg.into(), cx);
                "asked Jev about activity".into()
            }
            "activitylast" => format!("activity said {}", self.activity_text()),
            // history:<visits|activity|bookmarks|trace|changes|ads>: that page of History.
            "history" => {
                self.tab = crate::SidebarTab::History;
                match arg {
                    "activity" => self.open_activity(false, cx),
                    "ads" => self.open_ad_profile(cx),
                    _ => self.history_sub = match arg {
                        "bookmarks" => crate::HistorySub::Bookmarks,
                        "trace" => crate::HistorySub::Trace,
                        "changes" => crate::HistorySub::Changes,
                        _ => crate::HistorySub::Visits,
                    },
                }
                cx.notify();
                format!("history: {arg}")
            }
            // sample-history: made-up visits and bookmarks.
            "sample-history" => {
                for (i, (site, title)) in [
                    ("music.test", "Player Jazz Bass"), ("news.test", "Ferry times change in spring"), ("bikes.test", "Gravel bikes"),
                    ("music.test", "Bass strings compared"), ("recipes.test", "Lentil soup"), ("news.test", "Library opens late on Fridays"),
                    ("maps.test", "Coast trail"), ("music.test", "Setup guide: truss rod and action"),
                ].into_iter().enumerate() {
                    let url = format!("https://{site}/{i}");
                    self.store.record_visit(i as u32 + 50, &url, title, false);
                    self.store.add_bookmark(&url, title);
                }
                cx.notify();
                "sample history added".into()
            }
            // sample-jev[:sites]: made-up Jev answers and learned sites.
            "sample-jev" => {
                for (site, title) in [("music.test", "Music shop"), ("news.test", "Town news"), ("bikes.test", "Gravel bikes")] {
                    self.store.add_focus(site, title);
                }
                for (asked, answer) in [("How do I contact them?", "“Call the shop on weekdays from nine to five.”"), ("What does it cost?", "“Player Jazz Bass, $849.99 with free delivery.”")] {
                    self.jev.exchanges.push(crate::jev_learning::Exchange {
                        asked: asked.into(), answer: answer.into(), note: "91% sure".into(), answered: true,
                        summary: false, find: None, picks: Vec::new(),
                    });
                }
                self.jev.sites_open = arg == "sites";
                cx.notify();
                "sample Jev answers added".into()
            }
            // sample-watches: a few pages in Long Cron, already read.
            "sample-watches" => {
                let add = |url: &str, label: &str, kind: &str, when: &str, every_min, value: &str| {
                    let new = browsing::NewWatch { url: url.into(), label: label.into(), kind: kind.into(), when: when.into(), every_min, ..Default::default() };
                    self.store.add_read_watch(&new, value).map(|w| w.id).unwrap_or_default()
                };
                add("https://music.test/p-bass", "Player Jazz Bass, 3-Color Sunburst", "price", "drops", 60, "$849.99");
                let bike = add("https://bikes.test/gravel", "Gravel bike, size 56", "stock", "restocks", 360, "Out of stock");
                let desk = add("https://desks.test/oak", "Oak standing desk with drawers", "price", "changes", 1440, "$612.00");
                add("https://tickets.test/show", "Winter show tickets", "price", "drops", 45, "$74.50");
                self.store.pause_watch(bike, true);
                self.store.record_watch_check(desk, Err("Price missing or ambiguous".into()));
                cx.notify();
                "sample watches added".into()
            }
            "alertlast" => format!("alert said {:?}; {:?}", self.alert.said, self.store.watches().iter().map(|w| (&w.kind, &w.last_value)).collect::<Vec<_>>()),
            // jevlast: the last answer Jev gave, and its note.
            "jevlast" => match self.jev.exchanges.last() {
                Some(e) => format!("jev said [{}] {}", e.note, e.answer.replace('\n', " ⏎ ")),
                None => "jev said nothing yet".into(),
            },
            // jevshow: the last answer's "Show on page".
            "jevshow" => {
                let words = self.jev.exchanges.last().and_then(|e| e.find.clone()).map(|(_, words)| words);
                if let Some(words) = &words {
                    self.chat.browser.update(cx, |b, cx| b.show_text(words, cx));
                }
                format!("showing {words:?}")
            }
            // settings:<models|credentials|preferences|explained>: opens that page of Settings.
            "settings" => match crate::settings_tab::SettingsSub::from_key(arg) {
                Some(sub) => {
                    self.sidebar.open = true;
                    self.show_settings(sub, cx);
                    format!("settings: {}", sub.label())
                }
                None => format!("settings: no page {arg}"),
            },
            // What the empty chat box says.
            "placeholder" => format!("placeholder: {}", crate::idle_placeholder(self.chat.settings.backend)),
            "wait" => "waited".into(),
            // jev:<site>: what the store and the shell hold about learning it.
            "jev" => {
                let saved = self.store.jev_site(arg).map(|j| j.status).unwrap_or_else(|| "none".into());
                format!("jev {arg}: saved={saved} progress={:?}", self.jev.progress.get(arg))
            }
            "pinvisit" | "unpinvisit" => {
                let visits = self.store.history(&browsing::HistoryQuery {limit: 10, ..Default::default()});
                if let Some(v) = visits.iter().find(|v| v.url == arg) {
                    self.set_history_pin(&v.url, &v.title, name == "pinvisit", cx);
                }
                format!("history pins: {:?}", self.store.pins().iter().map(|p| &p.title).collect::<Vec<_>>())
            }
            // Pop out: the button (popout/popin), and a link in the sidebar
            // (openurl:<address>), which shows the page again.
            // chatat:<n>: clicks the nth open chat, in the strip or on the board.
            "chatat" => {
                let id = arg.parse::<usize>().ok().and_then(|n| self.chats.open_chats().get(n).map(|c| c.id));
                if let Some(id) = id {
                    self.switch_chat(id, cx);
                }
                format!("chat {:?}, popped out: {}", id, self.sidebar.popped_out)
            }
            "popout" | "popin" => {
                self.set_popped_out(name == "popout", cx);
                let shown = self.chat.browser.read(cx).sidebar_tab_shown();
                format!("popped out: {}, sidebar tab shown: {shown}", self.sidebar.popped_out)
            }
            // sidebarwidth:<px>: as the end of a drag of the sidebar's edge.
            "sidebarwidth" => {
                if let Ok(w) = arg.parse::<f32>() {
                    self.sidebar.width = crate::sidebar_width::clamp(w);
                    crate::sidebar_width::save(self.sidebar.width);
                }
                format!("sidebar width: {}, saved: {}", self.sidebar.width, crate::sidebar_width::load())
            }
            "openurl" => {
                self.open_url(arg.to_string(), cx);
                let shown = self.chat.browser.read(cx).sidebar_tab_shown();
                format!("opened {arg}; popped out: {}, sidebar tab shown: {shown}", self.sidebar.popped_out)
            }
            "icons" => {
                let mut sites: Vec<String> = Vec::new();
                for v in self.store.history(&browsing::HistoryQuery { limit: 50, ..Default::default() }) {
                    if !sites.contains(&v.site) {
                        sites.push(v.site);
                    }
                }
                let with: Vec<&String> = sites.iter().filter(|s| self.site_icons.has_icon(&self.store, s)).collect();
                format!("icons: {} of {} visited sites have one {with:?}", with.len(), sites.len())
            }
            _ => self.change_log_test_step(name, cx).unwrap_or_else(|| format!("unknown step {step:?}")),
        };
        self.chat_test_line(line, cx);
    }

    fn chat_test_line(&mut self, line: String, cx: &mut Context<Self>) {
        eprintln!("shell test: {line}");
        self.chat.trace.push(Kind::Info, format!("Shell test: {line}"), None);
        cx.notify();
    }
}
