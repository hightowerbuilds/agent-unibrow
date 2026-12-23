//! Debug-only, isolated browser trials. The Port cannot supply URLs or scripts.
mod check;
mod demo;
use super::*;
use crate::Shell;
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::{self, Read, Write};
use std::sync::mpsc;

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
struct Request {
    v: u8,
    id: u32,
    op: Op,
}

#[derive(Deserialize, Debug)]
#[serde(rename_all = "snake_case")]
enum Op {
    Split,
    Input,
    Resize,
    Demo(demo::Command),
    Check(check::Step),
    Sample,
    Stop,
}

// Matches Erlang's {:packet, 2}. Reject bad framing before allocating a body.
fn read_request(mut input: impl Read, previous: u32) -> io::Result<Request> {
    let mut header = [0; 2];
    input.read_exact(&mut header)?;
    let size = u16::from_be_bytes(header) as usize;
    let mut buffer = [0; 256];
    let body = buffer.get_mut(..size).ok_or(io::ErrorKind::InvalidData)?;
    input.read_exact(body)?;
    let request: Request = serde_json::from_slice(body)?;
    if request.v != 1 || request.id <= previous {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(request)
}

fn reply(mut output: impl Write, id: u32, result: Value) -> io::Result<()> {
    let bytes = serde_json::to_vec(&json!({"v": 1, "id": id, "result": result}))?;
    let size = u16::try_from(bytes.len()).map_err(|_| io::ErrorKind::InvalidData)?;
    output.write_all(&size.to_be_bytes())?;
    output.write_all(&bytes)?;
    output.flush()
}

pub(crate) fn listen(window: &mut Window, cx: &mut Context<Shell>) {
    window.set_window_title("Agent Unibrow · Elixir trial");
    let handle = window.window_handle();
    let (tx, rx) = async_channel::bounded(1);
    // Blocking pipe I/O stays off the GPUI thread. At most one request in flight.
    std::thread::spawn(move || {
        let mut previous = 0;
        let mut input = io::stdin().lock();
        while let Ok(req) = read_request(&mut input, previous) {
            previous = req.id;
            if matches!(req.op, Op::Stop) {
                let _ = reply(io::stdout(), req.id, json!("stopping"));
                break;
            }
            let (send, recv) = mpsc::channel::<Value>();
            if tx.send_blocking((req.op, send)).is_err() {
                break;
            }
            let Ok(result) = recv.recv_timeout(Duration::from_secs(5)) else {
                break;
            };
            if reply(io::stdout(), req.id, result).is_err() {
                break;
            }
        }
        // Dropping tx on EOF also closes the trial when its Port owner dies.
    });
    cx.spawn(async move |this, cx| {
        let mut step = 0;
        while let Ok((op, send)) = rx.recv().await {
            if matches!(op, Op::Resize) {
                let _ = cx.update_window(handle, |_, window, cx| {
                    if crate::test_hooks::var("UNIBROW_RESIZE_WINDOW").as_deref() == Some("1") {
                        // Ask the compositor to configure logical geometry at its output scale.
                        let _ = this
                            .update(cx, |s, cx| s.chat.browser.read(cx).toggle_size(window, cx));
                        let _ = send.send(json!("requested"));
                    } else {
                        let _ = send.send(json!("disabled"));
                    }
                });
                continue;
            }
            if matches!(op, Op::Input) {
                let _ = cx.update_window(handle, |_, window, cx| {
                    let _ = this.update(cx, |s, cx| {
                        s.chat.browser.update(cx, |pane, cx| {
                            let _ = send.send(pane.probe_input(step, window, cx));
                        });
                    });
                });
                step += 1;
                continue;
            }
            let Ok(()) = this.update(cx, |s, cx| {
                s.chat.browser.update(cx, |pane, cx| match op {
                    Op::Check(step) => pane.check_fixture(step, s.chat.bridge.clone(), send, cx),
                    Op::Demo(command) => pane.demo(command, send, cx),
                    Op::Split => {
                        let _ = send.send(pane.start_trial(cx));
                    }
                    Op::Sample => pane.sample_trial(send, cx),
                    Op::Stop | Op::Input | Op::Resize => unreachable!(),
                });
            }) else {
                break;
            };
        }
        let _ = this.update(cx, |s, cx| s.prepare_exit(cx));
        let _ = cx.update_window(handle, |_, window, _| window.remove_window());
    })
    .detach();
}

fn workload() -> bool {
    crate::test_hooks::var("UNIBROW_WORKLOAD").as_deref() == Some("1")
}

fn fixture(name: &str) -> String {
    let root = router::instance::data_dir().expect("isolated trial");
    url::Url::from_file_path(root.join(name))
        .expect("absolute trial directory")
        .into()
}

impl BrowserPane {
    fn start_trial(&mut self, cx: &mut Context<Self>) -> Value {
        let [video] = self.tabs.as_slice() else {
            return if self.tabs.is_empty() {
                json!("waiting")
            } else {
                json!("unexpected_tabs")
            };
        };
        if video.view.state().url != "about:blank" {
            return json!("waiting");
        }
        let first = video.id;
        video.view.navigate(&fixture("video.html"));
        let Ok(second) = self.open_tab(&fixture("chart.html"), false, cx) else {
            return json!("open_failed");
        };
        let mut ids = vec![first, second];
        if workload() {
            let Ok(third) = self.open_tab(&fixture("quote.html"), false, cx) else {
                return json!("open_failed");
            };
            ids.push(third);
        }
        if self.set_split(ids.clone(), cx).is_err() {
            return json!("split_failed");
        }
        let buffered = crate::test_hooks::var("UNIBROW_BUFFER_PAINTS").as_deref() == Some("1");
        self.resize_guard.enabled = buffered || workload();
        for tab in &mut self.tabs {
            if buffered {
                tab.view.buffer_trial_paints(true);
            }
            tab.meter = Some(Meter {
                buffered,
                ..Default::default()
            });
        }
        json!({"video": first, "chart": second, "tabs": ids})
    }

    fn sample_trial(&self, send: mpsc::Sender<Value>, cx: &mut Context<Self>) {
        let [video, chart, rest @ ..] = self.tabs.as_slice() else {
            let _ = send.send(json!("split_lost"));
            return;
        };
        #[cfg(unibrow_gpu)]
        if self.tabs.iter().any(|t| gpu::failed(&t.view)) {
            let _ = send.send(json!("texture_failed"));
            return;
        }
        let ids: Vec<_> = self.tabs.iter().map(|tab| tab.id).collect();
        if rest.len() != usize::from(workload()) || self.split_shown() != ids || self.split_cells().len() != ids.len() {
            let _ = send.send(json!("split_lost"));
            return;
        }
        let mut images = Vec::new();
        let mut sizes = Vec::new();
        for (tab, name) in self.tabs.iter().zip(["video.html", "chart.html", "quote.html"]) {
            let state = tab.view.state();
            if state.crashed.is_some() || state.load_error.is_some() {
                let _ = send.send(json!("load_failed"));
                return;
            }
            let Some(image) = tab
                .image
                .as_ref()
                .filter(|_| tab.painted && !state.loading && state.url == fixture(name))
            else {
                let _ = send.send(json!("waiting"));
                return;
            };
            images.push(image.id.0);
            sizes.push((image.size(0).width.0, image.size(0).height.0));
        }
        let video_metrics = video
            .view
            .evaluate("[window.videoMetrics(),window.inputCount?.() ?? 0,innerWidth,devicePixelRatio]");
        let chart_metrics = chart
            .view
            .evaluate("[window.chartFrames,window.inputCount?.() ?? 0]");
        let meters: Vec<_> = self
            .tabs
            .iter()
            .filter_map(|t| t.meter.as_ref().map(Meter::report))
            .collect();
        #[cfg(unibrow_gpu)]
        let textures: Vec<_> = self.tabs.iter().map(|t|gpu::stats(&t.view)).collect();
        #[cfg(not(unibrow_gpu))]
        let textures = Value::Null;
        let viewport = video.applied;
        let active = self.tabs[self.active].id;
        // A fixed, read-only agent observation alongside typing and playback.
        let observation = rest.first().map(|quote| (
            quote.view.evaluate("window.inputCount()"),
            quote.view.cdp_call("Accessibility.getFullAXTree", json!({})),
        ));
        cx.spawn(async move |_, _| {
            let (Ok(Ok(v)), Ok(Ok(c))) = futures::join!(video_metrics, chart_metrics) else {
                let _ = send.send(json!("probe_failed"));
                return;
            };
            // Forward only counters, even if a document changed during the probe.
            let metrics = &v["result"]["value"][0];
            let mut counts = vec![
                v["result"]["value"][1].as_u64(),
                c["result"]["value"][1].as_u64(),
            ];
            if let Some((input, tree)) = observation {
                let (Ok(Ok(input)), Ok(Ok(tree))) = futures::join!(input, tree) else {
                    let _ = send.send(json!("probe_failed"));
                    return;
                };
                if !tree["nodes"].as_array().is_some_and(|nodes| nodes.iter().any(|n| n["name"]["value"] == "Quote lookup")) {
                    let _ = send.send(json!("probe_failed"));
                    return;
                }
                counts.push(input["result"]["value"].as_u64());
            }
            let result = match (
                metrics["total"].as_u64(),
                metrics["dropped"].as_u64(),
                c["result"]["value"][0].as_u64(),
            ) {
                (Some(total), Some(dropped), Some(frames)) => json!({
                    "sizes": sizes, "css_width": v["result"]["value"][2].as_u64(), "dpr": v["result"]["value"][3].as_f64(),
                    "textures": textures, "meters": meters, "counts": counts, "viewport": viewport,
                    "tabs": ids, "active": active, "images": images,
                    "total": total, "dropped": dropped, "chart_frames": frames
                }),
                _ => json!("probe_failed"),
            };
            let _ = send.send(result);
        })
        .detach();
    }
}

// At high DPI, CEF reallocating both views can stall an in-flight key paint.
// Keep pumping and drawing at the old viewport for a bounded interval.
// The next pump applies the latest geometry, even under continuous typing.
#[derive(Default)]
pub(super) struct ResizeGuard {
    pub(super) enabled: bool,
    since: Option<Instant>,
}

impl ResizeGuard {
    pub(super) fn input(&mut self) {
        if self.enabled {
            self.since.get_or_insert_with(Instant::now);
        }
    }

    fn remaining(&self, now: Instant, scale: f32) -> Duration {
        match self.since {
            Some(t) if scale >= 2.0 => {
                Duration::from_millis(42).saturating_sub(now.duration_since(t))
            }
            _ => Duration::ZERO,
        }
    }

    pub(super) fn defer(&mut self, now: Instant, scale: f32) -> bool {
        if !self.remaining(now, scale).is_zero() {
            return true;
        }
        self.since = None;
        false
    }
}

impl BrowserPane {
    // The compositor can also block GPUI while replacing its swapchain.
    // Schedule app-initiated maximize/restore outside the same input interval.
    pub(crate) fn toggle_size(&self, window: &mut Window, cx: &App) {
        let delay = self
            .resize_guard
            .remaining(Instant::now(), window.scale_factor());
        if delay.is_zero() {
            window.zoom_window();
            return;
        }
        window
            .spawn(cx, async move |cx| {
                cx.background_executor().timer(delay).await;
                let _ = cx.update(|window, _| window.zoom_window());
            })
            .detach();
    }
}

#[derive(Default)]
pub(super) struct Meter {
    buffered: bool,
    received: Cell<u64>,
    #[cfg(unibrow_gpu)]
    marker: Cell<Option<[u8; 4]>>,
    paints: Rc<std::cell::RefCell<Paints>>,
}

#[derive(Default)]
struct Paints {
    last: u64,
    drawn: u64,
    missed: u64,
    pending: Option<(Instant, u16)>,
    latency_us: Option<u64>,
}

impl Paints {
    fn draw(&mut self, seq: u64, pixel: Option<[u8; 4]>) {
        if seq <= self.last {
            return;
        }
        if self.last > 0 {
            self.missed += seq - self.last - 1;
        }
        self.last = seq;
        self.drawn += 1;
        if let Some((start, count)) = self.pending {
            let [hi, lo] = count.to_be_bytes();
            if pixel == Some([173, lo, hi, 255]) {
                self.latency_us = Some(start.elapsed().as_micros() as u64);
                self.pending = None;
            }
        }
    }
}

impl Meter {
    #[cfg(unibrow_gpu)]
    pub(super) fn texture_received(&self, seq: u64, marker: Option<[u8; 4]>) {
        self.received.set(seq);
        self.marker.set(marker);
    }

    #[cfg(unibrow_gpu)]
    pub(super) fn measuring(&self) -> bool {
        self.paints.borrow().pending.is_some()
    }

    #[cfg(unibrow_gpu)]
    pub(super) fn outstanding(&self) -> bool {
        self.paints.borrow().last < self.received.get()
    }

    pub(super) fn discard_pending(&self) {
        self.received.set(self.paints.borrow().last);
    }

    pub(super) fn buffered() -> Self {
        Self {
            buffered: true,
            ..Self::default()
        }
    }

    pub(super) fn next_frame(&self, view: &WebView) -> Option<rail_browser::Frame> {
        if self.buffered && self.paints.borrow().last < self.received.get() {
            return None;
        }
        let (seq, frame) = view.take_trial_paint()?;
        self.received.set(seq);
        Some(frame)
    }

    // Capture the sequence and BGRA marker belonging to this GPUI image.
    pub(super) fn snapshot(&self, img: &RenderImage) -> impl FnOnce() + use<> {
        let pixel = img.as_bytes(0).and_then(|b| b.get(..4)?.try_into().ok());
        #[cfg(unibrow_gpu)]
        let pixel = pixel.or(self.marker.get());
        let seq = self.received.get();
        let paints = self.paints.clone();
        move || paints.borrow_mut().draw(seq, pixel)
    }

    fn report(&self) -> Value {
        let p = self.paints.borrow();
        json!({"drawn": p.drawn, "missed": p.missed, "latency_us": p.latency_us})
    }
}

impl BrowserPane {
    fn probe_input(&mut self, step: usize, window: &mut Window, cx: &mut Context<Self>) -> Value {
        use gpui::EntityInputHandler;
        if crate::test_hooks::var("UNIBROW_INPUT_PROBE").as_deref() != Some("1") {
            return json!("disabled");
        }
        let demo = crate::test_hooks::var("UNIBROW_LOCAL_DEMO").as_deref() == Some("1");
        let step = if demo { step * 2 } else { step };
        let panes = if workload() { 3 } else { 2 };
        let i = step % panes;
        let cells = self.split_cells();
        if step >= 7204
            || (demo && self.demo_snapshot().is_none())
            || cells.len() != if demo { 3 } else { panes }
            || self.tabs.len() != cells.len()
            || cells[i].0 != i
            || self
                .tabs
                .iter()
                .take(panes)
                .zip(["video.html", "chart.html", "quote.html"])
                .any(|(t, file)| t.meter.is_none() || t.view.state().url != fixture(file))
        {
            return json!("invalid_target");
        }
        let cell = cells[i].1;
        let origin = self.geometry.get().bounds.unwrap().origin;
        let position = origin + gpui::point(px(cell.x + 48.), px(cell.y + 18.));
        let button = MouseButton::Left;
        self.on_mouse_down(
            &MouseDownEvent {
                button,
                position,
                click_count: 1,
                ..Default::default()
            },
            window,
            cx,
        );
        self.on_mouse_up(
            &MouseUpEvent {
                button,
                position,
                click_count: 1,
                ..Default::default()
            },
            window,
            cx,
        );
        if self.active != i {
            return json!("wrong_focus");
        }
        {
            let mut paints = self.tabs[i].meter.as_ref().unwrap().paints.borrow_mut();
            paints.pending = Some((Instant::now(), (step / panes + 1) as u16));
            paints.latency_us = None;
        }
        #[cfg(unibrow_gpu)]
        gpu::measure(&self.tabs[i].view);
        let text = [["a", "山"], ["b", "海"], ["b", "海"]][i][step / panes % 2];
        if text.is_ascii() {
            let keystroke = gpui::Keystroke {
                key: text.into(),
                key_char: Some(text.into()),
                ..Default::default()
            };
            self.on_key_down(
                &KeyDownEvent {
                    keystroke: keystroke.clone(),
                    is_held: false,
                },
                window,
                cx,
            );
            self.on_key_up(&KeyUpEvent { keystroke }, window, cx);
        } else {
            self.replace_and_mark_text_in_range(None, "x", None, window, cx);
            self.replace_text_in_range(None, text, window, cx);
        }
        if step % 30 == 3 {
            // Resize the split itself. The OS window remains compositor-managed.
            self.trial_inset = !self.trial_inset;
            cx.notify();
        }
        json!("sent")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn continuous_input_cannot_starve_resize() {
        let start = Instant::now();
        let mut guard = ResizeGuard {
            enabled: true,
            since: Some(start),
        };
        assert!(guard.defer(start + Duration::from_millis(10), 2.0));
        guard.input();
        assert!(!guard.defer(start + Duration::from_millis(42), 2.0));
        guard.input();
        assert!(!guard.defer(Instant::now(), 1.0));
        assert_eq!(guard.since, None);
    }

    fn packet(body: &str) -> Vec<u8> {
        let mut data = (body.len() as u16).to_be_bytes().to_vec();
        data.extend_from_slice(body.as_bytes());
        data
    }

    #[test]
    fn framed_protocol_limits_commands() {
        let valid = packet(r#"{"v":1,"id":9,"op":"split"}"#);
        assert!(matches!(
            read_request(valid.as_slice(), 0).unwrap().op,
            Op::Split
        ));
        assert!(read_request(valid.as_slice(), 9).is_err());
        assert!(read_request(&valid[..valid.len() - 1], 0).is_err());
        assert!(read_request(&[1, 1][..], 0).is_err());
        for bad in [
            r#"{"v":2,"id":1,"op":"sample"}"#,
            r#"{"v":1,"id":1,"op":"eval"}"#,
            r#"{"v":1,"id":1,"op":"split","url":"file:///"}"#,
        ] {
            assert!(read_request(packet(bad).as_slice(), 0).is_err());
        }
    }

    #[test]
    fn reply_is_one_big_endian_packet() {
        let mut bytes = vec![];
        reply(&mut bytes, 7, json!("waiting")).unwrap();
        assert_eq!(
            u16::from_be_bytes([bytes[0], bytes[1]]) as usize,
            bytes.len() - 2
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes[2..]).unwrap(),
            json!({"v":1,"id":7,"result":"waiting"})
        );
    }

    #[test]
    fn unrelated_frames_and_redraws_cannot_satisfy_an_input() {
        let mut paints = Paints {
            pending: Some((Instant::now(), 257)),
            ..Default::default()
        };
        paints.draw(11, None);
        paints.draw(11, Some([173, 1, 1, 255]));
        paints.draw(13, Some([173, 1, 0, 255]));
        assert!(paints.latency_us.is_none());
        paints.draw(14, Some([173, 1, 1, 255]));
        assert!(paints.latency_us.is_some());
        assert!(paints.pending.is_none());
        assert_eq!((paints.drawn, paints.missed), (3, 1));
    }
}
