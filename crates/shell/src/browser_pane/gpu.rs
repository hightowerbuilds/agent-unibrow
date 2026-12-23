//! Opt-in local fixtures only. Renderer handles and pixel data never enter the Port.
use super::*;
use gpui::ExternalTexture;
use rail_browser::texture::{self, Pool, Sink, Source};

#[derive(Default)]
struct Layer {
    pool: Pool<ExternalTexture>,
    latest: Option<Arc<RenderImage>>,
}

#[derive(Default)]
struct Surface {
    page: Layer,
    popup: Layer,
    marker: Option<[u8; 4]>,
    previous: Option<(Arc<RenderImage>, u64, Option<[u8; 4]>)>,
    sequence: u64,
    latest_sequence: u64,
    started: Option<Instant>,
    sampling: bool,
    probes: u32,
    copied: u64,
    busy: u64,
    micros: u64,
    slowest: u64,
    fault: Option<String>,
    failed: Option<&'static str>,
}

fn mode() -> Option<String> {
    if crate::test_hooks::var("UNIBROW_BEAM_TRIAL").as_deref() != Some("1") {
        return None;
    }
    crate::test_hooks::var("UNIBROW_TEXTURE_TRIAL").filter(|m| m == "gpu" || m == "synthetic")
}

pub(super) fn create(url: &str, w: i32, h: i32, scale: f32) -> Result<WebView, String> {
    let Some(mode) = mode() else {
        return WebView::create(url, w, h, scale);
    };
    let fault = crate::test_hooks::var("UNIBROW_TEXTURE_FAULT");
    if !ExternalTexture::supported() || fault.as_deref() == Some("device") {
        eprintln!("Texture trial unavailable on selected adapter");
        return WebView::create(url, w, h, scale);
    }
    let sink = Surface {
        started: Some(Instant::now()),
        fault: if mode == "synthetic" {
            Some(mode)
        } else {
            fault
        },
        ..Default::default()
    };
    WebView::create_textured(url, w, h, scale, Box::new(sink))
}

impl Sink for Surface {
    fn invalidate(&mut self, popup: bool) {
        self.popup.latest = None;
        if !popup {
            self.page.latest = None;
            self.previous = None;
            self.marker = None;
        }
    }

    fn submit(&mut self, source: Result<Source<'_>, &'static str>, popup: bool) {
        if self.failed.is_some() {
            return;
        }
        let start = Instant::now();
        if !popup {
            self.sequence += 1;
        }
        let result = self.upload(source, popup);
        let elapsed = start.elapsed().as_micros() as u64;
        self.micros += elapsed;
        self.slowest = self.slowest.max(elapsed);
        match result {
            Err(reason) => {
                self.failed = Some(reason);
                self.invalidate(false);
                eprintln!("Texture trial disabled ({reason})");
            }
            Ok(true) => self.copied += 1,
            Ok(false) => self.busy += 1,
        }
    }
}

impl Surface {
    fn upload(
        &mut self,
        source: Result<Source<'_>, &'static str>,
        popup: bool,
    ) -> Result<bool, &'static str> {
        let source = source?;
        let size = source.size;
        let synthetic = match self.fault.as_deref() {
            Some("layout") => return Err("layout"),
            Some("missing") => return Ok(false),
            Some("lost") if self.probes >= 2 => return Err("lost"),
            Some("synthetic") => true,
            _ => false,
        };
        let layer = if popup {
            &mut self.popup
        } else {
            &mut self.page
        };
        let mut marker = [0; 4];
        let sample = self.sampling && !popup;
        let texture = layer.pool.publish(
            size,
            || ExternalTexture::new(size.0, size.1),
            |image| {
                // SAFETY: Pool grants exclusive access, the dimensions match, and Blade holds
                // the queue lock until render_copy signals completion and restores GENERAL.
                unsafe {
                    image.write(|p, d, q, f, i| {
                        texture::copy(
                            (!synthetic).then_some(source),
                            size,
                            (p, d, q, f, i),
                            sample.then_some(&mut marker),
                        )
                    })
                }
            },
        )?;
        let Some(texture) = texture else {
            return Ok(false);
        };
        let old = layer.latest.replace(Arc::new(texture.image()));
        if !popup {
            self.previous = old.map(|image| (image, self.latest_sequence, self.marker));
            self.latest_sequence = self.sequence;
            self.marker = sample.then_some(marker);
        }
        Ok(true)
    }
}

pub(super) fn take(view: &WebView, meter: Option<&beam::Meter>) -> Option<Arc<RenderImage>> {
    if meter.is_some_and(beam::Meter::outstanding) {
        return None;
    }
    view.with_sink::<Surface, _>(|s| {
        let (image, seq, marker) =
            if let Some(previous) = s.previous.take().filter(|_| meter.is_some()) {
                previous
            } else {
                (s.page.latest.take()?, s.latest_sequence, s.marker)
            };
        if let Some(meter) = meter {
            meter.texture_received(seq, marker);
            s.sampling = meter.measuring();
        }
        Some(image)
    })?
}

pub(super) fn pending(view: &WebView) -> bool {
    view.with_sink::<Surface, _>(|s| s.page.latest.is_some())
        .unwrap_or(false)
}

pub(super) fn synthetic() -> bool {
    mode().as_deref() == Some("synthetic")
}

pub(super) fn measure(view: &WebView) {
    view.with_sink::<Surface, _>(|s| {
        s.probes += 1;
        s.sampling = true;
    });
}

pub(super) fn popup(view: &WebView) -> Option<(f32, f32, Arc<RenderImage>)> {
    let (x, y) = {
        let st = view.state();
        let p = st.popup.as_ref()?;
        (p.x, p.y)
    };
    let image = view.with_sink::<Surface, _>(|s| s.popup.latest.take())??;
    Some((x as f32, y as f32, image))
}

pub(super) fn failed(view: &WebView) -> bool {
    mode().is_some()
        && view
            .with_sink::<Surface, _>(|s| {
                s.failed.is_some()
                    || (s.copied == 0 && s.started.is_some_and(|t| t.elapsed().as_secs() >= 3))
            })
            .unwrap_or(true)
}

pub(super) fn stats(view: &WebView) -> serde_json::Value {
    view.with_sink::<Surface, _>(|s| {
        serde_json::json!({
            "copies":s.copied, "busy":s.busy, "callback_us":s.micros, "max_us":s.slowest,
            "descriptors":std::fs::read_dir("/proc/self/fd").ok().map(|dir|dir.count())
        })
    })
    .unwrap_or_default()
}
