//! Counting the user's activity (`crate::activity`): time on the page in
//! front, pages opened and ads blocked. Only totals leave this file.

use super::*;
use crate::activity::{Store, Tally, Who};

/// Without input for this long, the user has stopped reading (or left),
/// unless the page is playing something.
const AWAY_AFTER: Duration = Duration::from_secs(60);
/// The most one step can count, so waking from sleep doesn't add hours.
const LONGEST_STEP: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(super) struct ActivityMeter {
    pub(super) store: Option<Arc<Store>>,
    pub(super) last_input: Option<Instant>,
    last_step: Option<Instant>,
}

fn using_page(in_front: bool, since_input: Option<Duration>, playing: bool) -> bool {
    in_front && (playing || since_input.is_some_and(|t| t < AWAY_AFTER))
}

/// The site a page counts for: a reader view is the article's.
fn counted_site(chrome: &Chrome) -> Option<String> {
    site_of(chrome.reader_of.as_deref().unwrap_or(&chrome.url))
}

impl BrowserPane {
    pub(crate) fn count_activity(&mut self, store: Arc<Store>) {
        self.meter.store = Some(store);
    }

    fn agent_works_in(&self, index: usize) -> bool {
        self.agent_busy && self.agent_driving && !self.agent_tab_gone && self.agent_index() == Some(index)
    }

    /// Counts the time since the last step, for the user's page and the
    /// agent's.
    pub(super) fn meter_time(&mut self) {
        let step = self.meter.last_step.replace(Instant::now()).map_or(Duration::ZERO, |at| at.elapsed()).min(LONGEST_STEP);
        let Some(store) = self.meter.store.clone() else { return };
        // Evals can't keep their window in front.
        let test = crate::test_hooks::var("UNIBROW_TEST_ACTIVITY").is_some();
        let tally = Tally { millis: step.as_millis() as u64, ..Default::default() };
        if let Some(t) = self.tabs.get(self.active) {
            let in_front = self.foreground && !self.parked && !self.sidebar_tab_shown();
            let since_input = self.meter.last_input.map(|at| at.elapsed());
            if (test || using_page(in_front, since_input, t.audio.playing))
                && let Some(site) = counted_site(&t.chrome)
            {
                store.count(&site, Who::You, tally);
            }
        }
        if let Some(i) = self.agent_index().filter(|i| self.agent_works_in(*i))
            && let Some(site) = counted_site(&self.tabs[i].chrome)
        {
            store.count(&site, Who::Agent, tally);
        }
    }

    /// Counts pages that have finished loading and ads blocked since the
    /// last step. Addresses only passed through on the way aren't counted.
    pub(super) fn meter_pages(&mut self) {
        let Some(store) = self.meter.store.clone() else { return };
        for i in 0..self.tabs.len() {
            let who = if self.agent_works_in(i) { Who::Agent } else { Who::You };
            let t = &mut self.tabs[i];
            let blocked = t.chrome.blocked;
            // The blocked count starts again with each page.
            t.counted_blocked = t.counted_blocked.min(blocked);
            if t.chrome.loading || t.view.state().discarded {
                continue;
            }
            let page = t.chrome.url != t.counted_url;
            if !page && blocked == t.counted_blocked {
                continue;
            }
            let more = blocked - t.counted_blocked;
            let same_page = browsing::same_page(&t.chrome.url, &t.counted_url);
            t.counted_url = t.chrome.url.clone();
            t.counted_blocked = blocked;
            if let Some(site) = counted_site(&t.chrome) {
                let pages = u64::from(page && !same_page && t.chrome.load_error.is_none());
                store.count(&site, who, Tally { pages, blocked: u64::from(more), millis: 0 });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_counts_only_while_the_page_is_in_use() {
        let secs = |n| Some(Duration::from_secs(n));
        assert!(using_page(true, secs(5), false));
        assert!(!using_page(true, secs(61), false), "away");
        assert!(using_page(true, secs(600), true), "watching a video");
        assert!(!using_page(false, secs(1), true), "another window is in front");
        assert!(!using_page(true, None, false), "nothing was touched yet");
    }
}
