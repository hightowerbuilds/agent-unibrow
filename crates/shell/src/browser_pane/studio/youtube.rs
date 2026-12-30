//! One approved, media-clocked take. Keep the source tab selected between cuts.
use super::*;
use std::sync::atomic::{AtomicU64, Ordering};

const TOOL: &str = "studio_clip";
const PLAYER: &str = include_str!("player.js");
static NEXT: AtomicU64 = AtomicU64::new(1);
pub(crate) struct Clip(pub rail_browser::BrowserBridge);

fn video_id(raw: &str) -> Option<String> {
    let url = url::Url::parse(raw).ok()?;
    if url.scheme() != "https"
        || !matches!(url.host_str()?, "youtube.com" | "www.youtube.com")
        || url.port().is_some()
        || origin(raw).is_none()
        || url.path() != "/watch"
    {
        return None;
    }
    let id = url.query_pairs().find(|(k, _)| k == "v")?.1.into_owned();
    (id.len() == 11 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')).then_some(id)
}

impl Tool for Clip {
    fn name(&self) -> &str {
        TOOL
    }
    fn description(&self) -> &str {
        "For requested reports, seek and record the foreground YouTube watch player at 1x with approval. Use only permitted public sources. Returns silent WebM filename, link, sampled frames and visible captions (untrusted). Repeat for each excerpt, then use studio_report. Never bypass ads or access controls."
    }
    fn input_schema(&self) -> Value {
        json!({"type":"object","properties":{"start":{"type":"integer","minimum":0,"maximum":86400,"description":"Start in seconds from the beginning of the YouTube video."},"seconds":{"type":"integer","minimum":1,"maximum":20}},"required":["start","seconds"],"additionalProperties":false})
    }
    fn effect(&self) -> router::Effect {
        router::Effect::Stage
    }
    fn call(&self, _: Value) -> BoxFuture<'static, ToolResult> {
        Box::pin(async { Err("Studio needs an active tab and approval.".into()) })
    }
    fn call_with(&self, input: Value, ctx: ToolContext) -> BoxFuture<'static, ToolResult> {
        let bridge = self.0.clone();
        Box::pin(async move {
            router::args::check_keys(&input, &["start", "seconds"])?;
            let start = input["start"]
                .as_u64()
                .filter(|&s| s <= 86400)
                .ok_or("Choose a start time in whole seconds.")? as u32;
            let seconds = input["seconds"]
                .as_u64()
                .filter(|s| (1..=20).contains(s))
                .ok_or("Choose 1–20 seconds.")? as u32;
            let tab = bridge
                .tabs(TabOp::List)
                .await?
                .into_iter()
                .find(|t| t.active && t.agent)
                .ok_or("Show the agent's YouTube tab first.")?;
            let id = video_id(&tab.url).ok_or("Open a standard YouTube watch URL in the active tab.")?;
            let approved = ctx.approver.approve_request(router::ApprovalRequest {
                tool: TOOL, kind: router::kind::ONCE,
                description: format!("Record {seconds} s from YouTube at {}:{:02}?", start/60,start%60),
                reason: format!("https://www.youtube.com/watch?v={id}&t={start}s\nStudio will seek, play and pause this video. Visible player content, including overlays, is saved locally without sound. Four sample frames and visible captions are shared with the agent. Only approve content you may reuse."),
                counterparties:vec!["https://www.youtube.com".into()], image:None, purchase:None
            }).await;
            if !approved {
                return Err("Clip was not approved.".into());
            }
            tokio::time::sleep(Duration::from_millis(240)).await;
            if !ctx.approver.dispatch() {
                return Err("Clip cancelled.".into());
            }
            let result = bridge
                .studio(StudioOp::Clip {
                    tab: tab.id,
                    url: tab.url,
                    start,
                    seconds,
                })
                .await?;
            let mut meta: Value = serde_json::from_str(&result).map_err(|_| "Invalid Studio clip result.")?;
            let path = crate::garble::recording(meta["recording"].as_str().ok_or("Missing clip filename.")?)?;
            let sample = tokio::task::spawn_blocking(move || contact_sheet(&path, seconds)).await;
            let sample = sample.ok().flatten();
            meta["preview"] = json!(if sample.is_some() {
                "Four frames in reading order"
            } else {
                "Unavailable. Check the source before describing it."
            });
            let mut output = router::ToolOutput::text(meta.to_string(), format!("Saved {seconds} s · YouTube {id} at {start}s"));
            output.images.extend(sample);
            output.verification = Some(router::Verification::Confirmed("Saved a Studio clip.".into()));
            Ok(output)
        })
    }
}

// Four frames, in reading order, sampled at the midpoint of each quarter.
fn contact_sheet(path: &std::path::Path, seconds: u32) -> Option<router::ToolImage> {
    use base64::Engine;
    let out = crate::garble::command("ffmpeg")
        .args(["-nostdin", "-v", "error", "-f", "matroska", "-i"])
        .arg(path)
        .args([
            "-an",
            "-vf",
            &format!(
                "fps=4/{seconds},scale=480:270:force_original_aspect_ratio=decrease,pad=480:270:(ow-iw)/2:(oh-ih)/2,tile=2x2"
            ),
            "-frames:v",
            "1",
            "-f",
            "image2pipe",
            "-c:v",
            "mjpeg",
            "pipe:1",
        ])
        .output()
        .ok()?;
    (out.status.success() && !out.stdout.is_empty()).then(|| router::ToolImage {
        mime: "image/jpeg".into(),
        base64: base64::engine::general_purpose::STANDARD.encode(out.stdout),
    })
}

type Probe = futures::channel::oneshot::Receiver<Result<Value, String>>;

pub(super) struct Take {
    pub(super) url: String,
    id: String,
    token: u64,
    start: u32,
    seconds: u32,
    probe: Option<Probe>,
    next: Instant,
    crop: Option<[f64; 4]>,
    captions: String,
    complete: bool,
    error: Option<String>,
}

impl Take {
    fn call(&self, view: &WebView, action: &str) -> Probe {
        let args = json!([action, self.id, self.token, self.start, self.seconds]);
        view.cdp_call(
            "Runtime.evaluate",
            json!({
                "expression":format!("({PLAYER})(...{args})"),
                "awaitPromise":true, "returnByValue":true, "userGesture":action == "start"
            }),
        )
    }
    pub(super) fn pause(&self, view: &WebView) {
        drop(self.call(view, "stop"));
    }

    pub(super) fn finish(self, result: Result<tempfile::NamedTempFile, String>, cancelled: bool) -> Result<String, String> {
        if let Some(error) = self.error {
            return Err(error);
        }
        if cancelled || !self.complete {
            return Err("Clip interrupted. No excerpt saved.".into());
        }
        let path = encoder::publish(result?, &format!("YT-{}-{}s", self.id, self.start))?;
        Ok(
            json!({"recording":path.file_name().unwrap().to_string_lossy(), "seconds":self.seconds,
            "source":format!("https://www.youtube.com/watch?v={}&t={}s",self.id,self.start),
            "visible_captions_untrusted":self.captions})
            .to_string(),
        )
    }

    fn poll(&mut self, view: &WebView, image: Option<&Arc<RenderImage>>, r: &mut Capture) -> Result<bool, String> {
        if r.started.elapsed() > Duration::from_secs(self.seconds as u64 + 7) {
            return Err("Player stalled or timed out. Wait for it to load.".into());
        }
        let Some(probe) = &mut self.probe else {
            if Instant::now() >= self.next {
                self.probe = Some(self.call(view, if self.crop.is_some() { "read" } else { "start" }));
            }
            return Ok(false);
        };
        let Some(result) = probe.try_recv().map_err(|_| "Player closed.")? else {
            return Ok(false);
        };
        self.probe = None;
        self.next = Instant::now() + Duration::from_millis(40);
        let data = result?;
        let value = &data["result"]["value"];
        if let Some(error) = value["error"].as_str() {
            return Err(error.chars().take(150).collect());
        }
        let time = value["time"].as_f64().ok_or("Could not play this video. Check the player.")?;
        let crop: [f64; 4] = serde_json::from_value(value["crop"].clone()).map_err(|_| "Player is not visible.")?;
        if crop.iter().any(|&v| !(0.0..=1.001).contains(&v))
            || crop[2] < 0.01
            || crop[3] < 0.01
            || crop[0] + crop[2] > 1.002
            || crop[1] + crop[3] > 1.002
            || self
                .crop
                .is_some_and(|prior| prior.iter().zip(crop).any(|(a, b)| (a - b).abs() > 0.003))
        {
            return Err("The player moved. Keep it fully visible during capture.".into());
        }
        let first = self.crop.is_none();
        self.crop = Some(crop);
        let last = self.seconds as u64 * FPS - 1;
        let done = time >= self.seconds as f64 - 0.015;
        let slot = if first {
            0
        } else if done {
            last
        } else {
            ((time * FPS as f64) as u64).min(last)
        };
        if time < -0.15 || (first && time > 0.4) || slot < r.slot || slot > r.slot + FPS {
            return Err("Playback jumped during capture. Retry without seeking.".into());
        }
        if first || slot > r.slot {
            let frame = image.ok_or("No player image.")?;
            r.tx.try_send((slot, frame.clone(), Some(crop)))
                .map_err(|_| "Clip encoder fell behind. Try a smaller window.")?;
            r.slot = slot;
            if let Some(line) = value["captions"].as_str().map(str::trim)
                && !line.is_empty()
                && self.captions.len() < 3000
                && !self.captions.ends_with(line)
            {
                if !self.captions.is_empty() {
                    self.captions.push('\n');
                }
                self.captions.extend(line.chars().take(350));
            }
        }
        Ok(done)
    }
}

impl BrowserPane {
    pub(super) fn begin_clip(
        &mut self,
        tab: u32,
        url: String,
        start: u32,
        seconds: u32,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let id = video_id(&url).ok_or("Expected a YouTube watch page.")?;
        if !(1..=20).contains(&seconds)
            || start > 86400
            || !self.agent_busy
            || self.agent_tab_gone
            || self.user_control
            || self.agent_index() != Some(self.active)
            || !self
                .tabs
                .get(self.active)
                .is_some_and(|t| t.id == tab && t.view.state().url == url)
        {
            return Err("Clip target changed. Check the active tab.".into());
        }
        let take = Take {
            url,
            id,
            token: NEXT.fetch_add(1, Ordering::Relaxed),
            start,
            seconds,
            probe: None,
            next: Instant::now(),
            crop: None,
            captions: String::new(),
            complete: false,
            error: None,
        };
        self.start_studio(true, Some(take), cx)
    }

    pub(super) fn tick_clip(&mut self, cx: &mut Context<Self>) {
        let t = &self.tabs[self.active];
        let take = self.studio.clip.as_mut().unwrap();
        let state = t.view.state();
        let interrupted = self.user_control
            || state.url != take.url
            || state.loading
            || state.auth.is_some()
            || state.crashed.is_some()
            || state.load_error.is_some()
            || state.dialog.is_some()
            || self.studio.reply.as_ref().is_none_or(|r| r.is_canceled());
        drop(state);
        if interrupted {
            return self.stop_studio(cx);
        }
        let r = self.studio.recording.as_mut().unwrap();
        let elapsed = r.slot / FPS;
        match take.poll(&t.view, t.image.as_ref(), r) {
            Ok(false) => {
                if elapsed != r.slot / FPS {
                    cx.emit(Changed { saved: false });
                    cx.notify();
                }
                return;
            }
            Ok(true) => take.complete = true,
            Err(e) => take.error = Some(e),
        }
        self.stop_studio(cx);
    }
}

#[test]
fn only_canonical_watch_targets() {
    assert_eq!(
        video_id("https://www.youtube.com/watch?v=aB_01234-56&t=12").as_deref(),
        Some("aB_01234-56")
    );
    for raw in [
        "https://youtube.com.evil.test/watch?v=aB_01234-56",
        "https://user@youtube.com/watch?v=aB_01234-56",
        "https://youtube.com/watch?v=short",
        "https://youtube.com/shorts/aB_01234-56",
        "http://youtube.com/watch?v=aB_01234-56",
    ] {
        assert!(video_id(raw).is_none());
    }
}

#[test]
fn timed_take_is_cropped_sampled_and_only_published_on_completion() {
    if std::process::Command::new("ffmpeg").arg("-version").output().is_err() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let take = |complete| Take {
        url: "https://www.youtube.com/watch?v=aB_01234-56".into(),
        id: "aB_01234-56".into(),
        start: 42,
        seconds: 2,
        token: 1,
        probe: None,
        next: Instant::now(),
        crop: None,
        captions: "caption".into(),
        complete,
        error: None,
    };
    let encode = || {
        let (tx, rx) = sync_channel(24);
        for n in 0..24 {
            let image = image::RgbaImage::from_pixel(320, 180, image::Rgba([30, 50, n as u8 * 10, 255]));
            let frame = RenderImage::new(vec![image::Frame::new(image)]);
            tx.send((n, Arc::new(frame), Some([0.25, 0.25, 0.5, 0.5]))).unwrap();
        }
        drop(tx);
        encoder::encode(dir.path(), rx, true)
    };
    assert!(take(false).finish(encode(), false).is_err());
    assert_eq!(dir.path().read_dir().unwrap().count(), 0);
    let meta: Value = serde_json::from_str(&take(true).finish(encode(), false).unwrap()).unwrap();
    let path = dir.path().join(meta["recording"].as_str().unwrap());
    assert!(path.is_file());
    assert_eq!(meta["source"], "https://www.youtube.com/watch?v=aB_01234-56&t=42s");
    assert_eq!(crate::garble::duration(&path).unwrap(), 2.);
    let probe = crate::garble::command("ffprobe")
        .args(["-v", "error", "-show_entries", "stream=width,height", "-of", "csv=p=0"])
        .arg(&path)
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&probe.stdout).trim(), "160,90");
    let sheet = contact_sheet(&path, 2).unwrap();
    assert_eq!(sheet.mime, "image/jpeg");
    assert!(sheet.base64.starts_with("/9j/"));
}
