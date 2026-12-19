# Chats and steering roadmap

Conversations that survive crashes, more than one of them, and a way to
talk to the agent while it's working.

Status: ✅ **COMPLETED** (built and tested) · ◐ partial · todo.

## How it fits together

- **Store.** A `chats` crate keeps every chat in SQLite
  (`~/.local/share/agent-unibrow/chats.sqlite3`, WAL). Each message is
  written when it appears. The app checks streamed sentences before display
  and periodically saves the displayed reply. A crash can lose a buffered
  sentence. [User Control](USER_CONTROL.md) describes the independent
  action record and recovery checks.
- **Resuming.** Every backend already keeps a conversation the model can
  pick up: Claude Code's session (`--resume`), Codex's thread
  (`exec resume`), OpenCode's session (`--session`), and the API backend's
  message list. The backend reports that handle as it changes; the chat
  stores it. Reopening a chat restarts the agent with it, so the model
  remembers everything, not just what's on screen.
- **Recap fallback.** If the handle can't be used (the chat was with a
  different backend, or the session is gone), the next message carries a
  recap of the chat so far.
- **Background agents.** Switching away from a running agent keeps its tabs,
  approvals and conversation together. The chat strip shows which agents
  are working and which need input. Select a chat to review its requests.
- **Steering.** Every tool call goes through the app's `ToolHost`, for all
  four backends. Messages typed while the agent works are queued there and
  attached to the next tool result, so the model reads them mid-task and
  can change course. If it's only writing its answer, they go in as the
  next turn as soon as that answer ends.

## Phase C1: Chats that persist

### C1.1 Chat store — ✅ **COMPLETED**
- `chats` crate: chats (title, created, updated, open, last active,
  backend, resume handle) and items (kind, text, time), append-only.
- Streaming text updated in place at most once a second, and on every
  boundary (tool call, note, end of turn).

### C1.2 Resume handles from every backend — ✅ **COMPLETED**
- `AgentEvent::Resume(json)` from Claude Code (session id), Codex (thread
  id), OpenCode (session id), API (message list after each turn).
- `agent_core::spawn(.., resume)` starts a backend on that handle.
- A resume that fails (session deleted) reports `ResumeFailed`; the app
  resends with a recap.
- Tested end to end with Claude Code (`chat-survives-crash`). The Codex,
  OpenCode and API handles are saved and passed back the same way, but no
  eval runs on those backends yet.

### C1.3 Reopen on launch — ✅ **COMPLETED**
- The app reopens the chats that were open, on the one last used.

## Phase C2: Many chats

### C2.1 Chat strip — ✅ **COMPLETED**
- Open chats as tabs above the conversation, with + for a new chat and ×
  to close one (closing keeps it in the list).
- Titles come from the first message.

### C2.2 All chats — ✅ **COMPLETED**
- A list of every chat, newest first, to reopen one; delete with a
  confirm click. Deletion also removes linked traces, decision records,
  screenshots, resume handles and undo history. See [Privacy](PRIVACY.md)
  for inactivity limits and the data that remains.

### C2.3 Switching — ✅ **COMPLETED**
- During an agent turn, use **+ New** or choose another chat in the strip or All chats. Each concurrent chat keeps a separate browser pane, agent, draft, trace and approval queue. A dot marks an active task and **Your turn** marks a pending approval or handoff. Switch back to review or stop it. Close a chat after its work has finished.
- Idle switches to a saved chat resume its provider session as before. A pending local order, Jev request or review must finish before leaving. Browser cookies, file workspace, accounts, policy and provider quota are shared. On exit, tasks are cancelled. Only the foreground pane participates in desktop tab recovery.
- Backend switches keep the chat; review any recap before sending it. Strict reads start fresh.

## Phase C3: Steering

### C3.1 Type while it works — ✅ **COMPLETED**
- The chat box stays open while the agent works ("Steer: add to what
  it's doing…"). Enter queues the message; it shows in the chat marked
  "queued" until the agent receives it, then "delivered".

### C3.2 Delivered mid-task — ✅ **COMPLETED**
- Queued messages ride along with the next tool result, framed as the
  user's words sent mid-task. The system prompt tells the model to act on
  them right away; they may change or cancel the plan.
- A change of plan interrupts a browser wait and withdraws pending
  approvals. Queued calls carry their original turn and instruction
  revision. An older call cannot use an approval or take a message
  meant for the new plan.
- The API groups calls by model response. Claude Code and OpenCode
  also report response boundaries, so consecutive tool requests from
  the same response stay together. Codex supplies no such event here.
  Its checks apply to requests received by the local tool server,
  including concurrent requests and JSON-RPC batches.
- A step already underway can finish. Chat marks the instruction
  delivered too late for that step. Messages still queued when a reply
  finishes go into a follow-up turn.

### C3.3 Interrupt and send — ✅ **COMPLETED**
- "Interrupt" stops the current step and sends the message as a new turn
  at once, for when waiting for the next tool call is too slow.

### C3.4 Evals — ✅ **COMPLETED**
- `steer-mid-task`: during a 12-second wait the user changes the goal; the
  model must drop the original plan (no scroll) and answer the new one.
- `stop-approval-restart` checks both sides of a restart. Stop at the
  purchase prompt, reopen the same chat and read the order number.
  Neither turn may scroll. No purchase or stale prompt may resume.
- `chat-survives-crash`: the app is killed (SIGKILL) after the first
  reply; relaunched on the same data, it reopens the chat on the same
  Claude Code session and remembers a code word from before the crash.

## Later

- Browser pane isolation check: `python3 crates/evals/background_chats.py`.
- ✅ **COMPLETED**: rename chats (double-click the title), search across chats (All chats), export a chat to Markdown.
- Per-chat trace files are stored under `traces/chat-<id>-<key>.jsonl` and reopened when switching back to a chat. The file key keeps a new chat separate if SQLite reuses a deleted chat's numeric ID.
- ✅ **COMPLETED**: the change log (DeltaDB-style, step 1). Every change the
  file tools make (create, replace, edit, new folder, move, delete to the
  Trash) is kept in `chats.sqlite3` (`file_changes`) with the chat and the
  user's message it answered, the old contents of replaced files (up to
  5 MB), and an operation id: this install's replica id and a Lamport
  clock value, which chat items get too. A strip after each turn lists its
  changes with Undo; History → Changes lists all of them with their chat
  (blame) and Undo for one. Undo (`rail_files::undo`) only takes a change
  back if the file is still as the agent left it, never erases, and is
  logged itself; the agent hears about undone changes with the next
  message. Eval `change-log-undo`.
- ✅ **COMPLETED**: change log, step 2: playbook versions. Each save keeps
  the old steps as a numbered version, a removed playbook keeps its last
  version, every replay records the version that ran, and any version can
  be restored from the site view (browsing's `playbook_versions`; eval
  `playbook-versions`). New trace records share the chat operation clock. Older trace lines remain readable without IDs. Playbook versions use a separate replica and clock in the browsing database, including migrated versions.
