//! History › Activity: the user's own browsing, in charts. Counted on this
//! computer by default and shown only here. Agents have no way to it. Jev
//! gets the charts' totals when the user asks it something about them.

mod report;
mod store;
mod view;

use super::*;
use chrono::{Local, NaiveDate as Day};
pub(crate) use report::Range;
use report::{Measure, Report};
pub(crate) use store::{Store, Tally, Who};

/// How often the page catches up while it's showing.
const REFRESH_EVERY: Duration = Duration::from_secs(15);
/// Facts given to Jev to choose among, and how many of its picks show.
const MAX_FACTS: usize = 60;

#[derive(Default)]
enum Reply {
    #[default]
    None,
    Waiting(u64),
    Facts(Vec<(String, u8)>),
    Said(String),
}

pub(super) struct Activity {
    pub(super) store: Arc<Store>,
    report: Report,
    range: Range,
    /// The user's choice; until then, whichever has something to show.
    measure: Option<Measure>,
    open_site: Option<String>,
    confirm_clear: bool,
    restore_sidebar: bool,
    question: Entity<TextInput>,
    asked: String,
    reply: Reply,
    next_id: u64,
    scroll: ScrollHandle,
}

impl Activity {
    pub(super) fn new(history: &Browsing, cx: &mut Context<Shell>) -> (Self, Subscription) {
        let store = Arc::new(Store::open(
            &Browsing::default_path().with_file_name(router::instance::ACTIVITY_DB),
            || history.visit_times(store::KEEP_DAYS),
        ));
        let question = cx.new(|cx| {
            let mut t = TextInput::new("Ask about your browsing", cx).with_colors(theme::chat::USER, theme::chat::SECONDARY);
            t.set_wrap(true, cx);
            t
        });
        let asked = cx.subscribe(&question, |this, _, ev: &Submit, cx| this.ask_jev_activity(ev.0.clone(), cx));
        let today = Local::now().date_naive();
        let new = Self {
            report: Report::new(&[], Range::default(), today, today),
            store,
            range: Range::default(),
            measure: None,
            open_site: None,
            confirm_clear: false,
            restore_sidebar: false,
            question,
            asked: String::new(),
            reply: Reply::None,
            next_id: 1,
            scroll: ScrollHandle::new(),
        };
        (new, asked)
    }

    fn refresh(&mut self) {
        self.report = Report::new(&self.store.rows(Day::MIN), self.range, Local::now().date_naive(), self.store.since());
    }

    fn measure(&self) -> Measure {
        self.measure.unwrap_or_else(|| self.report.natural_measure())
    }

    pub(super) fn show_end(&mut self) {
        self.open_site = self.report.top(|s| s.yours().millis).first().map(|(s, _)| s.site.clone());
        self.scroll.scroll_to_bottom();
    }

    /// Erases the counts, with the rest of the browsing data.
    pub(super) fn clear(&mut self) -> bool {
        let done = !self.store.working() || self.store.clear().is_ok();
        self.forget_reply();
        self.refresh();
        done
    }

    /// Drops what Jev said: it was about other numbers.
    fn forget_reply(&mut self) {
        self.reply = Reply::None;
        self.asked.clear();
    }
}

impl Shell {
    pub(super) fn init_activity(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(REFRESH_EVERY).await;
                let refreshed = this.update(cx, |this, cx| {
                    if this.tab == SidebarTab::History && this.history_sub == HistorySub::Activity && this.sidebar.open {
                        this.activity.refresh();
                        cx.notify();
                    } else {
                        this.activity.store.flush();
                    }
                });
                if refreshed.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Shows the page beside the browser, or filling the window.
    pub(super) fn open_activity(&mut self, full: bool, cx: &mut Context<Self>) {
        let a = &mut self.activity;
        a.confirm_clear = false;
        a.refresh();
        self.tab = SidebarTab::History;
        self.history_sub = HistorySub::Activity;
        self.model_menu.open = false;
        self.sidebar.open = true;
        if full {
            self.activity.restore_sidebar |= !self.sidebar.popped_out;
            self.set_popped_out(true, cx);
            self.chat.browser.update(cx, |b, cx| b.show_sidebar_tab(cx));
        }
        cx.notify();
    }

    fn close_activity(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.activity.restore_sidebar) {
            self.set_popped_out(false, cx);
        }
        cx.notify();
    }

    pub(super) fn set_activity_range(&mut self, range: Range, cx: &mut Context<Self>) {
        self.activity.range = range;
        self.activity.forget_reply();
        self.activity.refresh();
        cx.notify();
    }

    fn activity_changed(&mut self, result: Result<(), String>, cx: &mut Context<Self>) {
        if let Err(e) = result {
            self.notice(e);
        }
        self.activity.confirm_clear = false;
        self.activity.forget_reply();
        self.activity.refresh();
        cx.notify();
    }

    /// Sends the charts' totals and the question to Jev. Kept out of the
    /// trace and the chats, which agents and their providers can see.
    pub(super) fn ask_jev_activity(&mut self, text: String, cx: &mut Context<Self>) {
        let question = router::privacy::redact(text.trim());
        self.activity.refresh();
        let a = &mut self.activity;
        if question.is_empty() || matches!(a.reply, Reply::Waiting(_)) {
            return;
        }
        a.asked = question.clone();
        let strict = self.policy.lock().unwrap_or_else(|e| e.into_inner()).strict_reads();
        let mut facts = a.report.facts();
        facts.truncate(MAX_FACTS);
        if strict {
            a.reply = Reply::Said("Strict reads are on, so nothing was sent to Jev. Review Models → Permissions.".into());
        } else if facts.is_empty() {
            a.reply = Reply::Said("There's no activity in this period to ask about yet.".into());
        } else {
            let id = a.next_id;
            a.next_id += 1;
            let job = jev_worker::Job::Activity { id, question, charts: a.report.chart_text(), facts };
            a.reply = match self.jev.send(job) {
                true => Reply::Waiting(id),
                false => Reply::Said("Jev's background worker has stopped. Restart Unibrow and try again.".into()),
            };
        }
        cx.notify();
    }

    pub(super) fn activity_answered(&mut self, id: u64, picks: Result<Vec<(String, u8)>, String>, cx: &mut Context<Self>) {
        let a = &mut self.activity;
        // Stopped, or about a period no longer showing.
        if !matches!(a.reply, Reply::Waiting(waiting) if waiting == id) {
            return;
        }
        a.reply = match picks {
            Ok(picks) if picks.is_empty() => {
                Reply::Said("Nothing in your charts answers that. Ask about time, pages, sites, days or hours.".into())
            }
            Ok(picks) => Reply::Facts(picks),
            Err(e) => Reply::Said(format!("Jev couldn't answer: {e}")),
        };
        cx.notify();
    }

    /// What the page holds, for the evals.
    pub(super) fn activity_text(&self) -> String {
        let a = &self.activity;
        let reply = match &a.reply {
            Reply::None => "nothing".into(),
            Reply::Waiting(_) => "waiting".into(),
            Reply::Facts(f) => format!("{f:?}"),
            Reply::Said(s) => s.clone(),
        };
        format!("on={} {:?} jev={reply}", a.store.enabled(), a.report.facts())
    }
}
