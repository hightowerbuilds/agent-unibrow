# The Elixir browser workspace

21 December 2026 · Linux desktop preview · [Roadmap](BEAM_ROADMAP.md) · [Rendering results](BEAM_RESULTS.md)

## Open the browser

From the repository root, use the [Linux build prerequisites](DESKTOP.md), Elixir 1.19.5 with OTP 28.4.2, SQLite's `sqlite3` command and `flock` from util-linux. Build the debug shell once and rebuild it after Rust changes.

```sh
cargo build --locked -p shell
scripts/beam unibrow.browse
```

The first launch opens Home. Browse with the address bar, open tabs and arrange a split. Close with **Ctrl+Q** or the window close button. Run the same command again to restore the workspace. Keep the terminal open while browsing. The regular launcher still opens the original browser.

To add pages at launch, pass up to five public HTTP or HTTPS addresses. Two or more open as a new split. Existing tabs remain available in the tab strip. For example, try the following once, then relaunch without arguments.

```sh
scripts/beam unibrow.browse https://example.com/ https://example.org/
```

| Action | Control |
| --- | --- |
| Focus address bar | Ctrl+L |
| Open or close a tab | Ctrl+T or Ctrl+W |
| Select next or previous tab | Ctrl+Tab or Ctrl+Shift+Tab |
| Add or remove a pane | Ctrl+click a tab or use the split control |
| Focus chat or stop a running request | Alt+1 or Escape |
| Take control of the page from the agent | Alt+T |
| View history, Jev or trace | Alt+2, Alt+3 or Alt+4 |
| Open saved files in the file manager | Home → Settings and files → Open saved files |
| Open Studio | Alt+6 |
| Open Settings | Alt+7 |
| Review a proposed action | F6 selects Deny. Tab switches choices. Enter confirms. |
| Toggle maximize | Ctrl+Shift+M |

## Choose a launch mode

**Standard** starts with the original chat and browser tools. The file tools work inside this profile's `files/` and `workspace/` folders. New exports go to the profile’s `workspace/` folder. Google, user MCP servers, desktop watch notifications and live commerce tools are off. The experiment's Zinc sandbox remains available.

**Connected** enables the regular browser's file permissions, desktop watch notifications, commerce and configured services for this launch. Read access extends to ordinary files in your home folder, temporary folders and mounted drives. File protections still apply. New files in the workspace Files folder can be created without a card. Overwrites require review. Configured MCP programs start as your user, so only configure programs you trust.

```sh
scripts/beam unibrow.browse --connected
```

Look for **Connected** in the window title. You can append up to five page addresses after the flag. Close with Ctrl+Q and relaunch without the flag to return to standard permissions. The two modes share the Elixir browser profile, chats, cookies and policy. Files exported in connected mode stay in `unibrow-beam-workspace` on your Desktop. Standard mode opens its own export folder again.

| Feature | Setup |
| --- | --- |
| Models | Choose Claude Code, Codex, OpenCode or the direct Anthropic API in Settings. CLI tools use their desktop sign-ins. Environment keys and Jev's saved key can apply in both modes. The saved Anthropic API key and browser logins have separate Elixir keyring entries. Model requests can use your provider quota. |
| Gmail and Calendar | In connected mode, use a Google Desktop OAuth client at `~/.config/agent-unibrow-beam/google_client.json`. Restart after adding it. The first request prompts for consent. The refresh token is separate from the daily browser. |
| ACP checkout | [Configure enrolled merchants](ACP.md) and choose checkout or payments at launch. Disabled by default. |
| MCP servers | Put the trusted server definitions in `~/.config/agent-unibrow-beam/mcp-servers.json` using the [existing format](../crates/rails/rail-mcp/src/lib.rs). Restart connected mode to load changes. |
| Strict reads | In Models → Permissions, enable strict reads to limit the agent to `focus_read`. The existing site and approval controls are described in [User Control](USER_CONTROL.md). |

The configuration paths above follow `XDG_CONFIG_HOME` when set. The first launch can use the daily browser's model preferences as defaults. Changes save to the Elixir profile. No existing mailbox credentials, chats, browser cookies or saved passwords are copied.

## Sidebar

| Where | What you can do |
| --- | --- |
| Models → Jev | Have the decision model find an answer on the open page, check the page, pick a link, or decide between options. |
| Models → LLM | Talk to the active model, change models and review approvals. |
| Models → Jev → Learned sites | Add a focus site, start learning or inspect known pages and past actions with **View**. The ◎ Focus toolbar button adds the same kind of site. Normal chat requests include this list. |
| Models → Permissions | Set strict reads, action scope and purchase warnings. The agent harness enforces these settings across models in this profile. |
| Long Cron | Choose **Price drops**, **Back in stock** or **Price changes** for the open page, and manage scheduled checks. The bell in the toolbar opens it. **Something else…** starts a draft in Chat. |
| History → Bookmarks | Open or remove saved pages. Use ☆ in the toolbar to save one. |
| Studio | Record a page, design a Garble voice, narrate a saved clip or ask for a narrated walkthrough. |
| Settings → Credentials | Manage saved website logins. |
| Settings → Preferences | Manage draft recovery and all remembered site permissions. |

Each site in Long Cron shows the browser permissions saved for its exact origin, including scheme and port. **Reset** clears just that decision. Only the browser prompt can grant permission. Adding a watch or bookmark leaves the agent’s focus list and Jev learning unchanged.

## What survives a restart

Elixir saves the last workspace in `$XDG_DATA_HOME/agent-unibrow-beam/workspace.sqlite3`. With the default environment, that folder is `~/.local/share/agent-unibrow-beam`. The browser keeps history in `browsing.sqlite3` and CEF data in `browser/` within the same profile. One shell holds a profile lock. The daily and older experiment profiles keep separate files and login keyring names. Chat history and operation records live in `chats.sqlite3`. **Save chat drafts** in Settings → Preferences also saves unsent messages in plain text. Disabling it erases those drafts without affecting tab restoration.

- The checkpoint includes stable logical tab IDs, tab order, selected tab, muted tabs and filtered URLs. Each [frame](../README.md#frames) keeps its name, ordered tabs, focused page, layout and divider widths. The limit is 100 tabs. Above that, saving pauses until the tab count returns to 100 or fewer.
- Restoring loads the selected page and visible split panes. Other tabs keep their addresses until selected or needed by the agent. Opening a restored page can make network requests. Restore does not replay form submissions, restore typed text, reopen approval prompts or reconstruct the back and forward stacks. Local files and unsupported URLs become Home. Fragments are stripped. URLs containing credentials or recognized sign-in query keys are excluded from restore.
- This is a persistent browser profile. History and cookies have their own storage rules, and URL filters cannot recognize every private path or query. Use public test pages. Keep private URLs out of command arguments and shell history.
- A normal close sends one final snapshot. An interrupted process may lose changes since the last checkpoint. A malformed or unknown checkpoint version stops startup and preserves the original database. The launcher never retries a timed-out operation.

## How control works

The [Mix task](../beam/lib/mix/tasks/unibrow.browse.ex) starts the [OTP controller](../beam/lib/unibrow/desktop.ex). It owns the native process, chooses the startup layout and maps each logical ID to a native tab for this run. One supervised worker tracks each tab's document revision. The supervisor allows three restarts in ten seconds. A replacement worker rebinds on the next synchronization. An older document or a token from a previous worker cannot replace a newer binding.

Rust handles clicks and keystrokes locally. The tab strip follows each selection while [page loading waits for rapid switches to settle](TAB_PERFORMANCE.md). Elixir schedules one background read 200 ms after the previous reply. The first change starts a 250 ms timer to [save the latest state](../beam/lib/unibrow/desktop/store.ex) in a SQLite transaction. A normal exit flushes the final state immediately.

The [desktop Port](../crates/shell/src/browser_pane/desktop_port.rs) uses a four-byte big-endian length, a 1 MiB limit, protocol version 2 and one outstanding command. Commands carry a revision. A changed document, layout, focus or page input can invalidate a pending command. Acceptance of navigation and observation of the loaded document are separate steps.

The [native agent](../crates/shell/src/backends.rs) handles typed requests, page references, approvals and receipts. The controller sees the current chat ID, backend, occupied flag, approval count, running background count and connection mode. This status stays out of the tab checkpoint. Both sides refuse competing workspace commands during foreground work, pending review or a user takeover. Users can still interact with the native window and stop a request. The [caption demo](../beam/README.md#three-pane-demo-and-recovery) retains its separate disposable profile and restricted protocol.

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
| Rust and Elixir | 416 Rust tests passed with three ignored. All 19 Elixir tests passed. |
| Agent and tools | [Four-launch check](BEAM_AGENT_MIGRATION.md#repeat-the-agent-check) verified chat, page interaction, file approval and cancellation, draft recovery, strict reads and the connected tool list. |
| Local restart | Five consecutive two-launch checks across 1× and 2× Wayland verified HTTP 200, background navigation, worker restart, stale reply rejection, closure, persistent history, identity, focus and split restoration. |
| Live browsing | Both HTTPS example pages completed with HTTP 200 in a two-pane split. |
| Browser shortcuts | In a nested Xwayland display, launched two local pages, opened a third with Ctrl+T, typed its address, switched tabs, quit immediately and reopened. All three identities and the original split survived. Closing a tab and quitting persisted the removal. |
| Existing local demo | Rechecked at 2×. The worker recovered in 8 ms, the renderer in 136 ms and the shell in 788 ms. |
| High-DPI resize | All three scheduled maximize inputs fell below 50 ms. One separate split resize took 52.967 ms. See the [measurements and timing tradeoff](BEAM_RESULTS.md#follow-up--21-december-2026). |

The keyboard check used synthetic events. Physical input, platform IME, display presentation, compositor-initiated resizing, per-renderer isolation and live agent permissions remain open before private alpha.
