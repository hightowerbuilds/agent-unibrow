//! Models › Jev's work: questions asked of Jev directly, and learning focus
//! sites, both done by the Jev worker. Chats never go through here: they
//! belong to the LLM chosen for them.

use super::*;
use rail_browser::tools::{JevTask, Pick};

/// Questions kept on the page. They last until the window closes.
const KEPT: usize = 50;

/// The jobs offered on the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum JevMode {
    Find,
    Check,
    Pick,
    Decide,
}

/// A question put to Jev, and what came of it.
#[derive(Default)]
pub(super) struct Exchange {
    pub(super) asked: String,
    pub(super) answer: String,
    pub(super) note: String,
    pub(super) answered: bool,
    /// It says what the page is about, which an LLM can do in its own words.
    pub(super) summary: bool,
    /// The page a quote came from, and the words that find it there.
    pub(super) find: Option<(String, String)>,
    /// Links Jev picked, best first.
    pub(super) picks: Vec<Pick>,
}

pub(super) struct Pending {
    id: u64,
    pub(super) asked: String,
    /// The learned site it is for, if any.
    site: Option<String>,
    /// The address of the page it is about.
    page: Option<String>,
    /// It reads or moves the open page, so the chat's agent has to wait.
    browser: bool,
}

/// The window shares one worker across its questions and focus sites.
pub(super) struct JevState {
    jobs: async_channel::Sender<jev_worker::Job>,
    pub(super) progress: std::collections::HashMap<String, String>,
    pub(super) notes: std::collections::HashMap<String, String>,
    pub(super) pending: Option<Pending>,
    pub(super) exchanges: Vec<Exchange>,
    /// Why the last question wasn't sent.
    pub(super) hint: Option<String>,
    /// The job chosen; until then, one that suits what's open.
    pub(super) mode: Option<JevMode>,
    /// Learned sites are showing instead of the questions.
    pub(super) sites_open: bool,
    next_id: u64,
    /// Whether agents may ask Jev about pages (Models › Jev).
    pub(super) agents: Arc<std::sync::atomic::AtomicBool>,
    /// The keyring was looked in, and there is no Jev key.
    pub(super) no_key: bool,
}

impl JevState {
    pub(super) fn new(jobs: async_channel::Sender<jev_worker::Job>) -> Self {
        Self {
            jobs,
            progress: Default::default(),
            notes: Default::default(),
            pending: None,
            exchanges: Vec::new(),
            hint: None,
            mode: None,
            sites_open: false,
            next_id: 1,
            agents: Arc::new(preferences::agents_ask_jev().into()),
            no_key: false,
        }
    }

    /// Gives the worker a job. False if it has stopped.
    pub(super) fn send(&self, job: jev_worker::Job) -> bool {
        self.jobs.try_send(job).is_ok()
    }

    /// Whether a question is using the open page.
    pub(super) fn browsing(&self) -> bool {
        self.pending.as_ref().is_some_and(|p| p.browser)
    }

    fn keep(&mut self, exchange: Exchange) {
        self.exchanges.push(exchange);
        let extra = self.exchanges.len().saturating_sub(KEPT);
        self.exchanges.drain(..extra);
    }
}

/// The answers to choose between, as typed: separated by commas.
pub(super) fn split_answers(text: &str) -> Vec<String> {
    let mut answers: Vec<String> = Vec::new();
    for a in text.split(',').map(str::trim).filter(|a| !a.is_empty()) {
        if !answers.iter().any(|known| known == a) && answers.len() < 50 {
            answers.push(a.to_string());
        }
    }
    answers
}

impl Shell {
    pub(super) fn agents_ask_jev(&self) -> bool {
        self.jev.agents.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Whether to offer agents Jev. Until the keyring has been looked in,
    /// assume a key: without one the tool says so.
    pub(super) fn agents_can_ask_jev(&self) -> bool {
        let usable = test_hooks::decision_port().is_some()
            || !router::instance::test()
            || std::env::var("UNIBROW_ALLOW_JEV").as_deref() == Ok("1");
        usable && self.agents_ask_jev() && !self.jev.no_key
    }

    /// Gives Jev a job. When it can't be sent, says why under the box and
    /// leaves the question there.
    pub(super) fn ask_jev(&mut self, text: &str, mut task: JevTask, cx: &mut Context<Self>) -> bool {
        let text = router::privacy::redact(text.trim());
        if let JevTask::Decide(answers) = &mut task {
            answers.iter_mut().for_each(|a| *a = router::privacy::redact(a));
        }
        let page = task.page().map(str::to_string);
        let site = match &task {
            JevTask::Find(_) => self.jev_route(&text, true, cx),
            JevTask::Decide(answers) if answers.is_empty() => self.jev_route(&text, false, cx),
            _ => None,
        };
        let browser = page.is_some() || site.is_some();
        let refused = if text.is_empty() {
            Some("Type something first, or tap an example.")
        } else if self.jev.pending.is_some() {
            Some("Jev is still on your last question. One moment.")
        } else if matches!(&task, JevTask::Decide(answers) if answers.len() == 1) {
            Some("Give at least two answers to choose between, or none.")
        } else if page.is_some() && self.strict_reads() {
            Some("Jev can't read pages while strict reads are on. Review Models → Permissions.")
        } else if browser && (self.chat.busy || self.sharing() || self.preview.is_some()) {
            Some("Your LLM chat is using the browser. Wait for it to finish, or use Decide.")
        } else {
            None
        };
        if let Some(why) = refused {
            self.jev.hint = Some(why.into());
            cx.notify();
            return false;
        }
        let id = self.jev.next_id;
        let name = site.as_ref().map(|s| s.site.clone());
        let job = jev_worker::Job::Ask { bridge: self.chat.bridge.clone(), id, text: text.clone(), task, site };
        if self.jev.jobs.try_send(job).is_err() {
            let error = "Jev's background worker has stopped. Restart Unibrow and try again.";
            self.chat.trace.push(Kind::Error, error, None);
            self.jev.hint = Some(error.into());
            cx.notify();
            return false;
        }
        self.jev.next_id += 1;
        self.jev.hint = None;
        self.chat.trace.push(
            Kind::Info,
            match &name {
                Some(name) => format!("Jev handling a request on {name}"),
                None => "Jev is answering a question".into(),
            },
            None,
        );
        if let Some(name) = &name {
            self.chat.routes.start(name.clone(), "Learned site");
        }
        self.jev.pending = Some(Pending { id, asked: text, site: name, page, browser });
        if browser {
            self.set_busy(true, "Jev is using the page…", cx);
        }
        self.jev_scroll.set_offset(Default::default());
        cx.notify();
        true
    }

    /// Does the chosen job with what is typed in Models › Jev.
    pub(super) fn ask_jev_typed(&mut self, text: String, cx: &mut Context<Self>) {
        let mode = self.jev_mode(cx);
        let url = self.chat.browser.read(cx).location().0;
        let text = match (mode, site_of(&url)) {
            (JevMode::Check, Some(site)) => format!("Check this page on {site}"),
            _ => text,
        };
        let task = match mode {
            JevMode::Decide => JevTask::Decide(split_answers(self.jev_answers.read(cx).text())),
            JevMode::Find => JevTask::Find(url),
            JevMode::Check => JevTask::Check(url),
            JevMode::Pick => JevTask::Pick(url),
        };
        let sent = self.ask_jev(&text, task, cx);
        if mode == JevMode::Check {
            return;
        }
        self.jev_input.update(cx, |i, cx| i.set_text(if sent { "" } else { &text }, cx));
        if sent {
            self.jev_answers.update(cx, |i, cx| i.set_text("", cx));
        }
    }

    /// The job showing. Without a website open only Decide has anything to
    /// work with.
    pub(super) fn jev_mode(&self, cx: &Context<Self>) -> JevMode {
        if site_of(&self.chat.browser.read(cx).location().0).is_none() {
            return JevMode::Decide;
        }
        self.jev.mode.unwrap_or(JevMode::Find)
    }

    /// Drops the question Jev is on; its answer is ignored when it comes.
    pub(super) fn stop_jev(&mut self, cx: &mut Context<Self>) {
        let Some(p) = self.jev.pending.take() else { return };
        self.jev.keep(Exchange { asked: p.asked, answer: "Stopped.".into(), ..Default::default() });
        self.chat.trace.push(Kind::Info, "Stopped Jev's request".to_string(), None);
        if p.site.is_some() {
            self.chat.routes.finish("stopped", &serde_json::Value::Null);
        }
        if p.browser {
            self.set_busy(false, "", cx);
        }
        cx.notify();
    }

    /// The question an event is for, now over.
    fn jev_done(&mut self, id: u64, outcome: &str, counts: rail_browser::jev::Counts, cx: &mut Context<Self>) -> Option<Pending> {
        let p = self.jev.pending.take_if(|p| p.id == id)?;
        if p.site.is_some() {
            self.chat.routes.learned(outcome, counts);
        }
        if p.browser {
            self.set_busy(false, "", cx);
        }
        self.jev_scroll.set_offset(Default::default());
        Some(p)
    }

    /// The Jev-ready site a question is about: one it names, or the one the
    /// included page is on.
    fn jev_route(&self, text: &str, page: bool, cx: &mut Context<Self>) -> Option<browsing::jev_sites::JevSite> {
        if self.strict_reads() {
            return None;
        }
        if test_hooks::decision_port().is_none()
            && (!self.home_keys.jev
                || (router::instance::test() && std::env::var("UNIBROW_ALLOW_JEV").as_deref() != Ok("1")))
        {
            return None;
        }
        let ready: Vec<_> = self.store.jev_sites().into_iter().filter(|s| s.ready()).collect();
        if ready.is_empty() {
            return None;
        }
        let words: Vec<String> =
            text.to_lowercase().split(|c: char| !c.is_alphanumeric() && c != '.' && c != '-').map(str::to_string).collect();
        let named = ready.iter().find(|s| {
            rail_browser::tools::jev_site_words(&s.site).iter().any(|w| words.iter().any(|t| t == w || t.starts_with(&format!("{w}."))))
        });
        if let Some(s) = named {
            return Some(s.clone());
        }
        if !page {
            return None;
        }
        let (url, _) = self.chat.browser.read(cx).location();
        let here = site_of(&url)?;
        ready.into_iter().find(|s| s.site == here)
    }

    pub(super) fn learn_with_jev(&mut self, site: String, cx: &mut Context<Self>) {
        self.learn_with_jev_from(site, None, cx);
    }

    pub(super) fn learn_with_jev_from(&mut self, site: String, start: Option<String>, cx: &mut Context<Self>) {
        if self.strict_reads() {
            // Said on the site's own row too: the button is pressed in
            // Jev learning, where the chat is hidden.
            self.notice("Learning sites is off while strict reads are enabled.".into());
            self.chat.trace.push(Kind::Info, format!("Jev didn't learn {site}: strict reads are on"), None);
            self.jev.notes.insert(site, "Learning is off while strict reads are on. Review Models → Permissions, then retry.".into());
            cx.notify();
            return;
        }
        if self.jev.progress.contains_key(&site) {
            return;
        }
        // Test hook: where learning starts when nothing else says, since
        // test sites aren't at https://site/.
        let start = start.or_else(|| test_hooks::var("UNIBROW_TEST_JEV_START"));
        self.jev.notes.remove(&site);
        if self.jev.jobs.try_send(jev_worker::Job::Learn { bridge: self.chat.bridge.clone(), site: site.clone(), start }).is_err() {
            self.chat.trace.push(Kind::Error, format!("Jev couldn't start learning {site}: its worker has stopped"), None);
            self.jev.notes.insert(site, "Jev's background worker has stopped. Restart Unibrow, then try again.".into());
            cx.notify();
            return;
        }
        self.jev.progress.insert(site.clone(), "Starting…".into());
        self.chat.trace.push(Kind::Info, format!("Jev is learning {site}"), None);
        cx.notify();
    }

    /// What a focus site's row says about Jev: progress while it learns,
    /// then what it can do there, or why it couldn't learn and what to do.
    pub(crate) fn jev_status_line(&self, key: &str, learned: Option<&browsing::jev_sites::JevSite>) -> Option<String> {
        if let Some(p) = self.jev.progress.get(key) {
            return Some(format!("Jev learning: {p}"));
        }
        if let Some(note) = self.jev.notes.get(key) {
            return Some(note.clone());
        }
        match learned {
            // Failed in an earlier session: the log's last line is the reason.
            Some(j) if j.status == "failed" => Some(match j.log.last() {
                Some(why) => format!("Jev couldn't learn this site: {why}. Retry, or open View for the full log."),
                None => "Jev couldn't learn this site. Retry, or open View for the log.".into(),
            }),
            _ => home::jev_line(None, learned),
        }
    }

    pub(super) fn jev_event(&mut self, ev: jev_worker::Event, cx: &mut Context<Self>) {
        use jev_worker::Event;
        match ev {
            Event::Activity { id, picks } => return self.activity_answered(id, picks, cx),
            Event::Progress { site, line } => {
                self.chat.trace.push(Kind::Info, format!("Jev · {site}: {line}"), None);
                self.jev.progress.insert(site, line);
            }
            Event::Learned { site, result } => {
                self.jev.progress.remove(&site);
                let line = match result {
                    Ok(abilities) => {
                        self.jev.notes.remove(&site);
                        format!("Jev learned {site}. Ask in Models → Jev to {} there.", abilities.join(", "))
                    }
                    Err(e) => {
                        // A missing key says how to save one; anything else can be retried.
                        let next = if e.contains("secret-tool") { "" } else { ". Retry, or open View for the full log." };
                        self.jev.notes.insert(site.clone(), format!("Jev couldn't learn this site: {e}{next}"));
                        format!("Jev couldn't learn {site}: {e}")
                    }
                };
                self.chat.trace.push(Kind::Info, line.clone(), None);
                self.notice(line);
            }
            Event::Answer { id, text, calls, secs, counts } => {
                use rail_browser::jev::{MODEL, NAME};
                let Some(p) = self.jev_done(id, NAME, counts, cx) else { return };
                let on = p.site.map(|s| format!(" on {s}")).unwrap_or_default();
                self.chat.trace.push(
                    Kind::Assistant,
                    format!("Turn finished (jev, {calls} decisions, {secs:.1} s{on})"),
                    Some(format!("{text}\n\nmodel: {MODEL}")),
                );
                self.jev.keep(Exchange {
                    asked: p.asked,
                    answer: text,
                    note: format!("{NAME}{on} · {secs:.1} s"),
                    answered: true,
                    ..Default::default()
                });
            }
            Event::Picks { id, picks, secs, counts } => {
                use rail_browser::jev::{MODEL, NAME};
                let Some(p) = self.jev_done(id, NAME, counts, cx) else { return };
                let list: Vec<String> = picks.iter().map(|k| format!("{} · {}%", k.name, k.sure)).collect();
                self.chat.trace.push(
                    Kind::Assistant,
                    format!("Turn finished (jev, {} links picked, {secs:.1} s)", picks.len()),
                    Some(format!("{}\n\nmodel: {MODEL}", list.join("\n"))),
                );
                self.jev.keep(Exchange {
                    asked: p.asked,
                    note: format!("{NAME} · {secs:.1} s"),
                    answered: true,
                    picks,
                    ..Default::default()
                });
            }
            Event::Page { id, answer, secs, counts } => {
                use rail_browser::tools::{PageAnswer, PageStatus};
                let PageAnswer { text, status, asked: reached_jev, find, mut detail } = answer;
                let outcome = status.label();
                let Some(p) = self.jev_done(id, outcome, counts, cx) else { return };
                let service = if reached_jev { rail_browser::jev::NAME } else { "No provider" };
                detail["provider"] = serde_json::json!(reached_jev.then_some(rail_browser::jev::NAME));
                detail["status"] = serde_json::json!(outcome);
                let reference = detail["passage"].as_u64().map(|n| format!(" · passage {n}")).unwrap_or_default();
                let note = format!("{service} · {outcome}{reference}");
                self.chat.trace.push(Kind::Info, format!("Page evidence · {note}"), Some(detail.to_string()));
                let complete = matches!(status, PageStatus::Supported | PageStatus::Overview | PageStatus::NotStated);
                let result = if complete { "jev" } else { "jev incomplete" };
                let model = if reached_jev { rail_browser::jev::MODEL } else { "No provider" };
                self.chat.trace.push(Kind::Assistant, format!("Turn finished ({result}, {note})"), Some(format!("{text}\n\nmodel: {model}")));
                self.jev.keep(Exchange {
                    asked: p.asked,
                    answer: text,
                    note: format!("{note} · {secs:.1} s"),
                    answered: complete,
                    summary: status == PageStatus::Overview,
                    find: p.page.zip(find),
                    ..Default::default()
                });
            }
            Event::CannotAnswer { id, reason, counts } => {
                let Some(p) = self.jev_done(id, "not answered", counts, cx) else { return };
                let text = format!("Jev can't answer: {reason}");
                self.chat.trace.push(
                    Kind::Assistant,
                    "Turn finished (jev, not answered)",
                    Some(format!("{text}\n\nmodel: {}", rail_browser::jev::MODEL)),
                );
                self.jev.keep(Exchange { asked: p.asked, answer: text, ..Default::default() });
            }
        }
        self.publish_home(cx);
        cx.notify();
    }
}
