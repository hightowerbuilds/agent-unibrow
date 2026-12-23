//! Diagnostic-only off-screen view. The installed app never requests shared textures.
use super::{ViewState, WebView};
use cef::AcceleratedPaintInfo;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(crate) struct Probe {
    frames: u64,
    invalid: u64,
    size: (i32, i32),
    layout: Value,
}

impl Probe {
    pub(crate) fn observe(&mut self, info: Option<&AcceleratedPaintInfo>) {
        let Some(info) = info else {
            self.invalid += 1;
            return;
        };
        let size = &info.extra.coded_size;
        if !(1..=4).contains(&info.plane_count) || size.width <= 0 || size.height <= 0 {
            self.invalid += 1;
            return;
        }
        let planes = &info.planes[..info.plane_count as usize];
        if planes.iter().any(|p| p.fd < 0 || p.stride == 0) {
            self.invalid += 1;
            return;
        }
        // Only metadata survives this callback. CEF may reuse the buffer immediately.
        self.frames += 1;
        self.size = (size.width, size.height);
        self.layout = json!({
            "format": format!("{:?}", info.format),
            "modifier": format!("{:#018x}", info.modifier),
            "size": self.size,
            "planes": planes.iter().map(|p| json!({"stride":p.stride,"offset":p.offset,"bytes":p.size})).collect::<Vec<_>>()
        });
    }
}

const PAGE: &str = "data:text/html,<body style='margin:0;background:green'><div style='width:50vw;height:100vh;background:red'></div><script>let n=0;setInterval(()=>document.body.style.background=++n&1?'blue':'green',50)</script>";

fn sample(view: &WebView, size: (i32, i32), shared: bool) -> Result<(), String> {
    let start = Instant::now();
    let initial = view.state().gpu_probe.as_ref().map_or(0, |p| p.frames);
    let mut cpu = 0;
    let mut gpu = 0;
    let mut last = initial;
    loop {
        super::pump();
        if let Some(frame) = view.take_frame()
            && (frame.width, frame.height) == (size.0 as u32, size.1 as u32)
        {
            cpu += 1;
        }
        {
            let state = view.state();
            if let Some(p) = &state.gpu_probe {
                if p.frames > last && p.size == size {
                    gpu += 1;
                }
                last = p.frames;
            }
            if gpu >= 5 || cpu >= 5 || start.elapsed() > Duration::from_secs(6) {
                let invalid = state.gpu_probe.as_ref().map_or(0, |p| p.invalid);
                println!(
                    "{}",
                    json!({"requested":if shared {"shared"} else {"software"},
                    "expected_size":size,"accelerated":gpu,"software":cpu,"invalid":invalid,
                    "layout":state.gpu_probe.as_ref().map(|p| &p.layout)})
                );
                if invalid > 0 {
                    return Err("invalid accelerated paint metadata".into());
                }
                if shared && gpu < 5 {
                    return Err(if cpu >= 5 {
                        "software callbacks only"
                    } else {
                        "accelerated paint timeout"
                    }
                    .into());
                }
                if !shared && cpu < 5 {
                    return Err("software control timed out".into());
                }
                return Ok(());
            }
        }
        std::thread::sleep(Duration::from_millis(3));
    }
}

fn exercise(shared: bool) -> Result<(), String> {
    let view = WebView::open_view(ViewState {
        width: 1280,
        height: 720,
        scale: 1.0,
        url: PAGE.to_owned(),
        gpu_probe: shared.then(Probe::default),
        ..Default::default()
    })?;
    sample(&view, (1280, 720), shared)?;
    view.resize(800, 600, 1.0);
    sample(&view, (800, 600), shared)
}

pub fn run() -> Result<(), String> {
    if !router::instance::test() {
        return Err("use scripts/gpu-probe with a disposable profile".into());
    }
    super::initialize()?;
    let result = exercise(false).and_then(|_| exercise(true));
    // Pump the asynchronous close request before tearing down the CEF process.
    for _ in 0..50 {
        super::pump();
        std::thread::sleep(Duration::from_millis(4));
    }
    super::shutdown();
    result
}
