//! Bounded samples from the foreground tab. Only this worker waits on FFmpeg.
use super::*;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::Receiver;

fn dimensions(frame: &RenderImage) -> (u32, u32) {
    let size = frame.size(0);
    (size.width.0 as u32, size.height.0 as u32)
}

// Chromium paints BGRA. Fit any later resizes inside the initial viewport.
fn pixels(frame: &RenderImage, (w, h): (u32, u32)) -> Result<std::borrow::Cow<'_, [u8]>, String> {
    let data = frame.as_bytes(0).ok_or("Studio needs a software paint.")?;
    let (sw, sh) = dimensions(frame);
    if (sw, sh) == (w, h) {
        return Ok(data.into());
    }
    let source = image::ImageBuffer::<image::Rgba<u8>, _>::from_raw(sw, sh, data).ok_or("Invalid video frame.")?;
    let scale = (w as f64 / sw as f64).min(h as f64 / sh as f64);
    let tw = ((sw as f64 * scale).round() as u32).clamp(1, w);
    let th = ((sh as f64 * scale).round() as u32).clamp(1, h);
    let scaled = image::imageops::resize(&source, tw, th, image::imageops::FilterType::Triangle);
    let mut out = image::RgbaImage::new(w, h);
    image::imageops::replace(&mut out, &scaled, ((w - tw) / 2).into(), ((h - th) / 2).into());
    Ok(out.into_raw().into())
}

pub(super) fn encode(dir: &Path, rx: Receiver<Sample>, timed: bool) -> Result<tempfile::NamedTempFile, String> {
    let (_, first, crop) = rx.recv().map_err(|_| "No page image to record.")?;
    let size @ (w, h) = dimensions(&first);
    if w < 2 || h < 2 {
        return Err("Page too small to record.".into());
    }
    let tmp = tempfile::Builder::new()
        .prefix(".studio-")
        .tempfile_in(dir)
        .map_err(|e| format!("Cannot create recording: {e}"))?;
    let filter = if let Some([x, y, width, height]) = crop {
        let even = |v: f64| (v as u32) & !1;
        format!(
            "crop={}:{}:{}:{},format=yuv420p",
            even(width * w as f64),
            even(height * h as f64),
            even(x * w as f64),
            even(y * h as f64)
        )
    } else {
        "pad=ceil(iw/2)*2:ceil(ih/2)*2,format=yuv420p".to_owned()
    };
    let mut child = Command::new("ffmpeg")
        .args([
            "-nostdin",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "bgra",
            "-s",
            &format!("{w}x{h}"),
            "-framerate",
            &FPS.to_string(),
            "-i",
            "pipe:0",
            "-an",
            "-vf",
            &filter,
            "-c:v",
            "libvpx",
            "-deadline",
            "realtime",
            "-cpu-used",
            "8",
            "-threads",
            "4",
            "-b:v",
            "2500k",
            "-crf",
            "12",
            "-f",
            "webm",
        ])
        .arg(tmp.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .map_err(|e| format!("Studio needs FFmpeg with libvpx: {e}"))?;
    let written = (|| -> Result<(), String> {
        let mut input = child.stdin.take().ok_or("No video input pipe.")?;
        let mut write = |data: &[u8]| input.write_all(data).map_err(|e| format!("Video encoder stopped: {e}"));
        let mut current = first;
        let mut slot = 0;
        let mut bytes = pixels(&current, size)?;
        // Fill gaps between samples so encoder backpressure doesn't speed up the video.
        for (next, frame, _) in rx {
            for _ in slot..next {
                write(&bytes)?;
            }
            slot = next;
            // A static page may produce the same image for many samples.
            if !Arc::ptr_eq(&current, &frame) {
                current = frame;
                bytes = pixels(&current, size)?;
            }
        }
        let end = if timed { slot + 1 } else { (slot + 1).max(FPS) };
        for _ in slot..end {
            write(&bytes)?;
        }
        Ok(())
    })();
    let status = child.wait().map_err(|e| e.to_string())?;
    written?;
    if !status.success() || tmp.as_file().metadata().map_err(|e| e.to_string())?.len() == 0 {
        return Err("Studio couldn't encode the video. Check FFmpeg, libvpx and available disk space.".into());
    }
    Ok(tmp)
}

pub(super) fn publish(mut tmp: tempfile::NamedTempFile, prefix: &str) -> Result<PathBuf, String> {
    let dir = tmp.path().parent().unwrap().to_owned();
    let name = rail_browser::workspace::stamped(prefix);
    for n in 1..=1000 {
        let file = if n == 1 {
            format!("{name}.webm")
        } else {
            format!("{name}-{n}.webm")
        };
        let dest = dir.join(file);
        match tmp.persist_noclobber(&dest) {
            Ok(_) => return Ok(dest),
            Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => tmp = e.file,
            Err(e) => return Err(format!("Could not save recording: {e}")),
        }
    }
    Err("No available video filename.".into())
}

#[test]
fn normal_frames_are_borrowed_and_resized_frames_are_letterboxed() {
    let rgba = image::RgbaImage::from_pixel(4, 2, image::Rgba([0, 0, 255, 255]));
    let frame = RenderImage::new(vec![image::Frame::new(rgba)]);
    assert!(matches!(pixels(&frame, (4, 2)).unwrap(), std::borrow::Cow::Borrowed(_)));
    let square = pixels(&frame, (4, 4)).unwrap();
    assert_eq!(square.len(), 64);
    assert_eq!(&square[0..16], &[0; 16]);
    assert_eq!(&square[16..20], &[0, 0, 255, 255]);
    assert_eq!(&square[48..], &[0; 16]);
}
