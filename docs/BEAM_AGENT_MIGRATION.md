# Bringing Agent Unibrow back to the Elixir workspace

21 December 2026 · Reference browser `469cca7` · Workspace baseline `b95104f`

**Ready for a desktop preview.** With matching test configuration, the connected Elixir workspace and the regular launcher offered the same 72 tool names. The standard launch offered 53 tools and strict reads offered only `focus_read`. These counts depend on the configured integrations. Live account behavior still needs qualification.

## Start here

```sh
cargo build --locked -p shell
scripts/beam unibrow.browse
```

Press **Alt+7** to choose your model and **Alt+1** to open chat. To try a read, open a public page and ask the agent to summarize it. **Alt+4** opens the trace. To enable the regular file permissions, commerce and configured services, review the [launch modes](BEAM_WORKSPACE.md#choose-a-launch-mode), quit and run `scripts/beam unibrow.browse --connected`.

Elixir owns the process, tab identities, document revisions and layout recovery. Rust owns window input, Chromium, agent sessions, tool execution, approval cards and receipts. This lets both launchers run the same agent code. Restoring a tab never grants permission to resume an interrupted action.

## Implementation milestones

| Step | Change | Evidence |
| --- | --- | --- |
| 1. Restore agent startup | [Shell startup](../crates/shell/src/main.rs) now continues through Home, Jev, watches and the selected backend. [Submission](../crates/shell/src/turns.rs) accepts chat input. | Entered a request through the chat editor. The local provider received it and the streamed answer survived restart. |
| 2. Keep the original policy | [Tool registration](../crates/shell/src/backends.rs) uses the same checks and ledger as the regular launcher. | Read and searched a local page, typed into a field, clicked its button and checked the result. Created and read a new file. Deny and Escape preserved an existing file. Approve replaced the chosen file. |
| 3. Protect active work | The [native Port](../crates/shell/src/browser_pane/desktop_port.rs) reports activity and checks revisions. [OTP](../beam/lib/unibrow/desktop.ex) checks the requested mode and rejects conflicting commands. | Each pending approval blocked a competing focus request. Alt+T cancelled the pending write and kept focus under user control. Two stable tab IDs and their split survived restart. An opted-in draft reopened in the editor without sending. The chats database held no duplicate layout. |
| 4. Reconnect services | Connected mode uses separate Google and MCP configuration, keyring names and a Desktop export folder. | Both modes wrote to the correct workspace and denied file-tool reads of the OAuth configuration. A local MCP server answered in connected mode. Dummy Google configuration enabled tool registration. |
| 5. Check compatibility | The display test compares the two launchers on the same binary. The source comparison starts at `469cca7`. | Both connected and regular launches exposed the same sorted list of 72 names. The strict launch reduced the set to one. No sign-in, email, invitation or order was attempted. |

## Capability map

| Original capability | Implementation retained | What to verify |
| --- | --- | --- |
| Browser agent phases 1–3 | [Page model](../crates/page-model/src), [browser tools](../crates/rails/rail-browser/src/tools.rs), [native pane](../crates/shell/src/browser_pane) | Read, find, click, type, scroll, navigation, focus, split, background tabs and stale targets |
| Dialogs, permissions, files and logins (4–5) | [Browser rail](../crates/rails/rail-browser/src), [file rail](../crates/rails/rail-files/src) | Handoff, scoped login, uploads, downloads, reviewed changes and undo |
| Policy and reliability (6–7) | [ToolHost](../crates/agent-core/src/host.rs), [policy](../crates/policy/src), [ledger](../crates/chats/src) | Strict reads, cancellation, denial, changed arguments, duplicate prevention and uncertain receipts |
| Site knowledge, extraction and Jev (8–9, 12) | [Browsing](../crates/browsing/src), [Jev](../crates/shell/src/jev_learning.rs), [watches](../crates/shell/src/watcher.rs) | History, bookmarks, focus sites, playbooks, extraction, comparison, monitoring and model routing |
| Native polish and resilience (10–11) | [Desktop controller](../beam/lib/unibrow/desktop.ex), [GPUI shell](../crates/shell/src) | Media, input, shortcuts, rendering, worker loss and restoration |
| Conversations and model selection | [Backends](../crates/shell/src/backends.rs), [chat sessions](../crates/shell/src/background.rs) | Claude Code, Codex, OpenCode and Anthropic API, streaming, stop, steering, recap and saved chats |
| Home, settings and workspace | [Home bridge](../crates/shell/src/home_bridge.rs), [desktop recovery](../crates/shell/src/desktop.rs) | Home commands, selected model, drafts, workspace files and trace |
| Optional services | [Google](../crates/rails/rail-api/src), [MCP](../crates/rails/rail-mcp/src), [commerce](../crates/rails/rail-commerce/src) | Configuration, consent, least access, approvals and unresolved actions |

The map tracks existing implementations. The evidence above covers selected end-to-end paths. See the [browser](BROWSER_AGENT_ROADMAP.md), [chat](CHATS_ROADMAP.md) and [Home](HOMEPAGE_ROADMAP.md) roadmaps for individual features. Earlier limitations include CEF spellcheck, picture-in-picture, DevTools, GPU presentation and part of Jev phase 12.4.

## Repeat the agent check

Use a Linux Wayland session with Python 3, Xwayland, xdotool and the reference mise runtimes from the [workspace guide](BEAM_WORKSPACE.md). The [runner](../crates/evals/beam_agent.py) starts a private X display and a local HTTP server. It creates a temporary home, replaces Claude Code with a streaming test process and supplies dummy OAuth configuration. Its [Elixir driver](../crates/evals/beam_agent.exs) attempts tab changes during approval. The tests exercise the actual shell, ToolHost, SQLite databases and Chromium. They use synthetic keystrokes.

```sh
cargo build --locked -p shell
python3 crates/evals/beam_agent.py
scripts/beam test
cargo test --workspace --locked
python3 -m unittest discover -s crates/evals -p 'test_*.py'
scripts/beam unibrow.browse --check
scripts/beam unibrow.browse --check-live
scripts/beam unibrow.trial --demo --probe --buffered --recovery --seconds 1
```

On 21 December, 416 Rust, 19 Elixir and 28 Python tests passed. The three ignored Rust cases use live Jev, Allbirds and the Zinc sandbox. The local workspace, public HTTPS example split and disposable recovery trial passed at 1× and 2× under Weston. The recovery trial deliberately stops a renderer and a worker. An unresolved action must stay in review.

## From preview to daily use

1. Run the [provider matrix](RELEASE_CHECKS.md#v1--compare-providers) against the candidate and exercise each configured provider through the Elixir window. Verify streaming, stop, steering and resume. Check Home, Jev, watch delivery and account consent with test accounts. Review actual service receipts and cancellation before allowing live errands.
2. Verify the [permission and recovery cases](USER_CONTROL.md), including a changed destination, interrupted submission and an unresolved receipt after restart. Retain the shared broker for every new effect. Before adding direct OTP page actions, prove document scope, stale-reference rejection and human takeover in [stage 3](BEAM_ROADMAP.md#3--restrict-agent-actions).
3. Complete physical typing, IME, resize, presentation timing and renderer isolation checks from the [engineering roadmap](BEAM_ROADMAP.md). Repeat the caption workflow on a permitted live page.
4. Follow the [release checks](RELEASE_CHECKS.md) for seven reviewed nights, 30 volunteer errands, recovery rehearsal and sign-off. Keep the regular launcher available. To switch back, quit the preview and start the regular browser. Check any pending receipts before retrying an action. The profiles keep independent history and cookies.
