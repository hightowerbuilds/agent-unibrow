# Elixir core pilot results

20 December 2026 · Linux Wayland · [Roadmap](BEAM_ROADMAP.md) · [Run the pilot](../beam/README.md)

**Decision.** Continue the local prototype with the buffered software paint path. Hold the private alpha. Leave the regular launcher, daily profile and approval path in place. The first build uses Elixir to supervise three logical tabs and coordinate one local chart change. Rust hosts GPUI and CEF, handles input and keeps frames out of the Port.

## Six ten-minute runs

Each run tested 600 inputs at one-second intervals, alternating between the video and chart fields. The probe verified focus and the complete expected text in both fields after each input. Every run completed with zero misdirected inputs. The target for each native run was p95 below 50 ms, fewer than 1% skipped paints in each pane and fewer than 1% playback drops.

| Host | Scale | Native p95 | Video paints skipped / total | Chart paints skipped / total | Playback drops / total | Measured targets |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| Original | 1× | 40.038 ms | 161 / 16,389 | 9 / 36,000 | 0 / 14,388 | Pass |
| Original | 2× | 53.667 ms | 297 / 16,403 | 183 / 35,976 | 1 / 14,386 | Latency and video paint loss |
| Buffered | 1× | 30.055 ms | 0 / 16,410 | 0 / 36,002 | 0 / 14,389 | Pass |
| Buffered | 2× | 43.105 ms | 0 / 16,412 | 1 / 36,002 | 0 / 14,389 | Pass |
| Chromium | 1× | — | — | — | 0 / 14,389 | Control |
| Chromium | 2× | — | — | — | 0 / 14,388 | Control |

The original 2× run skipped 1.811% of video-pane paints. Playback itself dropped only one frame. Buffering lets GPUI finish drawing the current image while CEF queues up to one additional frame. Both original runs overlapped development activity, including a rebuild and recovery drills during the 2× run. The buffered runs had no concurrent builds. Each configuration ran once per scale. Repeat under matched load before attributing the difference to buffering alone.

| Host | Scale | CPU | Peak RSS (MiB) | GPU 0 | Chart draws |
| --- | ---: | ---: | ---: | ---: | ---: |
| Original | 1× | 54.81% | 1,509.33 | 27.56% | 36,002 |
| Original | 2× | 75.24% | 1,632.52 | 29.71% | 35,987 |
| Buffered | 1× | 52.90% | 1,457.06 | 26.65% | 36,002 |
| Buffered | 2× | 65.24% | 1,583.44 | 29.14% | 36,002 |
| Chromium | 1× | 35.03% | 1,379.97 | 27.22% | 72,000 |
| Chromium | 2× | 34.20% | 1,346.35 | 33.60% | 72,001 |

CPU is the sampled process tree's CPU time divided by elapsed time, where 100% is one logical core. Summed RSS can count shared memory more than once. GPU 0 is mean utilization across the whole device sampled every five seconds. The Chromium driver and the Elixir controller are included in their respective process trees. Weston is outside both trees.

## What was measured

- The timer runs from native key or composition dispatch to GPUI accepting an image with the matching input marker. The p95 is the 570th sorted sample. Each native pane counts gaps between distinct CEF view paint sequences accepted by GPUI. Its denominator is drawn plus skipped paints. The video element separately reports playback quality.
- The probe exercises mouse hit testing, key down/up and preedit/commit handlers. The split switches between 632 × 706 and 552 × 626 logical pixels per pane starting at input four and every 30 inputs thereafter. The kiosk window stays fixed during the timed tests.
- Chromium ran the same local pages in two frames with equivalent inputs over a private debugging pipe. Timing to two animation callbacks was 17.400 ms at 1× and 19.489 ms at 2×. These measurements include protocol overhead and end at a different point from the GPUI timer. Chromium drew the chart about twice as often. Direct latency or per-frame efficiency comparisons would be misleading.
- The reference system used Linux x86-64, an i7-8700K, a GTX 1080 with driver 580.178.04 and Weston 15 headless GL at 120 Hz. The debug build used Rust 1.100.0, GPUI 0.2.2, CEF 154.0.34 with bindings 154.5.0, Elixir 1.19.5 and OTP 28.4.2. The control used Chromium 158.0.8127.88. Wayland clients logged a Vulkan compatibility warning. The compositor used GL.

Replay the [counter samples](beam-results/) from the repository root with `python3 beam/report.py docs/beam-results/*.gz`. The report checks elapsed time, viewport, focus, character counts, progress, timing and native thresholds. The original files use the prefix `beam`. See the [benchmark instructions](../beam/README.md#reproduce-the-comparison) to generate fresh samples.

## Whole-window resize check

A separate [desktop test](beam-results/window.json) used a 1600 × 1000 Weston output with the desktop shell. Both scales maximized and restored correctly. All 78 inputs across the three checks landed in the expected fields. The nine-input runs measured p95 of 29.043 ms at 1× and 94.807 ms at 2×. With nine inputs, p95 is the maximum.

The input coinciding with maximize at 2× took 94.807 ms on the first run and 79.640 ms in an isolated 60-input repeat. The repeat's overall p95 was 28.560 ms with zero skipped paints or playback drops. **Profile the 2× maximize delay** before expanding the trial. Reproduce it with `scripts/beam unibrow.trial --probe --buffered --resize-window --seconds 60` on a desktop that supports window resizing.

## Three-pane workflow and recovery

The local video caption at 00:01 names Aster Labs. The quote tab navigates in the background. Elixir matches AST, rejects an observation invalidated by further typing, and uses a fresh observation to add the series once. The test checks the accessibility label of the chart legend, the character count, active video tab, playback and chart progress. The demo closes the quote tab during a second navigation with an observation pending. The worker rejects its late reply. Separate decision tests exercise ambiguous names, missing captions, duplicate updates, cancellation and a full chart.

[Ten recorded drills](beam-results/recovery.json) each injected three failures in sequence. Each recovery had a five-second limit. All 30 checks passed.

| Fault | Observed range | What the drill verified |
| --- | ---: | --- |
| Terminate quote worker | 6–20 ms | A new worker rejects the old token and binds to the current document. |
| Terminate quote renderer | 133–378 ms | The quote reloads into a newer document. Neighbor documents stay fixed, playback and drawing advance, and one series remains. |
| Disconnect shell Port | 806–1,220 ms | The old shell exits. A fresh shell restores the validated local layout, with an empty chart and a pending review marker. |

These are controlled failures. Chromium's built-in termination URL targets only the disposable quote renderer. The review marker is synthetic. No live submission, purchase or daily profile was used.

## Build checks

The debug shell built with the locked dependencies. The final Rust workspace suite passed 414 tests with three ignored. All 12 Elixir tests passed, including [replay of recorded tab bindings](../beam/test/fixtures/demo.jsonl) and a check that expiring an observation preserves the last document revision. A final demo, a recovery drill and an ordinary two-pane trial also completed after the resize and trace changes. The ten-minute measurements preceded those changes.

## Remaining risks and next tests

| Area | Evidence still needed before expanding use |
| --- | --- |
| Input and rendering | Exercise a physical keyboard and system IME. Measure presentation through a real display compositor, attribute GPU cost and repeat the comparison under equal load. |
| Isolation | A preliminary check found four CEF descendants in nested PID namespaces with NoNewPrivs and seccomp filtering. Map each active renderer to its process before signing off. |
| Workspace | Generalize the fixed fixture roles and verify migration with copies of real session data. Keep restart and queue limits. |
| Permissions | The pilot reads known labels and changes a disposable chart only. Verify scoped references and approval parity with the current broker before introducing agent actions on external pages. |
| Recovery and release | Test uncertain real actions without replaying them, independent crash scenarios and a permitted live page. Retain the [release checks](RELEASE_CHECKS.md). |

## Follow-up · 21 December 2026

The [2× desktop repeats](beam-results/resize-2x.json) used the same nine-input procedure. The original build reproduced a 79.549 ms maximize input. Deferring only CEF viewport changes during typing gave 57.433, 38.916 and 47.071 ms. With both CEF and app-requested maximize scheduled outside the same bounded input interval, maximize inputs took 29.141, 49.957 and 28.093 ms. All 27 inputs in those three combined runs went to the correct pane. One separate split resize took 52.967 ms. The pooled p95 was 49.957 ms.

The tradeoff is up to 42 ms of intentional deferral before requesting a window change at 2×. Repeated typing cannot extend the same delay. The measurements cover key-to-paint latency. The time for the window to finish resizing and desktop-initiated maximize still require separate measurements. The ordinary launcher keeps its original scheduling.
