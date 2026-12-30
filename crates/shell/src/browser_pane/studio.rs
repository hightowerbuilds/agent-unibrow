//! Unibrow Studio records a single foreground page, never a desktop surface.
use super::*;
use futures::future::BoxFuture;
use rail_browser::bridge::{Reply, StudioOp};
use router::{Tool, ToolContext, ToolResult};
use serde_json::{Value, json};
use std::sync::mpsc::{SyncSender, sync_channel};

mod encoder;
mod youtube;
pub(crate) use youtube::Clip;

const FPS: u64 = 12;
const LIMIT: u64 = 300;
const TOOL: &str = "browser_record";

pub(crate) struct Record(pub rail_browser::BrowserBridge);

fn origin(raw: &str) -> Option<url::Origin> {
    let url = url::Url::parse(raw).ok()?;
    (matches!(url.scheme(), "http" | "https") && url.username().is_empty() && url.password().is_none()).then(|| url.origin())
}

impl Tool for Record {
    fn name(&self) -> &str {
        TOOL
    }
    fn description(&self) -> &str {
        "Make a silent video walkthrough with Unibrow Studio only when explicitly requested. Open the intended public HTTP(S) page in the foreground, wait for it to load, then start and wait for user approval. Use browser tools to demonstrate the steps slowly in that tab. Avoid private content, sign-ins and payment screens. Stop before ending your turn to save a local WebM and open it in a new tab. Switching tabs, changing origin, or reaching five minutes ends recording. Never claim success without a saved video."
    }
    fn input_schema(&self) -> Value {
        json!({"type":"object","properties":{"action":{"type":"string","enum":["start","stop"]}},"required":["action"],"additionalProperties":false})
    }
    fn effect(&self) -> router::Effect {
        router::Effect::Stage
    }
    fn call(&self, _: Value) -> BoxFuture<'static, ToolResult> {
        Box::pin(async { Err("Studio requires an interactive browser.".into()) })
    }
    fn call_with(&self, input: Value, ctx: ToolContext) -> BoxFuture<'static, ToolResult> {
        let bridge = self.0.clone();
        Box::pin(async move {
            router::args::check_keys(&input, &["action"])?;
            let op = match input["action"].as_str() {
                Some("stop") => StudioOp::Stop,
                Some("start") => {
                    let tab = bridge
                        .tabs(TabOp::List)
                        .await?
                        .into_iter()
                        .find(|t| t.active && t.agent)
                        .ok_or("Show the agent's tab before recording.")?;
                    let site = origin(&tab.url)
                        .ok_or("Open an HTTP or HTTPS page first.")?
                        .ascii_serialization();
                    let approved = ctx.approver.approve_request(router::ApprovalRequest {
                        tool: TOOL,
                        kind: router::kind::ONCE,
                        description: format!("Record the active tab on {site}?"),
                        reason: "Studio saves visible page content, including private text, as a silent local video. Stop in the toolbar. Limit 5 minutes.".into(),
                        counterparties: vec![site],
                        image: None,
                        purchase: None,
                    }).await;
                    if !approved {
                        return Err("Recording was not approved.".into());
                    }
                    // Let the approval card close and Chromium repaint the full viewport.
                    // The UI checks the approved ID and URL again after this delay.
                    tokio::time::sleep(Duration::from_millis(240)).await;
                    if !ctx.approver.dispatch() {
                        return Err("Recording was cancelled.".into());
                    }
                    StudioOp::Start {
                        tab: tab.id,
                        url: tab.url,
                    }
                }
                _ => return Err("Choose start or stop.".into()),
            };
            let starting = matches!(op, StudioOp::Start { .. });
            let message = bridge.studio(op).await?;
            let mut output = router::ToolOutput::text(message.clone(), message);
            if starting {
                output.verification = Some(router::Verification::Confirmed(
                    "Studio accepted the recording request for the approved tab.".into(),
                ));
            }
            Ok(output)
        })
    }
}

type Sample = (u64, Arc<RenderImage>, Option<[f64; 4]>);

struct Capture {
    tab: u32,
    origin: url::Origin,
    agent: bool,
    started: Instant,
    slot: u64,
    tx: SyncSender<Sample>,
}

#[derive(Default)]
pub(super) struct Studio {
    recording: Option<Capture>,
    finishing: bool,
    clip: Option<youtube::Take>,
    reply: Option<Reply<String>>,
}

impl BrowserPane {
    pub(super) fn studio_request(&mut self, op: StudioOp, reply: Reply<String>, cx: &mut Context<Self>) {
        let result = match op {
            StudioOp::Clip {
                tab,
                url,
                start,
                seconds,
            } => match self.begin_clip(tab, url, start, seconds, cx) {
                Ok(()) => {
                    self.studio.reply = Some(reply);
                    return;
                }
                Err(e) => Err(e),
            },
            StudioOp::Start { tab, url } => {
                if !self.agent_busy
                    || self.agent_tab_gone
                    || self.agent_index() != Some(self.active)
                    || !self
                        .tabs
                        .get(self.active)
                        .is_some_and(|t| t.id == tab && t.view.state().url == url)
                {
                    Err("Recording target changed. Check the active page and try again.".into())
                } else {
                    self.start_studio(true, None, cx).map(|_| {
                        "Recording the approved page. Demonstrate the steps and then call browser_record with stop.".to_string()
                    })
                }
            }
            StudioOp::Stop if self.studio.clip.is_none() && self.studio.recording.as_ref().is_some_and(|r| r.agent) => {
                self.studio.reply = Some(reply);
                self.stop_studio(cx);
                return;
            }
            StudioOp::Stop => Err("No agent recording is running.".into()),
        };
        let _ = reply.send(result);
    }

    fn start_studio(&mut self, agent: bool, clip: Option<youtube::Take>, cx: &mut Context<Self>) -> Result<(), String> {
        if self.studio.recording.is_some() || self.studio.finishing {
            return Err("Studio is already recording or saving.".into());
        }
        if self.parked || self.sidebar_tab_shown() || self.fullscreen {
            return Err("Show the page first.".into());
        }
        let t = self.tabs.get(self.active).ok_or("Open a page first.")?;
        let site = {
            let state = t.view.state();
            if state.loading || state.auth.is_some() || !t.painted || state.load_error.is_some() || state.crashed.is_some() {
                return Err("Wait for the page to load before recording.".into());
            }
            origin(&state.url).ok_or("Studio records HTTP and HTTPS pages only.")?
        };
        let first = t.image.clone().ok_or("Wait for the page to paint.")?;
        let tab = t.id;
        let (tx, rx) = sync_channel(2);
        // Timed takes queue their first sample only after a verified seek.
        if clip.is_none() {
            tx.send((0, first, None)).map_err(|_| "Could not queue the first frame.")?;
        }
        let timed = clip.is_some();
        let (done, finished) = futures::channel::oneshot::channel();
        std::thread::Builder::new()
            .name("studio-encoder".into())
            .spawn(move || {
                let dir = rail_browser::workspace::Folder::Videos.dir();
                let _ = done.send(encoder::encode(&dir, rx, timed));
            })
            .map_err(|e| e.to_string())?;
        self.studio.clip = clip;
        self.studio.recording = Some(Capture {
            tab,
            origin: site,
            agent,
            started: Instant::now(),
            slot: 0,
            tx,
        });
        cx.spawn(async move |this, cx| {
            let result = finished
                .await
                .unwrap_or_else(|_| Err("Studio encoder stopped unexpectedly.".into()));
            let _ = this.update(cx, |pane, cx| {
                let reply = pane.studio.reply.take();
                // If FFmpeg failed early, also release the player.
                if pane.studio.recording.is_some() {
                    pane.stop_studio(cx);
                }
                let clip = pane.studio.clip.take();
                pane.studio = Studio::default();
                let mut opened = false;
                let result = if let Some(take) = clip {
                    take.finish(result, reply.as_ref().is_none_or(|r| r.is_canceled()))
                } else {
                    result.and_then(|tmp| encoder::publish(tmp, "Studio")).map(|path| {
                        let focus =
                            pane.tabs.get(pane.active).is_some_and(|t| t.id == tab) && !pane.sidebar_tab_shown() && !pane.parked;
                        opened = url::Url::from_file_path(&path)
                            .ok()
                            .is_some_and(|address| pane.open_tab(address.as_str(), focus, cx).is_ok());
                        let status = if opened {
                            "Opened in a new tab."
                        } else {
                            "Could not open playback."
                        };
                        format!("Saved video to {}. {status}", path.display())
                    })
                };
                let notice = match &result {
                    Ok(_) if timed => "Studio · Clip saved in Videos".to_string(),
                    Ok(_) if !opened => "Video saved. Open it from Studio.".to_string(),
                    Ok(_) => "Studio · Video saved in Videos".to_string(),
                    Err(e) => e.clone(),
                };
                cx.emit(Changed { saved: result.is_ok() });
                pane.notice = Some((notice, Instant::now()));
                if let Some(reply) = reply {
                    let _ = reply.send(result);
                }
                cx.notify();
            });
        })
        .detach();
        cx.emit(Changed { saved: false });
        cx.notify();
        Ok(())
    }

    pub(super) fn stop_studio(&mut self, cx: &mut Context<Self>) {
        // Dropping the producer lets the worker drain the queue and seal the file.
        if let Some(recording) = self.studio.recording.take() {
            if let Some(take) = &self.studio.clip
                && let Some(tab) = self.tabs.iter().find(|t| t.id == recording.tab)
                && tab.view.state().url == take.url
            {
                take.pause(&tab.view);
            }
            self.studio.finishing = true;
            cx.emit(Changed { saved: false });
            cx.notify();
        }
    }

    pub(super) fn tick_studio(&mut self, cx: &mut Context<Self>) {
        let Some(r) = &self.studio.recording else { return };
        let elapsed = r.started.elapsed();
        if elapsed.as_secs() >= LIMIT
            || self.parked
            || self.fullscreen
            || self.sidebar_tab_shown()
            || !self.tabs.get(self.active).is_some_and(|t| t.id == r.tab)
            || (r.agent
                && (!self.agent_busy || self.agent_tab_gone || self.agent_index() != Some(self.active) || self.handoff.is_some()))
        {
            return self.stop_studio(cx);
        }
        if self.studio.clip.is_some() {
            return self.tick_clip(cx);
        }
        let slot = (elapsed.as_micros() * FPS as u128 / 1_000_000) as u64;
        if slot <= r.slot {
            return;
        }
        let t = &self.tabs[self.active];
        let allowed = {
            let state = t.view.state();
            state.crashed.is_none() && state.auth.is_none() && origin(&state.url).as_ref() == Some(&r.origin)
        };
        if !allowed {
            return self.stop_studio(cx);
        }
        if let Some(image) = &t.image
            && r.tx.try_send((slot, image.clone(), None)).is_ok()
        {
            if r.slot / FPS != slot / FPS {
                cx.emit(Changed { saved: false });
                cx.notify();
            }
            self.studio.recording.as_mut().unwrap().slot = slot;
        }
    }

    pub(crate) fn taking_clip(&self) -> bool {
        self.studio.clip.is_some()
    }

    pub(crate) fn studio_status(&self) -> (Option<u64>, bool) {
        (self.studio.recording.as_ref().map(|r| r.slot / FPS), self.studio.finishing)
    }

    pub(crate) fn toggle_studio(&mut self, cx: &mut Context<Self>) {
        if self.studio.recording.is_some() {
            self.stop_studio(cx);
        } else {
            self.show_page(cx);
            if let Err(e) = self.start_studio(false, None, cx) {
                self.notice = Some((e, Instant::now()));
                cx.notify();
            }
        }
    }

    pub(crate) fn play_video(&mut self, path: &std::path::Path, cx: &mut Context<Self>) {
        let result = path
            .symlink_metadata()
            .ok()
            .filter(|m| m.is_file())
            .and_then(|_| url::Url::from_file_path(path).ok())
            .ok_or_else(|| "Recording unavailable. Refresh Studio.".to_string())
            .and_then(|url| {
                self.show_page(cx);
                self.open_live_tab(url.as_str(), cx)
            });
        if let Err(e) = result {
            self.notice = Some((e, Instant::now()));
            cx.notify();
        }
    }

    pub(super) fn studio_stop_button(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let time = self.studio_status().0?;
        let cancel = self.taking_clip();
        Some(
            self.icons
                .button(
                    "studio-stop",
                    if cancel {
                        "Cancel clip"
                    } else {
                        "Stop recording and open video"
                    },
                    cx,
                )
                .flex_none()
                .h(px(28.))
                .flex()
                .items_center()
                .justify_center()
                .px_2()
                .rounded_md()
                .text_xs()
                .bg(rgb(theme::ERROR))
                .text_color(rgb(theme::BG))
                .cursor_pointer()
                .on_click(cx.listener(|this, _, _, cx| this.stop_studio(cx)))
                .child(format!(
                    "■ {} {}:{:02}",
                    if cancel { "Cancel" } else { "Stop" },
                    time / 60,
                    time % 60
                )),
        )
    }
}

pub(crate) struct Changed {
    pub saved: bool,
}
impl EventEmitter<Changed> for BrowserPane {}

#[test]
fn studio_only_accepts_web_origins() {
    for url in [
        "file:///tmp/report.html",
        "unibrow://home/",
        "https://name:password@example.org/",
        "data:text/plain,hello",
    ] {
        assert!(origin(url).is_none());
    }
    assert_eq!(origin("https://example.org/path"), origin("https://example.org/other"));
    assert_ne!(origin("https://example.org/"), origin("http://example.org/"));
    assert_ne!(origin("https://example.org/"), origin("https://example.org:8443/"));
}
