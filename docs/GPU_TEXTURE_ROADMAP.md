# GPU textures for Agent Unibrow on Linux

22 December 2026 · Starting revision `343ec42` · [Elixir roadmap](BEAM_ROADMAP.md) · [Software measurements](BEAM_RESULTS.md)

**Goal** — Keep video and a live chart responsive while a person types in a third pane and an agent works in the background. Eliminate the full-frame CPU round trip in the normal display path. The installed app stays on buffered or ordinary software painting until a separate rollout decision.

**Progress** — [G1 frame sources](#reproducing-g1) and [G2 pixel checks](#reproducing-g2) passed on this host. G3 is next. G4–G7 remain open.

## Architecture

| Stage | Today | Proposed |
| --- | --- | --- |
| Chromium | [OnPaint](../crates/rails/rail-browser/src/handlers.rs) copies BGRA pixels into a Rust vector | OnAcceleratedPaint lends Linux DMA-BUF planes for one callback |
| Rust | [Frame handling](../crates/rails/rail-browser/src/lib.rs) retains CPU images | Import each frame on the renderer's GPU and finish a GPU copy into a reusable owned image before returning to Chromium |
| Display | [GPUI paint_image](../crates/shell/src/browser_pane/split.rs) draws uploaded pixels | A Linux texture primitive samples the latest complete image and signals when it can be reused |
| Elixir | [OTP desktop](../beam/lib/unibrow/desktop.ex) supervises the workspace | Keep the same authority. Only status and aggregate metrics cross the Port. Pixels, file descriptors and GPU handles stay native |

[CEF's lifetime rule](https://github.com/chromiumembedded/cef/blob/master/include/cef_render_handler.h) rules out keeping the Chromium image after the callback. Duplicating a descriptor does not reserve a frame. [Vulkan's image layout requirements](https://docs.vulkan.org/refpages/latest/refpages/source/VK_EXT_image_drm_format_modifier.html) make the producer's actual modifier and plane layout part of the compatibility check. An import of a synthetic GBM buffer alone cannot establish browser support.

## Engineer Docket

Work in numeric order within the GPU project. Each part ends with a reproducible check and a build log. G4 can use synthetic input while G2 or G3 is under investigation. G5 needs all three. Keep the current GPUI 0.2.2, Blade 0.7.1 and CEF 154.0.34 pins. Keep experimental code out of the normal launch path.

### G1 · Frame sources

Prove the Linux frame sources. Reproduce GBM to Vulkan import and inspect real CEF accelerated paints on a disposable local page. Record layouts, CPU fallback and unsupported cases.

**Acceptance** — Run the same reproducible allocation test on each available adapter. For a real CEF view report callback kind, dimensions, plane count, modifier and row pitches without page data or descriptor numbers. A software callback or timeout is an explicit negative result.

### G2 · Import and pixel correctness

Import actual CEF DMA-BUFs inside OnAcceleratedPaint. Validate device, format, modifier, planes and stride. Copy into an app-owned GPU texture before return and verify pixels on a deterministic page.

**Acceptance** — Check known color patches and frame changes at two sizes using a test-only readback. Confirm alpha and channel order. Accept only validated formats and device pairings. A failed import must release all owned resources. Do not disable Chromium sandboxing.

### G3 · Ownership and synchronization

Build a bounded texture pool per pane. Use explicit completion signals, retire stale generations and test resize, saturation, renderer loss and resource cleanup.

**Acceptance** — Bound in-flight images and memory. Test unavailable slots, late replies, out-of-order completion and tab teardown. No reuse before both copy and draw complete. Track descriptor counts over repeated runs. Measure callback stalls.

### G4 · GPUI rendering

Add Linux external texture drawing to pinned GPUI and Blade behind an opt-in build. Share the renderer device, respect clipping, scale, opacity and stacking, and verify a synthetic texture.

**Acceptance** — Carry a minimal, reviewable patch against the pinned sources. Prove correct output in a scaled, clipped test window with text above it. Verify normal builds still work without the patch. Document any Vulkan extensions the renderer must enable at device creation.

### G5 · Browser integration

Connect the CEF pool to GPUI for a real browser pane, then splits and popups. Verify input, overlays, screenshots, redaction and agent observations against the software path.

**Acceptance** — Exercise one, two and three panes. Check text input, IME, selection, focus, video, overlay order, screenshots and privacy masks. Only explicit capture may read pixels back. Agent tools and human takeover must behave as before.

### G6 · Fallback and recovery

Prove recovery and automatic software fallback. Inject unsupported layouts, device mismatch, missing frames, renderer crash and device loss. Keep user state, prevent action replay and test the kill switch.

**Acceptance** — Fail closed on unknown inputs. Return to software with a bounded recovery policy, preserve safe URLs and drafts, and leave uncertain operations for review. Rehearse rollback in a disposable profile. Never silently repeat a submission.

### G7 · Performance and release decision

Qualify the GPU path against buffered software at 1× and 2× with video, chart, typing and agent workload. Publish latency, drop counts, CPU, memory and rollback evidence before any default change.

**Acceptance** — Repeat matched ten-minute runs per scale and adapter where supported. Require zero misdirected input, p95 below 50 ms, and under 1% skipped paints and playback drops per pane. Report actual display timing separately from GPUI acceptance. Show a repeatable CPU or latency benefit with bounded memory. Keep software as default if results are inconclusive.

## Test and rollback boundaries

Use local fixtures, temporary profiles and a separate test executable. No live account tasks, changes to the desktop launcher or distribution of a new default in these parts. Preserve [agent approval and recovery behavior](USER_CONTROL.md). If CEF cannot export a compatible layout, isolate the producer or driver constraint before committing to a renderer fork. Never reinterpret an unknown memory layout as linear.

## Reproducing G1

Use a Linux graphics session with access to the DRM render nodes, a C++17 compiler, Vulkan and GBM development files, and the [usual desktop build requirements](DESKTOP.md). Run from the repository root. Each adapter name is a case-sensitive substring and must identify one device.

```sh
scripts/gpu-probe --adapter NVIDIA
scripts/gpu-probe --adapter Intel
scripts/gpu-probe
```

The first two commands allocate 1280×720 ARGB8888 buffers with GBM on each selected GPU's own render node and bind the exported memory to Vulkan BGRA images. The last command builds an isolated [example](../crates/rails/rail-browser/examples/gpu_probe.rs) with the [real render handler](../crates/rails/rail-browser/src/handlers.rs). It runs a local animation in a temporary profile, first with ordinary painting and then with shared textures. Each size requires five observations. Invalid metadata, unexpected software-only painting in shared mode and timeouts exit unsuccessfully. No extra Chromium command-line switches are needed.

### G1 results · 22 December

| Source | Result |
| --- | --- |
| GTX 1080 | Negotiated modifier `0x03000000004fe014`, one plane, import and bind passed. The earlier unnegotiated GBM layout failed. |
| Intel UHD 630 | Negotiated modifier `0x0100000000000004`, two memory planes on one backing object, import and bind passed. |
| CEF 154.0.34 at 1280×720 | Five software and five accelerated observations in separate views. Linear BGRA, one plane, stride 5,120 bytes. |
| Same CEF views resized to 800×600 | Five observations per path. Linear BGRA, one plane, stride 3,328 bytes including 128 bytes of padding. |

The hardware test negotiates modifiers with GBM. The application cannot choose the layout that Chromium hands to it. G2 must verify those actual buffers. These runs measure availability only.

## Reproducing G2

Run these separately for the available Vulkan consumers. The first two commands require a desktop session and the same prerequisites as G1.

```sh
scripts/gpu-probe --copy NVIDIA
scripts/gpu-probe --copy Intel
cargo test --locked -p rail-browser --features gpu-probe --lib
cargo test --locked --workspace
```

The [fixture](../crates/rails/rail-browser/src/gpu_probe.rs) displays a red left half and alternates the right half between CSS green and blue. The [Vulkan copy](../crates/rails/rail-browser/gpu/copy.cpp) waits for the producer, borrows the image through a duplicate descriptor, transfers the whole image into device-local memory, and returns ownership before the callback finishes. The test reads back just eight bytes from the owned texture. It checks two different rows, opaque alpha, channel order and both animation states at each size. It rejects unknown adapters, unsupported layouts, bad strides, truncated planes and missing color transitions.

### G2 results · 22 December

| Vulkan consumer | Runs | Verified copies at 1280×720 | Verified copies at 800×600 | Color transitions |
| --- | ---: | ---: | ---: | --- |
| NVIDIA GeForce GTX 1080 | 3 | 15 | 15 | Both states in all runs |
| Intel UHD Graphics 630 | 3 | 15 | 15 | Both states in all runs |

The missing-adapter test exited unsuccessfully as intended. The feature-enabled browser library passed 119 tests with one ignored. The regular workspace passed 416 tests with three ignored. The two suites overlap.

**Limits** — These tests select the Vulkan consumer. Chromium chooses its own producer. Only single-plane linear BGRA at offset zero has passed the real copy test. The renderer still displays CPU images. The diagnostic creates an owned texture for each frame, waits for a private queue and discards the texture after checking pixels. Never use this blocking diagnostic in the UI. G3 replaces this allocation pattern with bounded reuse and completion signals. No performance improvement has been measured yet.
