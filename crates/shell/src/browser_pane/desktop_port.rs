//! Private controller for the experimental desktop. Unlike the fixture Port,
//! protocol 2 can open web addresses. No scripts or page contents cross it.
use super::*;
use crate::Shell;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io::{self, Read, Write};
use std::sync::mpsc;

const MAX_PACKET: usize = 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    v: u8,
    id: u64,
    revision: u64,
    op: Op,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Op {
    Read,
    Restore {
        session: session::Session,
    },
    Open {
        url: String,
    },
    Navigate {
        id: u32,
        url: String,
    },
    Focus {
        id: u32,
    },
    Close {
        id: u32,
    },
    Split {
        ids: Vec<u32>,
        layout: Option<split::Layout>,
    },
    Stop,
}

fn read(mut input: impl Read, previous: u64) -> io::Result<Request> {
    let mut header = [0; 4];
    input.read_exact(&mut header)?;
    let len = u32::from_be_bytes(header) as usize;
    if !(1..=MAX_PACKET).contains(&len) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; len];
    input.read_exact(&mut bytes)?;
    let request: Request = serde_json::from_slice(&bytes)?;
    if request.v != 2 || request.id <= previous {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(request)
}

fn write(id: u64, result: Value) -> io::Result<()> {
    let bytes = serde_json::to_vec(&json!({"v":2,"id":id,"result":result}))?;
    if bytes.len() > MAX_PACKET {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut out = io::stdout().lock();
    out.write_all(&(bytes.len() as u32).to_be_bytes())?;
    out.write_all(&bytes)?;
    out.flush()
}

// Report lifecycle only. Conversation text, approval arguments and provider
// credentials stay on the original ToolHost side of the boundary.
#[derive(Serialize, PartialEq)]
struct AgentState {
    chat: chats::ChatId,
    backend: agent_core::BackendKind,
    occupied: bool,
    approvals: usize,
    background: usize,
    connected: bool,
}

impl AgentState {
    fn capture(shell: &Shell) -> Self {
        let chat = &shell.chat;
        Self {
            chat: chat.chat_id,
            backend: chat.settings.backend,
            occupied: chat.busy
                || chat.stopping
                || !chat.approvals.is_empty()
                || shell.sharing()
                || shell.preview.is_some()
                || shell.jev.pending.is_some(),
            approvals: chat.approvals.len(),
            background: shell.background.values().filter(|c| c.busy).count(),
            connected: router::instance::beam_connected(),
        }
    }
}

#[derive(Serialize, PartialEq)]
struct Snapshot {
    session: session::Session,
    ids: Vec<u32>,
    docs: Vec<u64>,
    status: Vec<Option<i32>>,
    input: u64,
    agent: AgentState,
}

impl BrowserPane {
    fn desktop_snapshot(&self, mut agent: AgentState) -> Option<Snapshot> {
        // The page can remain in the user's hands after the turn has stopped.
        agent.occupied |= self.user_control || self.handoff.is_some() || self.agent_busy;
        if self.tabs.is_empty() || self.tabs.len() > 100 {
            return None;
        }
        // During startup the native view may still show an interim blank.
        // Never checkpoint a half-restored set of tabs.
        let mut docs = Vec::with_capacity(self.tabs.len());
        let mut status = Vec::with_capacity(self.tabs.len());
        let session = self.session_with_url(|t| {
            let state = t.view.state();
            if state.document == 0 && state.url.is_empty() {
                return None;
            }
            docs.push(state.document);
            let good = !state.loading && state.load_error.is_none() && state.crashed.is_none();
            status.push(if good { state.document_status } else { None });
            let raw = if (state.document != 0 || t.view.is_discarded()) && !state.url.is_empty() {
                &state.url
            } else {
                &t.chrome.url
            };
            Some(session::restorable(raw))
        })?;
        Some(Snapshot {
            session,
            ids: self.tabs.iter().map(|t| t.id).collect(),
            docs,
            status,
            input: self.trial_input,
            agent,
        })
    }

    pub(crate) fn desktop_exit(&self, shell: &Shell) {
        // Unsolicited final snapshot covers close between two polls.
        if let Some(state) = self.desktop_snapshot(AgentState::capture(shell)) {
            let _ = write(0, json!({"final":state}));
        }
    }

    fn desktop_command(&mut self, op: Op, cx: &mut Context<Self>) -> Result<(), String> {
        match op {
            Op::Restore { session } => {
                if self.tabs.len() != 1 || self.chrome.url != HOME || !session.valid_desktop() {
                    return Err("invalid restore".into());
                }
                self.restore(&session, cx)?;
            }
            Op::Open { url } if self.tabs.len() < 100 && valid_address(&url) => {
                self.show_page(cx);
                self.open_tab(&url, true, cx)?;
            }
            Op::Navigate { id, url } if valid_address(&url) => {
                let index = self.index_of(id).ok_or("missing tab")?;
                self.tabs[index].view.navigate(&url);
            }
            Op::Close { id } => {
                let index = self.index_of(id).ok_or("missing tab")?;
                self.close_tab(index, cx);
            }
            Op::Focus { id } => {
                let index = self.index_of(id).ok_or("missing tab")?;
                self.show_page(cx);
                self.activate(index, cx);
            }
            Op::Split { ids, layout } => {
                if ids.is_empty() && layout.is_none() {
                    self.unsplit(cx);
                } else {
                    let panes = ids
                        .into_iter()
                        .map(|id| rail_browser::bridge::SplitPane {
                            source: rail_browser::bridge::PaneSource::Tab(id),
                            muted: false,
                        })
                        .collect();
                    self.arrange_tabs(panes, layout, cx)?;
                }
            }
            _ => return Err("invalid operation".into()),
        }
        Ok(())
    }
}

fn valid_address(url: &str) -> bool {
    url == HOME
        || (url.starts_with("https://") || url.starts_with("http://"))
            && session::restorable(url) == url
}

#[derive(Default)]
struct Controller {
    revision: u64,
    last: Option<Snapshot>,
    restored: bool,
}

impl Controller {
    fn handle(
        &mut self,
        request: Request,
        agent: AgentState,
        pane: &mut BrowserPane,
        cx: &mut Context<BrowserPane>,
    ) -> Value {
        if pane.tabs.len() > 100 {
            return json!("limit");
        }
        let Some(snapshot) = pane.desktop_snapshot(agent) else {
            return json!("waiting");
        };
        // Do not race the bootstrap page with the first restore request.
        if self.revision == 0 && (snapshot.docs[0] == 0 || snapshot.status[0].is_none()) {
            return json!("waiting");
        }
        if self.last.as_ref() != Some(&snapshot) {
            self.revision += 1;
            self.last = Some(snapshot);
        }
        if matches!(request.op, Op::Read) {
            if request.revision == self.revision {
                return json!("unchanged");
            }
            return json!({"revision":self.revision,"snapshot":self.last});
        }
        if request.revision != self.revision {
            return json!("stale");
        }
        // A caller cannot use even a fresh revision to change the target
        // under a running agent or a pending approval. Native input is immediate.
        if self.last.as_ref().is_some_and(|s| s.agent.occupied) {
            return json!("busy");
        }
        if matches!(request.op, Op::Restore { .. }) && self.restored {
            return json!("declined");
        }
        self.restored = true;
        if pane.desktop_command(request.op, cx).is_err() {
            return json!("declined");
        }
        // Force a fresh read even if navigation hasn't committed yet.
        self.last = None;
        json!("accepted")
    }
}

type Job = (Request, mpsc::Sender<Value>);

// A busy UI can miss a checkpoint poll. Closing the sender on a timeout
// used to route that normal backpressure through the window exit path.
// Permit just one queued request. A late reply goes to its own dropped
// receiver, so it cannot satisfy a different poll or mutation.
fn forward(tx: &async_channel::Sender<Job>, req: Request, timeout: Duration) -> Option<Value> {
    let polling = matches!(req.op, Op::Read);
    let (send, recv) = mpsc::channel();
    match tx.try_send((req, send)) {
        Ok(()) => (),
        Err(async_channel::TrySendError::Full(_)) => {
            return Some(if polling { json!("waiting") } else { json!("stale") });
        }
        Err(async_channel::TrySendError::Closed(_)) => return None,
    }
    match recv.recv_timeout(timeout) {
        Ok(reply) => Some(reply),
        Err(mpsc::RecvTimeoutError::Timeout) if polling => Some(json!("waiting")),
        // A mutation with an unknown outcome must never be retried.
        Err(_) => None,
    }
}

pub(crate) fn listen(window: &mut Window, cx: &mut Context<Shell>) {
    window.set_window_title(if router::instance::beam_connected() {
        "Agent Unibrow · Elixir workspace · Connected"
    } else {
        "Agent Unibrow · Elixir workspace"
    });
    let handle = window.window_handle();
    let (tx, rx) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let mut input = io::stdin().lock();
        let mut previous = 0;
        while let Ok(req) = read(&mut input, previous) {
            previous = req.id;
            if matches!(req.op, Op::Stop) {
                let _ = write(previous, json!("stopping"));
                break;
            }
            let timeout = if matches!(req.op, Op::Read) { 2 } else { 10 };
            let Some(result) = forward(&tx, req, Duration::from_secs(timeout)) else {
                break;
            };
            if write(previous, result).is_err() {
                break;
            }
        }
    });
    cx.spawn(async move |this, cx| {
        let mut controller = Controller::default();
        while let Ok((request, send)) = rx.recv().await {
            if this
                .update(cx, |shell, cx| {
                    let agent = AgentState::capture(shell);
                    shell.chat.browser.update(cx, |pane, cx| {
                        pane.resize_guard.enabled = true;
                        let _ = send.send(controller.handle(request, agent, pane, cx));
                    });
                })
                .is_err()
            {
                break;
            }
        }
        let _ = this.update(cx, |s, cx| s.prepare_exit(cx));
        let _ = cx.update_window(handle, |_, window, _| window.remove_window());
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_stalled_poll_does_not_close_the_desktop_or_replay_commands() {
        let (tx, rx) = async_channel::bounded(1);
        let req = |id, op| Request { v: 2, id, revision: 1, op };
        assert_eq!(forward(&tx, req(1, Op::Read), Duration::ZERO), Some(json!("waiting")));
        assert_eq!(forward(&tx, req(2, Op::Read), Duration::ZERO), Some(json!("waiting")));
        assert_eq!(forward(&tx, req(3, Op::Close { id: 1 }), Duration::ZERO), Some(json!("stale")));
        let (poll, late) = rx.try_recv().unwrap();
        assert_eq!(poll.id, 1);
        assert!(late.send(json!("old")).is_err());
        assert!(rx.is_empty());
        std::thread::scope(|s| {
            s.spawn(|| {
                let (poll, reply) = rx.recv_blocking().unwrap();
                assert_eq!(poll.id, 4);
                reply.send(json!("unchanged")).unwrap();
            });
            assert_eq!(forward(&tx, req(4, Op::Read), Duration::from_secs(2)), Some(json!("unchanged")));
        });
        drop(rx);
        assert_eq!(forward(&tx, req(5, Op::Read), Duration::ZERO), None);
    }
    #[test]
    fn desktop_protocol_is_bounded_and_versioned() {
        let bytes = br#"{"v":2,"id":3,"revision":0,"op":"read"}"#;
        let packet = [&(bytes.len() as u32).to_be_bytes()[..], &bytes[..]].concat();
        assert!(read(&packet[..], 2).is_ok());
        assert!(read(&packet[..], 3).is_err());
        assert!(read(&[255; 4][..], 0).is_err());
        for url in [
            "file:///tmp/x",
            "javascript:alert(1)",
            "https://a:b@x.test/",
            "https://x.test/?token=a",
            "https://x.test/#secret",
        ] {
            assert!(!valid_address(url));
        }
        assert!(valid_address("https://example.org/path"));
    }
}
