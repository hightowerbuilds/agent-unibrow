# Agent Unibrow with an Elixir core

Engineering roadmap · 20 December 2026 · starting revision `469cca7`

**First decision** — Can an OTP process start the current Linux shell, ask it to display two local workloads and observe both advancing without interfering with input? Reuse the working browser while we measure that. Keep the regular launcher and daily profile independent. A successful smoke run authorizes more testing only.

The end-to-end test from the Desktop plan (`unibrow-engine-plan.html`) is the product goal. While a person types and a captioned video plays, an agent identifies a company and adds the right series to a third pane once. The person's focus stays put. Each stage below has a separate acceptance test.

## Pilot status

**21 December 2026** — The [persistent Elixir workspace](BEAM_WORKSPACE.md) now supervises ordinary browser tabs, maps stable IDs across restarts and saves the active tab, muted tabs and split layouts to SQLite. Both example HTTPS pages loaded in a live split. The existing browser handles native gestures and history. The [agent migration map](BEAM_AGENT_MIGRATION.md) records how the workspace reuses the original tool broker, approval cards and ledger. The connected launch matched the regular launcher's tool list under the same fixture configuration. Stage 3 still applies to any future agent actions issued directly from OTP. The desktop Port carries workspace commands and agent status only.

The [runnable prototype](../beam/README.md) covers the two-pane benchmark, three supervised fixture tabs, one caption-driven chart change and controlled recovery. See the [measurements and remaining risks](BEAM_RESULTS.md) for the evidence behind each decision. Keep the regular browser in place. Physical input, presentation timing, renderer isolation and general permissions still need validation before a private alpha.

## Where the design meets the code

| Decision | Evidence and implication |
| --- | --- |
| Keep native rendering and input in Rust | [CEF initialization](../crates/rails/rail-browser/src/lib.rs), [paint callbacks](../crates/rails/rail-browser/src/handlers.rs), [split geometry and hit testing](../crates/shell/src/browser_pane/split.rs) and [IME composition](../crates/shell/src/browser_pane/ime.rs) already exist. Preserve the UI thread and message pump. Transport only small commands and results. |
| Establish a software baseline first | [Tab frames](../crates/shell/src/browser_pane/tabs.rs) go through GPUI [paint_image](https://docs.rs/gpui/0.2.2/gpui/struct.Window.html#method.paint_image). In the pinned 0.2.2 source, paint_surface is macOS-only. [CEF's accelerated callback](https://github.com/chromiumembedded/cef/blob/master/include/cef_render_handler.h) has a limited buffer lifetime. A Linux texture path needs a tested import, synchronization and ownership strategy. Follow the [Linux GPU texture roadmap](GPU_TEXTURE_ROADMAP.md) for the isolated prototype and rollout gates. |
| Measure the right quantities | The [desktop benchmark](../crates/evals/desktop_perf.py) takes a median between DOM input and two animation callbacks. [Previous samples](desktop-baseline.json) cover short trials. [VideoPlaybackQuality](https://developer.mozilla.org/en-US/docs/Web/API/VideoPlaybackQuality) measures video drops. The browser's frame_seq also changes on non-paint events. None of these establishes input-to-display p95 or compositor drops. |
| Give OTP logical workspace ownership | [Chromium can share renderers](https://www.chromium.org/developers/design-documents/multi-process-architecture/) across tabs. Key a worker by a stable logical ID. Map that to a native view per shell session. Use [DynamicSupervisor](https://hexdocs.pm/elixir/DynamicSupervisor.html) with child and restart limits when adding tabs. |
| Launch the shell through a private pipe | [Erlang port framing](https://www.erlang.org/doc/apps/erts/erlang.html#open_port/2) supports a big-endian length prefix. [Elixir's Port guide](https://hexdocs.pm/elixir/Port.html#module-orphan-operating-system-processes) explains why the shell must handle stdin closing. The [development launcher](../crates/shell/src/dev.rs) already handles EOF. Keep the two modes mutually exclusive. |
| Preserve approval and recovery behavior | [ToolHost](../crates/agent-core/src/host.rs), [policy](../crates/policy/src), [chat storage](../crates/chats/src) and [desktop recovery](../crates/shell/src/desktop.rs) already cover parts of stages 3 and 5. Keep one authoritative approval path during migration. The [December review](REVIEW_2026-12-20.md) separates local results from live-site evidence. |

## Sequence and acceptance

### 1 · Measure two live panes — first build

1. Pin the reference run to Linux x86-64, Rust 1.100.0, Cargo.lock, GPUI 0.2.2, CEF bindings 154.5.0 with runtime 154.0.34, Elixir 1.19.5 and OTP 28.4.2. Record display server, monitor scale, driver and hardware with measurements. Keep Chromium sandboxing enabled and verify renderer isolation at runtime.
2. Build an opt-in Mix trial with a disposable profile. Start the debug shell from OTP. Allow only a fixed local video and scrolling chart in the first protocol. Require distinct pane IDs, a visible split, advancing playback and chart counters, and clean shutdown. No account, API key or browser debugging listener required.
3. Instrument native input dispatch through the matching visual change at GPUI paint. Use a fixture sequence marker to distinguish an input response from unrelated video frames. Record actual presentation separately where supported. Count produced, replaced and drawn frames per pane and decoded/dropped video frames separately.
4. Run ten minutes per scale at 1× and 2× on Wayland. Resize, swap focus, type known sequences and exercise IME composition. Check the resulting text per pane. Compare with Chromium using the same pages, viewport, interaction schedule and hardware. Save raw samples, p95, drop ratios, CPU, GPU and memory totals for each process tree.

**Pass** with zero misplaced keys, p95 below 50 ms and fewer than 1% drops, with denominators and sample counts reported. Missing metrics leave this open. If the path misses the budget, profile copies and scheduling, then compare shared textures and native child views. Continue OTP work through the existing adapter while investigating.

### 2 · Put OTP in charge of tabs

Move desired layout, navigation and focus requests into an Elixir workspace. Rust reports actual focus and committed documents. Use one Port owner, bounded outstanding calls and one supervised worker per logical tab. Version messages and correlate request, session, tab and document IDs. An acknowledgment means accepted. A commit event supplies the resulting origin and document ID. Cancel on user takeover. On timeout request state before considering any retry.

Persist safe URLs and layout in SQLite with one writer and an explicit migration from [saved sessions](../crates/shell/src/browser_pane/session.rs). Log IDs and timing only. Replay redacted traces with delayed, duplicate and reordered events, saturation and disconnects.

**Pass** when a third pane can navigate and close in the background while events are in flight. Late replies cannot resurrect it, change the focused pane or mutate a replacement document.

### 3 · Restrict agent actions

First expose a small accessibility snapshot and scoped find/read operations through [page-model](../crates/page-model/src). Treat page text as untrusted data. Before adding click or type, bind each reference to its tab, origin and document revision. Revalidate on the native side at execution. Move policy decisions to OTP only after matching today's denial, approval and duplicate-submission tests. Route every external effect through the same broker and ledger.

**Pass** when stale references, cross-origin frames, page instructions and changed arguments fail closed. Navigation expires approvals. Human input cancels queued automation. Verify the outcome of approved actions and hold uncertain submissions for review.

### 4 · Demonstrate the three-pane workflow

Use a captioned local video, a deterministic quote lookup and a chart with limited capacity. Show the source, playback time and proposed ticker. Apply a confirmed update once and read the legend back. Then repeat on a permitted live page.

**Pass** when typing and playback continue, focus stays fixed and duplicate captions add one series. Ambiguous names require clarification. Missing captions, cancellation and a full chart preserve existing entries.

### 5 · Recover and decide on a private alpha

Inject renderer termination, shell disconnect and tab-worker failure independently, ten trials each. Limit retries and stop on a crash loop. Restore safe navigation and layout only. Preserve unresolved actions for review.

**Pass** when other panes remain usable after renderer loss, no write repeats, focus recovers correctly and recovery meets the five-second target. Package the demo, traces, benchmark data and remaining risks. Keep the existing [release checks](RELEASE_CHECKS.md) in force.

## Engine experiments after the baseline

Keep CEF with Blink and V8 for the reference run. Separately test codecs, audio, captions, login popups, accessibility, update delivery and distribution licenses. [Servo's embedding API](https://doc.servo.org/servo/) offers a WebView and rendering contexts. Try the same fixtures behind the adapter and record missing capabilities, memory and frame cost. [Ladybird](https://github.com/LadybirdBrowser/ladybird#readme) describes an alpha browser with its own process model. Validate a supported embedding boundary before budgeting a port. Keep each engine's own JavaScript runtime. Defer a separate agent scripting runtime until a specific use case needs it.
