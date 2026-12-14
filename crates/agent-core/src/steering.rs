//! A batch belongs to the turn and the instructions the model has seen.
//! Receiving a message freezes that revision immediately. Only delivery
//! advances it, so calls arriving while delivery is pending are stale too.

use tokio::sync::watch;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Revision {
    turn: u64,
    delivered: u64,
}

#[derive(Default)]
struct State {
    revision: Revision,
    active: bool,
    stops: u64,
    pending: Vec<String>,
}

impl State {
    fn current(&self, revision: Revision) -> bool {
        self.active && self.revision == revision && self.pending.is_empty()
    }

    fn drain(&mut self) -> Vec<String> {
        self.revision.delivered += self.pending.len() as u64;
        std::mem::take(&mut self.pending)
    }
}

#[derive(Clone)]
pub struct Steering(watch::Sender<State>);

impl Default for Steering {
    fn default() -> Self {
        Self(watch::Sender::new(State::default()))
    }
}

impl Steering {
    pub fn push(&self, text: String) {
        self.0.send_modify(|s| s.pending.push(text));
    }

    pub fn take(&self) -> Vec<String> {
        let mut queued = Vec::new();
        self.0.send_modify(|s| queued = s.drain());
        queued
    }

    pub async fn pushed(&self) {
        let _ = self.0.subscribe().wait_for(|s| !s.pending.is_empty()).await;
    }

    pub(crate) fn revision(&self) -> Revision {
        self.0.borrow().revision
    }

    pub(crate) fn current(&self, revision: Revision) -> bool {
        self.0.borrow().current(revision)
    }

    pub(crate) async fn changed(&self, revision: Revision) {
        let _ = self.0.subscribe().wait_for(|s| !s.current(revision)).await;
    }

    /// An old MCP request must never take a later turn's messages.
    pub(crate) fn deliver(&self, revision: Revision) -> Vec<String> {
        let mut queued = Vec::new();
        self.0.send_if_modified(|s| {
            if !s.active || s.revision != revision || s.pending.is_empty() {
                return false;
            }
            queued = s.drain();
            true
        });
        queued
    }

    pub(crate) fn start(&self, stops: u64) {
        self.0.send_modify(|s| {
            s.revision.turn += 1;
            s.active = s.stops == stops;
        });
    }

    pub(crate) fn finish(&self) {
        self.0.send_modify(|s| s.active = false);
    }

    // Stamp submissions as well as calls. Stop can arrive before the
    // backend has even started, or while idle between submissions.
    pub(crate) fn stops(&self) -> u64 {
        self.0.borrow().stops
    }

    pub(crate) fn cancel(&self) {
        self.0.send_modify(|s| {
            s.active = false;
            s.stops += 1;
        });
    }

    pub(crate) async fn cancelled(&self, stops: u64) {
        let _ = self.0.subscribe().wait_for(|s| s.stops != stops).await;
    }
}
