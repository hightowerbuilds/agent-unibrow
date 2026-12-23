//! Diagnostic-only off-screen view. The installed app never requests shared textures.
use super::{ViewState, WebView};
use cef::AcceleratedPaintInfo;
use serde_json::{Value, json};
use std::ffi::{CString, c_char, c_void};
use std::ptr::NonNull;
use std::time::{Duration, Instant};

unsafe extern "C" {
    fn probe_open(name: *const c_char) -> *mut c_void;
    fn probe_close(ptr: *mut c_void);
    fn probe_copy(
        ptr: *mut c_void,
        fd: i32,
        width: u32,
        height: u32,
        stride: u32,
        result: *mut u8,
    ) -> i32;
}

struct Capture(NonNull<c_void>);

impl Capture {
    fn open(name: String) -> Result<Self, String> {
        let name = CString::new(name).map_err(|_| "invalid adapter name")?;
        // SAFETY: probe_open consumes the string during the call and returns a unique object.
        NonNull::new(unsafe { probe_open(name.as_ptr()) })
            .map(Self)
            .ok_or_else(|| "adapter setup failed".into())
    }

    fn copy(&mut self, info: &AcceleratedPaintInfo) -> Result<[u8; 8], String> {
        let size = &info.extra.coded_size;
        let p = &info.planes[0];
        if info.format != cef::ColorType::BGRA_8888
            || info.plane_count != 1
            || info.modifier != 0
            || !linear_plane(size.width, size.height, p.offset, p.stride, p.size)
        {
            return Err("unsupported CEF layout for linear BGRA test".into());
        }
        let mut pixels = [0u8; 8];
        // SAFETY: the source is borrowed only for this callback. The synchronous
        // copy duplicates the fd and writes exactly eight bytes on success.
        let ok = unsafe {
            probe_copy(
                self.0.as_ptr(),
                p.fd,
                size.width as u32,
                size.height as u32,
                p.stride,
                pixels.as_mut_ptr(),
            )
        };
        if ok != 1 {
            return Err("import or copy failed".into());
        }
        Ok(pixels)
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        // SAFETY: the unique object has no asynchronous work outstanding.
        unsafe { probe_close(self.0.as_ptr()) }
    }
}

pub(crate) fn linear_plane(w: i32, h: i32, offset: u64, stride: u32, bytes: u64) -> bool {
    (1..=4096).contains(&w)
        && (1..=4096).contains(&h)
        && offset == 0
        && stride >= w as u32 * 4
        && stride <= 65536
        && stride % 4 == 0
        && bytes >= u64::from(stride) * h as u64
}

fn colors(pair: [u8; 8]) -> u8 {
    match pair {
        [0, 0, 255, 255, 255, 0, 0, 255] => 1, // red and blue
        [0, 0, 255, 255, 0, 128, 0, 255] => 2, // red and CSS green
        _ => 0,                                // initial blank frame or a failed pixel check
    }
}

#[derive(Default)]
pub(crate) struct Probe {
    frames: u64,
    invalid: u64,
    size: (i32, i32),
    layout: Value,
    capture: Option<Capture>,
    last_pair: [u8; 8],
    failed: Option<String>,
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
        // No borrowed image or descriptor survives this callback.
        if self.failed.is_none()
            && let Some(capture) = self.capture.as_mut()
        {
            match capture.copy(info) {
                Ok(pair) => self.last_pair = pair,
                Err(error) => self.failed = Some(error),
            }
        }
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
    let mut seen = 0;
    let mut checked = 0;
    let mut software_colors = 0;
    let mut cpu = 0;
    let mut gpu = 0;
    let mut last = initial;
    loop {
        super::pump();
        if let Some(frame) = view.take_frame()
            && (frame.width, frame.height) == (size.0 as u32, size.1 as u32)
        {
            let sample = |x: usize, y: usize| (y * frame.width as usize + x) * 4;
            let a = sample(frame.width as usize / 4, frame.height as usize / 4);
            let b = sample(frame.width as usize * 3 / 4, frame.height as usize * 3 / 4);
            let mut pair = [0; 8];
            pair[..4].copy_from_slice(&frame.bgra[a..a + 4]);
            pair[4..].copy_from_slice(&frame.bgra[b..b + 4]);
            software_colors |= colors(pair);
            cpu += 1;
        }
        {
            let state = view.state();
            if let Some(p) = &state.gpu_probe {
                if p.frames > last && p.size == size {
                    gpu += 1;
                    if p.capture.is_some() {
                        let mask = colors(p.last_pair);
                        if mask == 0 && seen != 0 {
                            return Err("incorrect pixels after first verified copy".into());
                        }
                        seen |= mask;
                        if mask != 0 {
                            checked += 1;
                        }
                    }
                }
                last = p.frames;
            }
            let copying = state
                .gpu_probe
                .as_ref()
                .is_some_and(|p| p.capture.is_some());
            let failure = state.gpu_probe.as_ref().and_then(|p| p.failed.as_ref());
            let enough = if copying {
                checked >= 5 && seen == 3
            } else {
                gpu >= 5
            };
            let control_done = cpu >= 5 && (shared || software_colors == 3);
            if enough
                || control_done
                || failure.is_some()
                || start.elapsed() > Duration::from_secs(6)
            {
                let invalid = state.gpu_probe.as_ref().map_or(0, |p| p.invalid);
                println!(
                    "{}",
                    json!({
                        "requested":if shared {"shared"} else {"software"},
                        "expected_size":size,
                        "accelerated":gpu,
                        "software":cpu,
                        "invalid":invalid,
                        "checked_copies":checked,
                        "both_colors":if !shared {Some(software_colors==3)} else {copying.then_some(seen==3)},
                        "layout":state.gpu_probe.as_ref().map(|p| &p.layout)
                    })
                );
                if let Some(error) = failure {
                    return Err(error.clone());
                }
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
                if (!shared && software_colors != 3) || (copying && seen != 3) {
                    return Err("missing expected color transition".into());
                }
                if copying && checked < 5 {
                    return Err("not enough verified GPU copies".into());
                }
                return Ok(());
            }
        }
        std::thread::sleep(Duration::from_millis(3));
    }
}

fn exercise(shared: bool) -> Result<(), String> {
    let gpu_probe = if shared {
        let capture = std::env::var("UNIBROW_PROBE_COPY")
            .ok()
            .map(Capture::open)
            .transpose()?;
        Some(Probe {
            capture,
            ..Probe::default()
        })
    } else {
        None
    };
    let view = WebView::open_view(ViewState {
        width: 1280,
        height: 720,
        scale: 1.0,
        url: PAGE.to_owned(),
        gpu_probe,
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn linear_bgra_allows_padding_and_rejects_invalid_extents() {
        assert!(linear_plane(800, 600, 0, 3328, 1996800));
        for (w, h, offset, stride, bytes) in [
            (0, 600, 0, 3328, 1996800),
            (800, -1, 0, 3328, 1996800),
            (800, 600, 1, 3328, 1996800),
            (800, 600, 0, 3196, 1996800),
            (800, 600, 0, 3328, 1996799),
            (800, 600, 0, 3329, 3000000),
            (i32::MAX, 600, 0, u32::MAX, u64::MAX),
        ] {
            assert!(!linear_plane(w, h, offset, stride, bytes));
        }
    }

    #[test]
    fn pixel_check_requires_opaque_bgra_channels() {
        assert_eq!(colors([0, 0, 255, 255, 255, 0, 0, 255]), 1);
        assert_eq!(colors([0, 0, 255, 255, 0, 128, 0, 255]), 2);
        assert_eq!(colors([255, 0, 0, 255, 0, 0, 255, 255]), 0);
        assert_eq!(colors([0, 0, 255, 0, 255, 0, 0, 255]), 0);
    }
}
