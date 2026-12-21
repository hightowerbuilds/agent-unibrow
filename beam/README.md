# Two-pane Elixir trial

This is the first runnable step in the [Elixir core roadmap](../docs/BEAM_ROADMAP.md). A Mix task owns the browser process for one run. The normal app starts the same way as before. Tab supervision, workspace persistence and agent actions are future steps.

## Run from the repository root

Use the [Linux build prerequisites](../docs/DESKTOP.md), FFmpeg with libvpx, Elixir 1.19.5 and OTP 28.4.2. The wrapper selects the reference Elixir and Erlang installs when mise is available. Otherwise it uses PATH. The Mix project has no external dependencies.

```sh
cargo build --locked -p shell
scripts/beam test
scripts/beam unibrow.trial
```

Keep the window visible. The default run collects eight samples about a second apart and closes automatically. Use `scripts/beam unibrow.trial --seconds 60` for a longer run. Try resizing the window and typing in each pane's notes field. Text stays in the page. Use the automated probe below to verify the receiving field. Navigating away, closing a pane or stopping the animated workloads can fail the run.

The launcher clears inherited Unibrow settings in the child environment and uses a fresh temporary profile. It generates a five-second silent VP8 loop and copies the HTML fixtures into that directory. It removes the directory after the trial. Run on local fixtures only. The usual browser controls are still available.

## What the trial checks

[Elixir](lib/unibrow/trial.ex) starts the existing debug executable directly through an Erlang Port. The [Rust handler](../crates/shell/src/browser_pane/beam.rs) runs only in an isolated test profile with the trial flag. It bypasses agent startup. The protocol uses two-byte big-endian lengths, JSON version 1, increasing request IDs and one outstanding request. The two-pane operations are `split`, `sample`, `input` and `stop`. The input command has no payload and follows a fixed sequence on the fixture tabs. A waiting reply during startup permits another check. Timeout or invalid framing ends the run. Input EOF closes the trial window.

The two tabs must remain distinct and visible in the split. Each interval needs new GPUI image IDs for both tabs, progress in the chart's canvas draw counter and at least one non-dropped video frame. Only IDs and counters cross the pipe. The run requires an acknowledged stop and a zero exit status.

## Automated input and frame delivery

Run `scripts/beam unibrow.trial --probe --seconds 60` to exercise both input handlers. Leave the trial window alone for this run. The test alternates the two panes, clicks the field through the split hit test, dispatches a key or a preedit and commit through the GPUI handlers, then verifies both complete strings and the active tab. No system keyboard events are injected. The split shrinks on input four and toggles size every thirty inputs. The probe uses a 4 ms CEF pump and requests continuous GPUI animation frames in the isolated window. Ordinary profiles retain their normal scheduling.

The upper-left pixel encodes the number of valid characters in the field. The timer starts immediately before the key or composition handler and ends when GPUI accepts the corresponding image for drawing. This excludes monitor presentation, physical keyboard latency and platform IME behavior. A per-view sequence advances only for CEF main-view paints. Gaps between successive unique images drawn by GPUI count as skipped paints. Video playback drops are independent. Add `--buffered` to compare a bounded queue holding up to one extra CEF frame while an image awaits GPUI paint.

### Reproduce the comparison

Use Weston 15 with a working GL renderer, Python 3, Node 22+ and Chromium. Set CHROMIUM to a Chromium binary if needed. Run from the repository root. Choose fresh output filenames for each run. The Chromium driver connects through a private debugging pipe. It reuses the fixtures in two same-origin frames and drives equivalent clicks, keyboard events, composition and split resizing.

```bash
for host in beam buffered chrome; do
  for scale in 1 2; do
    weston -Bheadless --renderer=gl --refresh-rate=120000 --fake-seat --no-config \
      --idle-time=0 --width=1280 --height=820 --shell=kiosk --scale="$scale" \
      -S "unibrow-$host-$scale" -- scripts/beam-benchmark "$host" "$scale" "target/$host-$scale.jsonl"
    python3 beam/report.py "target/$host-$scale.jsonl"
  done
done
```

Each run warms up and saves an initial counter snapshot followed by 600 one-second samples. A final success line confirms that the workload completed. Check the replay report for thresholds separately. Weston's exit code alone cannot detect errors in the launched client. CPU is cumulative process-tree time per elapsed second, with 100% representing one logical core. Peak RSS sums live processes and can count shared pages more than once. GPU usage samples the whole first NVIDIA device every five seconds when nvidia-smi is available. Chromium's double animation callback includes pipe and scheduling time. Its value is a diagnostic and cannot be compared directly with input-to-GPUI paint.

## Initial evidence · 20 December 2026

Linux Wayland, Rust 1.100.0, GPUI 0.2.2, CEF 154.0.34, Elixir 1.19.5 and OTP 28.4.2. The first eight samples saw 192 video frames, zero video drops and 483 chart draws.

| Repeat | Elapsed | Video frames | Video drops | Chart draws |
| --- | ---: | ---: | ---: | ---: |
| 12 samples | 12.087 s | 289 | 0 | 725 |
| 5 samples | 5.045 s | 122 | 0 | 303 |

During the five-sample run, four CEF descendants showed nested PID namespaces, NoNewPrivs set to 1 and Seccomp set to 2 in /proc. Process names alone did not identify which renderer served each tab. Check renderer identities separately before signing off on isolation.

**Stage 1 remains open.** Video counters describe playback. Canvas draws and fresh GPUI images indicate progress upstream of display presentation. The next step is to correlate input with the correct pane's paint, measure frame loss through the compositor and run the ten-minute comparison at both scales.
