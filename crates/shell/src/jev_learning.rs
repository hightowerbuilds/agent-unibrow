//! Learn with Jev: sending a focus site to the Jev worker, following its
//! progress, and saying on the site's row how it went.

use super::*;

impl Shell {
    /// The Jev-ready site a request is about: one it names, or the one the
    /// page is on.
    pub(super) fn jev_route(&self, text: &str, cx: &mut Context<Self>) -> Option<browsing::jev_sites::JevSite> {
        if self.strict_reads() {
            return None;
        }
        if test_hooks::decision_port().is_none()
            && (!(self.home_keys.jev || self.home_keys.subq)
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
        let (url, _) = self.browser.read(cx).location();
        let here = site_of(&url)?;
        ready.into_iter().find(|s| s.site == here)
    }

    pub(super) fn learn_with_jev(&mut self, site: String, cx: &mut Context<Self>) {
        self.learn_with_jev_from(site, None, cx);
    }

    pub(super) fn learn_with_jev_from(&mut self, site: String, start: Option<String>, cx: &mut Context<Self>) {
        if self.strict_reads() {
            // Said on the site's own row too: the button is pressed in
            // Focus, where a line in the chat goes unseen.
            self.notice("Learning sites is off while strict reads are enabled.".into());
            self.trace.push(Kind::Info, format!("Jev didn't learn {site}: strict reads are on"), None);
            self.jev_notes.insert(site, "Learning is off while strict reads are on. Turn Strict reads off above, then try again.".into());
            cx.notify();
            return;
        }
        if self.jev_progress.contains_key(&site) {
            return;
        }
        // Test hook: where learning starts when nothing else says, since
        // test sites aren't at https://site/.
        let start = start.or_else(|| test_hooks::var("UNIBROW_TEST_JEV_START"));
        self.jev_notes.remove(&site);
        if self.jev_jobs.try_send(jev_worker::Job::Learn { site: site.clone(), start }).is_err() {
            self.trace.push(Kind::Error, format!("Jev couldn't start learning {site}: its worker has stopped"), None);
            self.jev_notes.insert(site, "Jev's background worker has stopped. Restart Unibrow, then try again.".into());
            cx.notify();
            return;
        }
        self.jev_progress.insert(site.clone(), "Starting…".into());
        self.trace.push(Kind::Info, format!("Jev is learning {site}"), None);
        cx.notify();
    }

    /// What a focus site's row says about Jev: progress while it learns,
    /// then what it can do there, or why it couldn't learn and what to do.
    pub(crate) fn jev_status_line(&self, key: &str, learned: Option<&browsing::jev_sites::JevSite>) -> Option<String> {
        if let Some(p) = self.jev_progress.get(key) {
            return Some(format!("Jev learning: {p}"));
        }
        if let Some(note) = self.jev_notes.get(key) {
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
            Event::Progress { site, line } => {
                self.trace.push(Kind::Info, format!("Jev · {site}: {line}"), None);
                self.jev_progress.insert(site, line);
            }
            Event::Learned { site, result } => {
                self.jev_progress.remove(&site);
                let line = match result {
                    Ok(abilities) => {
                        self.jev_notes.remove(&site);
                        format!("Jev learned {site}. It can now {} there without Claude.", abilities.join(", "))
                    }
                    Err(e) => {
                        // A missing key says how to save one; anything else can be retried.
                        let next = if e.contains("secret-tool") { "" } else { ". Retry, or open View for the full log." };
                        self.jev_notes.insert(site.clone(), format!("Jev couldn't learn this site: {e}{next}"));
                        format!("Jev couldn't learn {site}: {e}")
                    }
                };
                self.trace.push(Kind::Info, line.clone(), None);
                self.notice(line);
            }
            Event::Answer { id, text, calls, subq_calls, secs, counts } => {
                use rail_browser::jev::Model;
                let Some((_, asked, site)) = self.jev_pending.take_if(|p| p.0 == id) else { return };
                self.push(ItemKind::Assistant, text.clone());
                let (by, decisions, model) = match (calls - subq_calls, subq_calls) {
                    (_, 0) => ("Jev", format!("{calls} decisions"), Model::Jev.id().to_owned()),
                    (0, s) => ("SubQ", format!("{s} decisions"), Model::SubQ.id().to_owned()),
                    (j, s) => {
                        ("Jev and SubQ", format!("{j} Jev + {s} SubQ decisions"), format!("{}+{}", Model::Jev.id(), Model::SubQ.id()))
                    }
                };
                self.routes.learned(by, counts);
                self.push(ItemKind::Note, format!("Answered by {by} on {site} · {decisions} · {secs:.1} s · no Claude tokens"));
                self.trace.push(
                    Kind::Assistant,
                    format!("Turn finished (jev, {decisions}, {secs:.1} s on {site})"),
                    Some(format!("{text}\n\nmodel: {model}")),
                );
                self.jev_context.push(format!("User: {asked}\nApp: {text}"));
                self.set_busy(false, "", cx);
                self.scroll_to_bottom();
            }
            Event::Page { id, answer, secs, counts } => {
                use rail_browser::tools::{PageAnswer, PageStatus};
                let Some((_, asked, site)) = self.jev_pending.take_if(|p| p.0 == id) else { return };
                let PageAnswer { text, status, provider, mut detail } = answer;
                let service = provider.map(|p| p.name()).unwrap_or("No provider");
                let outcome = status.label();
                self.routes.learned(outcome, counts);
                detail["provider"] = serde_json::json!(provider.map(|p| p.name()));
                detail["status"] = serde_json::json!(outcome);
                let reference = detail["passage"].as_u64().map(|n| format!(" · passage {n}")).unwrap_or_default();
                let note = format!("{service} · {outcome}{reference}");
                self.trace.push(Kind::Info, format!("Page evidence · {note}"), Some(detail.to_string()));
                self.push(ItemKind::Assistant, text.clone());
                self.push(ItemKind::Note, format!("{note} · {site} · {secs:.1} s"));
                let complete = matches!(status, PageStatus::Supported | PageStatus::NotStated);
                let result = if complete { "jev" } else { "jev incomplete" };
                let model = provider.map(|p| p.id()).unwrap_or("No provider");
                self.trace.push(Kind::Assistant, format!("Turn finished ({result}, {note})"), Some(format!("{text}\n\nmodel: {model}")));
                if complete {
                    self.jev_context.push(format!("User: {asked}\nApp: {text}"));
                }
                self.set_busy(false, "", cx);
                self.scroll_to_bottom();
            }
            Event::Fallback { id, reason, counts } => {
                let Some((_, asked, _)) = self.jev_pending.take_if(|p| p.0 == id) else { return };
                self.routes.learned("fallback to agent", counts);
                self.set_busy(false, "", cx);
                self.push(ItemKind::Note, format!("Jev: {reason}. Passing this to Claude."));
                self.trace.push(Kind::Info, format!("Jev passed to Claude: {reason}"), None);
                if self.agent.is_some() {
                    self.send_to_agent(asked, cx);
                } else {
                    self.push(ItemKind::Error, "No agent is running to take it.".into());
                }
                self.scroll_to_bottom();
            }
        }
        self.publish_home(cx);
        cx.notify();
    }
}
