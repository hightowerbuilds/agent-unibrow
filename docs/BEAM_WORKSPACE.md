# The Elixir browser workspace

21 December 2026 · Linux desktop preview · [Roadmap](BEAM_ROADMAP.md) · [Rendering results](BEAM_RESULTS.md)

## Open the browser

From the repository root, use the [Linux build prerequisites](DESKTOP.md), Elixir 1.19.5 with OTP 28.4.2, SQLite's `sqlite3` command and `flock` from util-linux. Build the debug shell once and rebuild it after Rust changes.

```sh
cargo build --locked -p shell
scripts/beam unibrow.browse
```

The first launch opens Home. Browse with the address bar, open tabs and arrange a split. Close with **Ctrl+Q** or the window close button. Run the same command again to restore the workspace. Keep the terminal open while browsing. The regular launcher still opens the original browser.

To add pages at launch, pass up to four public HTTP or HTTPS addresses. Two or more open as a new split. Existing tabs remain available in the tab strip. For example, try the following once, then relaunch without arguments.

```sh
scripts/beam unibrow.browse https://example.com/ https://example.org/
```

| Action | Control |
| --- | --- |
| Focus address bar | Ctrl+L |
| Open or close a tab | Ctrl+T or Ctrl+W |
| Select next or previous tab | Ctrl+Tab or Ctrl+Shift+Tab |
| Add or remove a pane | Ctrl+click a tab or use the split control |
| View browsing history | Alt+2 |
| Toggle maximize | Ctrl+Shift+M |

## What survives a restart

Elixir saves the last workspace in `$XDG_DATA_HOME/agent-unibrow-beam/workspace.sqlite3`. With the default environment, that folder is `~/.local/share/agent-unibrow-beam`. The browser keeps history in `browsing.sqlite3` and CEF data in `browser/` within the same profile. One shell holds a profile lock. The daily and older experiment profiles keep separate files and login keyring names. Nothing is imported automatically.

- The checkpoint includes stable logical tab IDs, tab order, selected tab, layout choices, ordered split membership, muted tabs and filtered URLs. The limit is 100 tabs. Above that, saving pauses until the tab count returns to 100 or fewer.
- Restoring opens URLs again. It can make network requests. It does not replay form submissions, restore typed text, reopen approval prompts or reconstruct the back and forward stacks. Local files and unsupported URLs become Home. Fragments are stripped. URLs containing credentials or recognized sign-in query keys are excluded from restore.
- This is a persistent browser profile. History and cookies have their own storage rules, and URL filters cannot recognize every private path or query. Use public test pages. Keep private URLs out of command arguments and shell history.
- A normal close sends one final snapshot. An interrupted process may lose changes since the last checkpoint. A malformed or unknown checkpoint version stops startup and preserves the original database. The launcher never retries a timed-out operation.

## How control works

The [Mix task](../beam/lib/mix/tasks/unibrow.browse.ex) starts the [OTP controller](../beam/lib/unibrow/desktop.ex). It owns the native process, chooses the startup layout and maps each logical ID to a native tab for this run. One supervised worker tracks each tab's document revision. The supervisor allows three restarts in ten seconds. A replacement worker rebinds on the next synchronization. An older document or a token from a previous worker cannot replace a newer binding.

Native clicks, key events and page navigation take effect immediately inside Rust. Elixir checks the actual workspace every 200 ms and [saves changes](../beam/lib/unibrow/desktop/store.ex) in a SQLite transaction. The [desktop Port](../crates/shell/src/browser_pane/desktop_port.rs) uses a four-byte big-endian length, a 1 MiB limit, protocol version 2 and one outstanding command. Commands carry a revision. A changed document, layout, focus or page input can invalidate a pending command. Acceptance of navigation and observation of the loaded document are separate steps.

The persistent workspace supports browsing. Its chat submission path is disabled. The [caption demo](../beam/README.md#three-pane-demo-and-recovery) retains its separate disposable profile and restricted protocol. There is no general live-site agent command in this build.

## Verification

```sh
scripts/beam test
cargo test --workspace --locked
scripts/beam unibrow.browse --check
scripts/beam unibrow.browse --check-live
```

The last two commands open temporary windows and remove their test profiles on completion. The local test runs a loopback HTTP server and deliberately stops a tab worker. A supervisor log reporting a killed child is expected. The live check requests only the two public example pages above as its test URLs.

| Check | Result on 21 December |
| --- | --- |
| Rust and Elixir | 416 Rust tests passed with three ignored. All 18 Elixir tests passed. |
| Local restart | Five consecutive two-launch checks across 1× and 2× Wayland verified HTTP 200, background navigation, worker restart, stale reply rejection, closure, persistent history, identity, focus and split restoration. |
| Live browsing | Both HTTPS example pages completed with HTTP 200 in a two-pane split. |
| Browser shortcuts | In a nested Xwayland display, launched two local pages, opened a third with Ctrl+T, typed its address, switched tabs, quit immediately and reopened. All three identities and the original split survived. Closing a tab and quitting persisted the removal. |
| Existing local demo | Rechecked at 2×. The worker recovered in 8 ms, the renderer in 136 ms and the shell in 788 ms. |
| High-DPI resize | All three scheduled maximize inputs fell below 50 ms. One separate split resize took 52.967 ms. See the [measurements and timing tradeoff](BEAM_RESULTS.md#follow-up--21-december-2026). |

The keyboard check used synthetic events. Physical input, platform IME, display presentation, compositor-initiated resizing, per-renderer isolation and live agent permissions remain open before private alpha.
