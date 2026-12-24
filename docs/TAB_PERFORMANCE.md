# Rapid tab switching in the Elixir desktop

23 December 2026 · [Workspace guide](BEAM_WORKSPACE.md) · Baseline `7792aad`

## Review findings

Opening a tab synchronously created a Chromium browser. Cycling through tabs repeatedly woke pages, resized hidden views and copied frames that had arrived after a page was hidden. Closing a selected tab repeated layout work and could skip releasing the tab's last image from the window atlas. On the Elixir side, repeated SQLite writes and calls to unchanged tab workers added work to every burst.

The [tab controller](../crates/shell/src/browser_pane/tabs.rs) updates selection and the address bar immediately. It waits 100 ms before creating a new page and 32 ms before showing an existing page during rapid switches. A single switch to an already loaded page has no intentional delay. Selecting another tab replaces the pending selection. Visible splits, agent targets and playlist playback bypass the wait. Hidden views discard late software paints. The window retires images and favicons when tabs close.

The [Elixir controller](../beam/lib/unibrow/desktop.ex) now batches saves and updates workers when their process, tab or document changes. A normal close flushes the last snapshot. An abrupt process kill can still lose changes since the last checkpoint.

## Crash investigation

The reported exit coincided with a Wayland error. No matching core dump or out-of-memory kill established a cause. The workspace was running again when inspected. There was insufficient evidence to establish whether the exit lost unsaved changes.

A separate test suspended only the disposable native browser for 13 seconds while Elixir was polling. The baseline exited on a read timeout. The revised workspace retained its original tab, opened a new tab after resume and shut down normally. Only one background read can be outstanding. A busy native UI can answer a read with `waiting`. Commands with uncertain outcomes still fail without automatic replay.

## Timings

Each cell gives **p50 / p95 in milliseconds**. Each value is the median of three run-level values in separate headless Wayland sessions using the debug shell. Each run opened 12 tabs, selected the 13 tabs eight times and closed the 12 added tabs. The loopback server delayed each response by 200 ms. The fully loaded case waited for each page to finish outside the measured open interval.

| Workload | Operation | Baseline | Revised |
| --- | --- | ---: | ---: |
| Home | Open | 23.47 / 38.41 | 0.55 / 3.83 |
| Home | Switch | 4.35 / 9.57 | 0.54 / 3.12 |
| Home | Close | 10.22 / 18.54 | 0.55 / 2.11 |
| Delayed pages | Open | 14.20 / 19.14 | 0.75 / 6.21 |
| Delayed pages | Switch | 4.35 / 7.52 | 0.71 / 3.17 |
| Delayed pages | Close | 7.21 / 15.23 | 0.57 / 8.59 |
| Fully loaded pages | Switch | 3.99 / 5.07 | 0.68 / 0.99 |
| Fully loaded pages | Close | 7.23 / 10.67 | 4.13 / 6.96 |

The [benchmark](../beam/bench/tab_churn.exs) times a native command through Elixir's confirmation of the resulting workspace state. Screen presentation, physical input latency and complete page load times are outside this measurement. With 12 opens and closes, p95 for those operations is the slowest sample in each run.

A larger run opened 60 delayed pages, performed 488 switches and closed all 60. Switch p50 was 1.58 ms and p95 was 7.79 ms. The benchmark verified that the selected pages loaded, the original tab remained and the saved checkpoint contained only that tab.

## Repeat the checks

Run on a test display from the repository root. These commands create disposable browser profiles. The desktop check verifies a split restore, a second restore with a hidden tab, and a change to the hidden tab's destination before it loads.

```sh
cargo build --locked -p shell
scripts/beam unibrow.browse --check
scripts/beam run bench/tab_churn.exs
TAB_CHURN_WEB=1 scripts/beam run bench/tab_churn.exs
TAB_CHURN_WARM=1 scripts/beam run bench/tab_churn.exs
TAB_CHURN_WEB=1 TAB_CHURN_COUNT=60 scripts/beam run bench/tab_churn.exs
```
