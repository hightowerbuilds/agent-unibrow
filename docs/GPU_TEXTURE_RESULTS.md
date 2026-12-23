# Linux GPU texture qualification

23 December 2026 · [Build and recovery guide](GPU_TEXTURE_ROADMAP.md) · [Counter samples](gpu-results/)

**Decision — keep software painting as the default.** The experimental renderer displays real Chromium frames on both GPUs. The GTX 1080 passed at 1× but showed no repeatable latency or CPU advantage. Its 2× input latency failed in both rounds. The UHD 630 missed the targets on both paths. The installed application, launcher and user profiles were left alone.

**15 of 16 scheduled runs completed the full ten minutes**, covering 9,000 validated inputs. The second Intel 2× GPU measurement failed on all four attempts. Incomplete attempts have no timing summary. [All eight partial logs](gpu-results/incomplete/) are preserved separately, including the earlier interrupted run and the attempts for cases that later completed.

## What a user would notice

- On NVIDIA at 1×, GPU p95 improved by 5.3 ms in round one and regressed by 1.25 ms in round two. Both GPU runs used more CPU.
- On NVIDIA at 2×, the buffered path stayed near 35 ms. GPU p95 reached 542 ms and 246 ms. The second GPU run had no pool saturation. Increasing the slot limit alone would leave that delay unexplained.
- On Intel at 1×, the GPU path used slightly less CPU and skipped roughly a third of the chart paints. In the first 2× GPU run, it skipped over two thirds. The playback counters can show no drops while the shell misses visible updates.
- Every completed run checked the field contents and focused tab after each of 600 inputs. No completed run misdirected input. The fixtures alternate ASCII and composition handlers, play local VP8 video, resize, animate a chart and read the accessibility tree. These checks use synthetic input and a local agent workflow.

## Results

Each numeric row covers ten minutes after warm-up. The targets are p95 below 50 ms, less than 1% skipped paints in **each** pane and less than 1% playback drops. The timing column applies those thresholds. Rollout also requires reliable recovery, bounded memory and a repeatable benefit. PCI device `1b80` is the GTX 1080. Device `3e92` is the Intel UHD 630.

**Display timing** was unavailable on these headless outputs. Input latency ends when GPUI accepts the exact marker for paint. Physical key-to-screen latency and native platform IME behavior remain unmeasured.

| PCI | Scale | Round | Path | p95 ms | Skips % | Drops % | CPU % | Peak MiB | Δ MiB | Copy ms | Busy | FDs | Timing |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1b80 | 1× | 1 | buffered | 45.23 | 0.049/0.328/0.000 | 0.000 | 60.2 | 1649 | +100 | — | — | — | pass |
| 1b80 | 1× | 1 | gpu | 39.93 | 0.092/0.122/0.000 | 0.000 | 65.1 | 1574 | +78 | 1.26/63.48 | 3 | 247–256 | pass |
| 1b80 | 1× | 2 | buffered | 29.09 | 0.000/0.000/0.000 | 0.000 | 49.3 | 1584 | +33 | — | — | — | pass |
| 1b80 | 1× | 2 | gpu | 30.34 | 0.074/0.022/0.000 | 0.000 | 52.4 | 1582 | +86 | 1.15/9.52 | 0 | 248–253 | pass |
| 1b80 | 2× | 1 | buffered | 35.11 | 0.000/0.033/0.000 | 0.000 | 66.2 | 1817 | +111 | — | — | — | pass |
| 1b80 | 2× | 1 | gpu | 541.79 | 3.432/2.145/0.000 | 0.000 | 61.5 | 1633 | +85 | 1.45/15.81 | 1113 | 248–256 | hold |
| 1b80 | 2× | 2 | buffered | 35.15 | 0.006/0.022/0.000 | 0.000 | 66.3 | 1821 | +64 | — | — | — | pass |
| 1b80 | 2× | 2 | gpu | 245.89 | 0.037/0.208/0.000 | 0.000 | 74.3 | 1614 | +59 | 1.70/11.12 | 0 | 247–254 | hold |
| 3e92 | 1× | 1 | buffered | 74.94 | 1.338/13.360/0.000 | 0.000 | 52.1 | 1580 | +101 | — | — | — | hold |
| 3e92 | 1× | 1 | gpu | 77.49 | 3.127/32.794/0.000 | 0.000 | 48.7 | 1519 | +84 | 5.78/32.87 | 0 | 238–250 | hold |
| 3e92 | 1× | 2 | buffered | 85.53 | 3.529/14.665/0.000 | 0.000 | 51.1 | 1577 | +108 | — | — | — | hold |
| 3e92 | 1× | 2 | gpu | 83.89 | 4.408/35.548/0.291 | 0.000 | 48.1 | 1531 | +86 | 5.86/38.53 | 0 | 238–245 | hold |
| 3e92 | 2× | 1 | buffered | 79.65 | 1.400/39.109/0.000 | 0.000 | 60.6 | 1725 | +102 | — | — | — | hold |
| 3e92 | 2× | 1 | gpu | 117.42 | 30.869/68.688/0.144 | 0.000 | 40.5 | 1559 | +84 | 4.87/32.61 | 0 | 238–247 | hold |
| 3e92 | 2× | 2 | buffered | 358.47 | 27.730/61.039/0.000 | 0.028 | 57.4 | 1743 | +78 | — | — | — | hold |
| 3e92 | 2× | 2 | gpu | — | — | — | — | — | — | — | — | — | incomplete |

- **Skips** lists the video, chart and draft pane percentages in order. **Drops** tracks video playback separately.
- **CPU** sums the process tree, with 100% representing one core. **Peak** is summed process RSS, which can count shared pages more than once. **Δ** is the change from second 60 to the end. Ten minutes of RSS cannot establish long-term device memory stability.
- **Copy** gives the mean callback time over the measurement interval and the worst callback since view creation, in milliseconds. This includes allocation, import, submission and the fence wait. **Busy** counts skipped requests when the pool could not provide a slot. **FDs** gives the sampled range of open descriptors in the browser host.
- The display path has no routine readback. The verification probe reads four bytes on candidate frames while an input measurement is pending. The isolated privacy test explicitly captures screenshots.

## Incomplete attempts and retries

GPU and buffered workload runs used the same trial profile with different runtime switches. The initial sequence used `ff0e56d`. Later attempts included the solo-view acknowledgment, fixture verification and fallback changes committed in `2195857`. The planned second round reversed the order. Retries happened later, so the data cannot isolate unrelated system load. The failed attempts below are excluded from the ten-minute summaries and count against reliability.

| Attempt | Saved input samples | Outcome |
| --- | ---: | --- |
| Intel 1× GPU, first round | 419 | Playback progress check failed |
| NVIDIA 2× GPU, second round | 12 | Session interrupted |
| Intel 1× GPU, retry | 111 | Shell disconnected. Software recovery verified all 111 confirmed characters and returned pending work for review |
| NVIDIA 2× GPU, retry | 3 | A pane failed to receive a new GPUI image |
| Intel 2× GPU, second round | 3 | CEF resolution check failed during a layout change |
| Intel 2× GPU, first retry | 39 | Input 39 reached the right field but had no matching GPUI paint by sampling time |
| Intel 2× GPU, second and third retries | 3 each | CEF resolution check failed at the first resize in both attempts |

The Intel 2× retry failures occurred before a sustained result could be collected. The runner retained the strict size and marker checks. Treat the missing row as a failed qualification, with no comparable p95. The first Intel 2× run and both software runs also missed the performance targets.

## Functional and rollback evidence

- A captured 2× synthetic output showed the expected red fills, white clipped edges and text on top. Independent import checks verified changing colors, alpha and channel order at 1280×720 and 800×600 on both GPUs.
- In the GPU and software trials, the single-page and split checks verified text selection, a native dropdown, return of control to the human and continued drawing after restoring the split. An ordinary screenshot saw magenta, the agent saw cyan behind the masked private element, and the subsequent ordinary screenshot saw magenta again.
- The three-pane demo recovered its local worker in 9 ms, a deliberately terminated Chromium renderer in 130 ms and the shell in 801 ms in the final drill. A stale proposed action was refused. The demo preserved focus.
- Forced layout rejection, missing frames, unavailable device and simulated device loss each reached the ordinary buffered shell. The late loss restored two confirmed characters without resending input. The trial restores only fixed fixture URLs and known synthetic drafts. A physical driver reset and general live-session migration were outside this test.
- The workspace passed 416 Rust tests with three ignored. The overlapping feature-enabled browser suite passed 121 with one ignored. Elixir passed 21 tests. Two Python tests check the report's detection of missing data, focus errors and threshold failures.

## Replay

Run from the repository root. Only aggregate counters are included. The replay validates scale, pane identity, focus, field lengths, playback progress, paint counters and input markers. The [matrix runner](../scripts/gpu-matrix) accepts `--only` followed by case names such as `1b80-2-2-gpu` to repeat a case in a fresh directory.

```sh
python3 beam/gpu_report.py docs/gpu-results/*.gz
python3 -m unittest discover -s beam -p test_gpu_report.py
```

Before reconsidering rollout, measure time spent waiting for compositor presentation, CEF callbacks and draw acknowledgments separately. The synchronous copy must still complete before returning the borrowed image to Chromium.
