//! Local Garble plug-in. A private scratch project keeps each script and its
//! intermediate takes out of Garble's project list. Only the audition and
//! finished video survive a successful render.
use futures::future::BoxFuture;
use rail_browser::workspace::{Folder, stamped};
use router::{Tool, ToolContext, ToolOutput, ToolResult};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Mutex,
};

const SAMPLE: &str = "Welcome to Unibrow Studio. Let's walk through this page together and see how it works.";
pub const TOOL: &str = "studio_narrate";
static JOB: Mutex<()> = Mutex::new(());
type Result<T> = std::result::Result<T, String>;

fn voices() -> PathBuf {
    rail_browser::data_dir().join("studio-voices")
}

fn valid_name(name: &str) -> bool {
    (1..=40).contains(&name.chars().count())
        && name.chars().all(|c| c.is_alphanumeric() || " -_'".contains(c))
        && name.chars().any(char::is_alphanumeric)
        && name.trim() == name
}

pub fn sample(name: &str) -> Result<PathBuf> {
    let file = voices().join(format!("{name}.wav"));
    if valid_name(name) && plain_file(&file) {
        Ok(file)
    } else {
        Err("Create or select a Garble voice in Studio first.".into())
    }
}

fn plain_file(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|m| m.is_file() && m.len() > 0)
}

pub fn selected() -> Option<String> {
    fs::read_to_string(voices().join("selected"))
        .ok()
        .filter(|s| sample(s).is_ok())
}

pub fn select(name: &str) -> Result<()> {
    sample(name)?;
    router::save::write_atomic(&voices().join("selected"), name).map_err(|e| e.to_string())
}

pub fn list() -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(voices())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let stem = name.strip_suffix(".wav")?;
            sample(stem).ok().map(|_| stem.to_owned())
        })
        .collect();
    names.sort();
    names
}

// Keep scripts, intermediate audio and published media private to this user.
// The scratch directory shares a filesystem with the output for atomic publication.
pub(crate) fn scratch(dir: &Path) -> Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    builder.prefix(".garble-").tempdir_in(dir).map_err(|e| e.to_string())
}

pub(crate) fn publish(source: &Path, dest: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(source, fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())?;
    }
    fs::hard_link(source, dest).map_err(|e| format!("Saving media: {e}"))
}

fn executable() -> PathBuf {
    if let Some(home) = dirs::home_dir() {
        for file in ["Apps/Garble/garble", ".local/bin/garble"] {
            let path = home.join(file);
            if path.is_file() {
                return path;
            }
        }
    }
    "garble".into()
}

pub(crate) fn run(mut cmd: Command, stage: &str) -> Result<()> {
    let result = cmd.stdin(Stdio::null()).output().map_err(|e| format!("{stage}: {e}"))?;
    if !result.status.success() {
        let stderr = String::from_utf8_lossy(&result.stderr);
        let msg = stderr.lines().next().unwrap_or("Check the engine and available GPU memory.");
        return Err(format!("{stage} failed. {}", msg.chars().take(180).collect::<String>()));
    }
    Ok(())
}

pub(crate) fn command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut cmd = Command::new("timeout");
    cmd.args(["-k", "10s", "10m"]).arg(program);
    cmd
}

fn script(text: &str) -> Result<String> {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() > 1600
        || !text.chars().any(char::is_alphanumeric)
        || text.chars().any(char::is_control)
        || text.starts_with('(')
        || text.contains("%%")
        || text.contains("<!--")
        || text.to_ascii_lowercase().contains("[pause")
    {
        return Err("Use plain narration of 1–1,600 characters without Garble markup.".into());
    }
    Ok(text)
}

enum Source<'a> {
    Design(&'a str),
    Voice(&'a Path),
}

fn synth(folder: &Path, source: Source<'_>, text: &str) -> Result<PathBuf> {
    let project = folder.join("project");
    let exe = executable();
    let mut new = command(&exe);
    new.arg("new").arg(&project).arg("Studio");
    run(new, "Starting Garble")?;
    let manifest = project.join("garble.json");
    let mut data: Value = serde_json::from_slice(&fs::read(&manifest).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let narrator = data["cast"]
        .as_array_mut()
        .and_then(|cast| cast.iter_mut().find(|c| c["name"] == "Narrator"))
        .ok_or("Garble did not create a narrator.")?;
    match source {
        Source::Design(description) => {
            narrator["description"] = json!(description);
        }
        Source::Voice(wav) => {
            fs::copy(wav, project.join("voices/studio.wav")).map_err(|e| e.to_string())?;
            narrator["description"] = json!("");
            narrator["voice_sample"] = json!("voices/studio.wav");
            narrator["voice_transcript"] = json!(SAMPLE);
        }
    }
    router::save::write_atomic(&manifest, data.to_string()).map_err(|e| e.to_string())?;
    let scene = project.join("story/01 Opening.md");
    if !plain_file(&scene) {
        return Err("Unsupported Garble project format.".into());
    }
    router::save::write_atomic(&scene, format!("Narrator: {text}\n")).map_err(|e| e.to_string())?;
    let mut render = command(&exe);
    render.arg("render").arg(&project);
    run(render, "Garble speech synthesis")?;
    let wav = folder.join("speech.wav");
    let mut export = command(&exe);
    export.arg("export").arg(&project).arg(&wav);
    run(export, "Garble audio export")?;
    if !plain_file(&wav) {
        return Err("Garble returned no speech.".into());
    }
    Ok(wav)
}

pub fn create(name: &str, description: &str) -> Result<PathBuf> {
    let _job = JOB.try_lock().map_err(|_| "Garble is busy. Wait for the current render.")?;
    if !valid_name(name) {
        return Err("Give your voice a name using up to 40 letters, numbers, spaces, hyphens or underscores.".into());
    }
    if description.trim().is_empty()
        || description.chars().any(char::is_control)
        || description.chars().count() > 240
        || description.contains(['(', ')'])
    {
        return Err("Describe a voice in up to 240 characters without parentheses.".into());
    }
    let dest = voices().join(format!("{name}.wav"));
    if dest.exists() {
        return Err("That voice already exists. Choose another name.".into());
    }
    fs::create_dir_all(voices()).map_err(|e| e.to_string())?;
    let tmp = scratch(&voices())?;
    let wav = synth(tmp.path(), Source::Design(description), SAMPLE)?;
    publish(&wav, &dest)?;
    select(name)?;
    Ok(dest)
}

pub fn recording(file: &str) -> Result<PathBuf> {
    let path = Path::new(file);
    if file.starts_with('.')
        || !file.chars().all(|c| c.is_alphanumeric() || " ._-'".contains(c))
        || path.extension().and_then(|s| s.to_str()) != Some("webm")
    {
        return Err(
            "Choose a Studio .webm filename using letters, numbers, spaces, dots, apostrophes, underscores or hyphens.".into(),
        );
    }
    let path = Folder::Videos.dir().join(file);
    if !plain_file(&path) {
        return Err("Recording missing. Refresh Studio.".into());
    }
    Ok(path)
}

pub(crate) fn duration(path: &Path) -> Result<f64> {
    let format = if path.extension().is_some_and(|s| s == "webm") {
        "matroska"
    } else {
        "wav"
    };
    let out = command("ffprobe")
        .args([
            "-v",
            "error",
            "-f",
            format,
            "-show_entries",
            "format=duration",
            "-of",
            "csv=p=0",
        ])
        .arg(path)
        .output()
        .map_err(|e| format!("ffprobe: {e}"))?;
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|n| out.status.success() && n.is_finite() && *n > 0.0 && *n < 3600.)
        .ok_or("Cannot measure clip duration.".into())
}

pub fn narrate(file: &str, name: &str, text: &str) -> Result<PathBuf> {
    let _job = JOB.try_lock().map_err(|_| "Garble is busy. Wait for the current render.")?;
    let video = recording(file)?;
    let voice = sample(name)?;
    let dir = Folder::Videos.dir();
    let tmp = scratch(&dir)?;
    let seconds = duration(&video)?;
    let wav = synth(tmp.path(), Source::Voice(&voice), &script(text)?)?;
    let extra = duration(&wav)? - seconds;
    let output = tmp.path().join("mix.webm");
    let mut mux = command("ffmpeg");
    mux.args(["-v", "error", "-nostdin", "-f", "matroska", "-i"])
        .arg(video)
        .arg("-i")
        .arg(wav)
        .args(["-map", "0:v:0", "-map", "1:a:0"]);
    if extra > 0. {
        mux.args([
            "-vf",
            &format!("tpad=stop_mode=clone:stop_duration={extra:.3}"),
            "-c:v",
            "libvpx",
            "-deadline",
            "realtime",
            "-cpu-used",
            "6",
            "-b:v",
            "2500k",
        ]);
    } else {
        mux.args(["-c:v", "copy"]);
    }
    mux.args(["-c:a", "libopus", "-b:a", "96k"]).arg(&output);
    run(mux, "Combining video and narration")?;
    let dest = dir.join(format!("{}.webm", stamped(&format!("Narrated-{name}"))));
    publish(&output, &dest)?;
    Ok(dest)
}

pub struct Narrate;
impl Tool for Narrate {
    fn name(&self) -> &str {
        TOOL
    }
    fn description(&self) -> &str {
        "Add local speech to a Studio recording with the user's selected Garble voice. When asked for a narrated walkthrough, first finish browser_record, then pass only the saved .webm filename and your plain spoken script. The user reviews the script. Narration starts at the beginning and holds the last frame if needed. A separate video opens in Studio. Never request a voice sample or choose a different voice."
    }
    fn effect(&self) -> router::Effect {
        router::Effect::Stage
    }
    fn input_schema(&self) -> Value {
        json!({"type":"object","properties":{"recording":{"type":"string"},"text":{"type":"string","maxLength":1600}},"required":["recording","text"],"additionalProperties":false})
    }
    fn call(&self, _: Value) -> BoxFuture<'static, ToolResult> {
        Box::pin(async { Err("Studio narration requires review.".into()) })
    }
    fn call_with(&self, input: Value, ctx: ToolContext) -> BoxFuture<'static, ToolResult> {
        Box::pin(async move {
            router::args::check_keys(&input, &["recording", "text"])?;
            let file = input["recording"].as_str().unwrap_or("").to_string();
            recording(&file)?;
            let text = script(input["text"].as_str().unwrap_or(""))?;
            let name = selected().ok_or("Ask the user to select a Garble voice in Studio first.")?;
            let approved = ctx
                .approver
                .approve_request(router::ApprovalRequest {
                    tool: TOOL,
                    kind: router::kind::ONCE,
                    description: format!("Narrate {file} with {name}?"),
                    reason: format!("Garble will save a new local video. Script\n{text}"),
                    counterparties: vec![],
                    image: None,
                    purchase: None,
                })
                .await;
            if !approved || selected().as_ref() != Some(&name) || !ctx.approver.dispatch() {
                return Err("Narration cancelled or voice changed.".into());
            }
            let output = tokio::task::spawn_blocking(move || narrate(&file, &name, &text))
                .await
                .map_err(|e| e.to_string())??;
            let filename = output.file_name().unwrap().to_string_lossy().into_owned();
            let mut result = ToolOutput::text(filename.clone(), format!("Saved {filename}"));
            result.verification = Some(router::Verification::Confirmed("Saved the narrated video in Studio.".into()));
            Ok(result)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_names_and_recordings_stay_in_their_library() {
        assert!(valid_name("Zoë's Voice 2"));
        for name in [
            "",
            "  ",
            " _",
            "A/B",
            "../Cedar",
            ".hidden",
            "voice.wav",
            "a\nb",
            &"w".repeat(41),
        ] {
            assert!(!valid_name(name));
        }
        for file in [
            "../a.webm",
            "/tmp/movie.webm",
            "a.wav",
            "dir/a.webm",
            ".hidden.webm",
            "a\nb.webm",
        ] {
            assert!(recording(file).unwrap_err().starts_with("Choose a Studio"));
        }
    }

    #[test]
    fn one_spoken_script_matches_reviewed_text() {
        assert_eq!(script("  One.\n\nTwo\tthree. ").unwrap(), "One. Two three.");
        assert!(script(&"a".repeat(1600)).is_ok());
        for invalid in [
            "  ",
            "(whisper) Secret",
            "a\0b",
            "[PAUSE 3]",
            "%% hide %%",
            "<!-- skip -->",
            &"a".repeat(1601),
        ] {
            assert!(script(invalid).is_err());
        }
    }

    #[test]
    fn publish_only_finished_media_and_never_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        let tmp = scratch(dir.path()).unwrap();
        let file = tmp.path().join("speech.wav");
        let out = dir.path().join("voice.wav");
        fs::write(&file, b"first").unwrap();
        publish(&file, &out).unwrap();
        let other = tmp.path().join("other.wav");
        fs::write(&other, b"second").unwrap();
        assert!(publish(&other, &out).is_err());
        #[cfg(unix)]
        {
            use std::os::unix::fs::{PermissionsExt, symlink};
            let link = tmp.path().join("link.wav");
            symlink(&out, &link).unwrap();
            assert!(!plain_file(&link));
            for path in [tmp.path(), &out] {
                assert_eq!(fs::metadata(path).unwrap().permissions().mode() & 0o077, 0);
            }
        }
        drop(tmp);
        assert_eq!(fs::read(out).unwrap(), b"first");
    }
}
