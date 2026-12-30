//! Assemble an ordered local edit from Studio recordings. Captions are text
//! files, never interpolated into an FFmpeg expression or a shell command.
use crate::garble::{self, command, duration, publish, run, scratch};
use futures::future::BoxFuture;
use rail_browser::workspace::{Folder, stamped};
use router::{Tool, ToolContext, ToolOutput, ToolResult};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
};

pub const TOOL: &str = "studio_report";
static JOB: Mutex<()> = Mutex::new(());
pub struct Report;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Cut {
    recording: String,
    #[serde(default)]
    start: f64,
    seconds: f64,
    caption: String,
}

fn parse(mut input: Value) -> Result<Vec<Cut>, String> {
    router::args::check_keys(&input, &["cuts"])?;
    let cuts: Vec<Cut> = serde_json::from_value(input["cuts"].take())
        .map_err(|_| "Supply recording, optional start, seconds and caption for each cut.")?;
    if !(1..=20).contains(&cuts.len()) || cuts.iter().map(|c| c.seconds).sum::<f64>() > 300.0 {
        return Err("Use 1–20 cuts totaling at most five minutes.".into());
    }
    for c in &cuts {
        if !(0.0..=3600.0).contains(&c.start)
            || !(0.5..=60.0).contains(&c.seconds)
            || c.caption.trim().is_empty()
            || c.caption.chars().count() > 60
            || c.caption.chars().any(char::is_control)
        {
            return Err(
                "Each cut needs a nonnegative start, 0.5–60 seconds and a single-line caption of 1–60 characters.".into(),
            );
        }
    }
    Ok(cuts)
}

// YouTube IDs can themselves have dashes. The trim offset is clip-relative.
fn source(cut: &Cut) -> String {
    if let Some(rest) = cut.recording.strip_prefix("YT-")
        && let Some((id, tail)) = rest.split_at_checked(11)
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        && let Some((stamp, _)) = tail.strip_prefix('-').and_then(|s| s.split_once("s-"))
        && let Ok(start) = stamp.parse::<u32>()
    {
        return format!(
            "YouTube   /   youtu.be/{id}?t={}s",
            start.saturating_add(cut.start.floor() as u32)
        );
    }
    format!(
        "Studio   /   {}   /   +{:.1}s",
        cut.recording.trim_end_matches(".webm").chars().take(55).collect::<String>(),
        cut.start
    )
}

fn render(dir: &Path, inputs: &[(Cut, PathBuf)]) -> Result<PathBuf, String> {
    let tmp = scratch(dir)?;
    let work = tmp.path();
    let mut playlist = String::new();
    // Encode one cut at a time to bound memory even with many large sources.
    for (i, (cut, file)) in inputs.iter().enumerate() {
        let measured = duration(file)?;
        if cut.start + cut.seconds > measured + 0.001 {
            return Err(format!(
                "Cut {} exceeds {} ({measured:.3}s). Shorten it.",
                i + 1,
                cut.recording
            ));
        }
        let frames = (cut.seconds * 12.).round() as u32;
        let name = format!("part{i}.webm");
        fs::write(work.join("caption.txt"), &cut.caption).map_err(|e| e.to_string())?;
        fs::write(work.join("source.txt"), format!("{:02}   /   {}", i + 1, source(cut))).map_err(|e| e.to_string())?;
        let mut cmd = command("ffmpeg");
        cmd.current_dir(work)
            .args([
                "-nostdin",
                "-v",
                "error",
                "-ss",
                &cut.start.to_string(),
                "-f",
                "matroska",
                "-i",
            ])
            .arg(file)
            .args([
                "-map",
                "0:v:0",
                "-an",
                "-map_metadata",
                "-1",
                "-vf",
                concat!(
                    "setpts=PTS-STARTPTS,fps=12,scale=1280:600:force_original_aspect_ratio=decrease:force_divisible_by=2,",
                    "setsar=1,pad=1280:720:(ow-iw)/2:(600-ih)/2:color=0x101010,",
                    "drawbox=x=32:y=619:w=4:h=80:c=0x68e7ac:t=fill,",
                    "drawtext=textfile=caption.txt:expansion=none:font=Sans:fontsize=20:fontcolor=0xf2f2f2:x=56:y=628,",
                    "drawtext=textfile=source.txt:expansion=none:font=Sans:fontsize=18:fontcolor=0xa9b1bc:x=56:y=669,",
                    "format=yuv420p,tpad=stop_mode=clone:stop_duration=0.2"
                ),
                "-frames:v",
                &frames.to_string(),
                "-c:v",
                "libvpx",
                "-deadline",
                "realtime",
                "-cpu-used",
                "6",
                "-threads",
                "4",
                "-b:v",
                "2500k",
                "-crf",
                "12",
                &name,
            ]);
        run(cmd, "Rendering a Studio cut")?;
        let actual = duration(&work.join(&name))?;
        if (actual - frames as f64 / 12.).abs() > 0.05 {
            return Err(format!("Incomplete cut {}. Check the selected range.", i + 1));
        }
        playlist.push_str(&format!("file '{name}'\n"));
    }
    fs::write(work.join("cuts.txt"), playlist).map_err(|e| e.to_string())?;
    let mut join = command("ffmpeg");
    join.current_dir(work).args([
        "-nostdin",
        "-v",
        "error",
        "-f",
        "concat",
        "-safe",
        "1",
        "-i",
        "cuts.txt",
        "-c",
        "copy",
        "report.webm",
    ]);
    run(join, "Joining Studio cuts")?;
    let output = work.join("report.webm");
    let expected = inputs.iter().map(|(cut, _)| (cut.seconds * 12.).round() / 12.).sum::<f64>();
    if (duration(&output)? - expected).abs() > 0.1 {
        return Err("Report duration does not match the edit.".into());
    }
    let dest = dir.join(format!("{}.webm", stamped("Report")));
    publish(&output, &dest)?;
    Ok(dest)
}

impl Tool for Report {
    fn name(&self) -> &str {
        TOOL
    }
    fn description(&self) -> &str {
        "Join and trim studio_clip or Studio recordings in order (300s total). Write original captions. YouTube source timestamps are automatic. Opens a new silent 720p WebM. For narration call studio_narrate on the returned filename."
    }
    fn input_schema(&self) -> Value {
        json!({"type":"object","properties":{"cuts":{"type":"array","minItems":1,"maxItems":20,"items":{"type":"object","properties":{
            "recording":{"type":"string","description":"Studio .webm filename only"},
            "start":{"type":"number","minimum":0,"description":"Seconds into this local clip, default 0"},
            "seconds":{"type":"number","minimum":0.5,"maximum":60},
            "caption":{"type":"string","minLength":1,"maxLength":60}
        },"required":["recording","seconds","caption"],"additionalProperties":false}}},"required":["cuts"],"additionalProperties":false})
    }
    fn effect(&self) -> router::Effect {
        router::Effect::Stage
    }
    fn call(&self, _: Value) -> BoxFuture<'static, ToolResult> {
        Box::pin(async { Err("Review the Studio edit first.".into()) })
    }
    fn call_with(&self, input: Value, ctx: ToolContext) -> BoxFuture<'static, ToolResult> {
        Box::pin(async move {
            let cuts = parse(input)?;
            let mut list = Vec::new();
            let mut review = String::from("Save a new silent, captioned video locally and open it in a tab.\n");
            for cut in cuts {
                let file = garble::recording(&cut.recording)?;
                review.push_str(&format!(
                    "\n{} · {:.2}–{:.2}s\n{}\n",
                    cut.recording,
                    cut.start,
                    cut.start + cut.seconds,
                    cut.caption
                ));
                list.push((cut, file));
            }
            let approved = ctx
                .approver
                .approve_request(router::ApprovalRequest {
                    tool: TOOL,
                    kind: router::kind::ONCE,
                    description: format!("Make a Studio report from {} cuts?", list.len()),
                    reason: review,
                    counterparties: vec![],
                    image: None,
                    purchase: None,
                })
                .await;
            if !approved || !ctx.approver.dispatch() {
                return Err("Report cancelled.".into());
            }
            let path = tokio::task::spawn_blocking(move || {
                let _job = JOB.try_lock().map_err(|_| "A Studio report is already rendering.")?;
                for (cut, _) in &list {
                    garble::recording(&cut.recording)?;
                }
                render(&Folder::Videos.dir(), &list)
            })
            .await
            .map_err(|e| e.to_string())??;
            let file = path.file_name().unwrap().to_string_lossy().into_owned();
            let mut result = ToolOutput::text(file.clone(), format!("Saved {file}"));
            result.verification = Some(router::Verification::Confirmed("Saved the edited report in Studio.".into()));
            Ok(result)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn timeline_validation_and_attribution() {
        let cut =
            json!({"recording":"YT-a-B_1234567-86s-2026-12-29.webm", "start":2.2,"seconds":3,"caption":"A 50% change"});
        let cuts = parse(json!({"cuts":[cut]})).unwrap();
        assert_eq!(source(&cuts[0]), "YouTube   /   youtu.be/a-B_1234567?t=88s");
        for (key, value) in [
            ("seconds", json!(0)),
            ("seconds", json!(61)),
            ("start", json!(-1)),
            ("caption", json!("x\ny")),
            ("filter", json!("x")),
        ] {
            let mut bad = cut.clone();
            bad[key] = value;
            assert!(parse(json!({"cuts":[bad]})).is_err());
        }
        assert!(parse(json!({"cuts":[]})).is_err());
        assert!(parse(json!({"cuts":vec![cut;21]})).is_err());
    }

    #[test]
    fn render_reordered_cuts_with_different_sizes_and_literal_text() {
        if std::process::Command::new("ffmpeg").arg("-version").output().is_err() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let mut inputs = Vec::new();
        for (color, size) in [("red", "240x160"), ("blue", "160x240")] {
            let mut cmd = command("ffmpeg");
            let file = dir.path().join(format!("{color}.webm"));
            cmd.args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                &format!("color={color}:s={size}:r=12:d=2"),
                "-c:v",
                "libvpx",
            ])
            .arg(&file);
            run(cmd, "fixture").unwrap();
            inputs.push((
                Cut {
                    recording: format!("{color}.webm"),
                    start: 0.5,
                    seconds: 1.0,
                    caption: "Literal %{n} : a 'quote', [test]".into(),
                },
                file,
            ));
        }
        inputs.reverse();
        let output = render(dir.path(), &inputs).unwrap();
        assert!((duration(&output).unwrap() - 2.0).abs() < 0.01);
        for (at, channel) in [("0.3", 2), ("1.5", 0)] {
            let rgb = command("ffmpeg")
                .args(["-v", "error", "-ss", at, "-i"])
                .arg(&output)
                .args([
                    "-frames:v",
                    "1",
                    "-vf",
                    "crop=2:2:640:300",
                    "-f",
                    "rawvideo",
                    "-pix_fmt",
                    "rgb24",
                    "pipe:1",
                ])
                .output()
                .unwrap();
            assert!(rgb.status.success() && rgb.stdout[channel] > 200);
        }
        inputs[0].0.start = 1.5;
        assert!(render(dir.path(), &inputs).unwrap_err().contains("exceeds"));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 3);
    }
}
