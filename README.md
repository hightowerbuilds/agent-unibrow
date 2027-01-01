# agent-unibrow

A GPUI desktop shell where Claude handles email, orders, purchases and browsing
as one conversation. The web engine is one tool ("rail") among several; most
tasks route to APIs and never touch a web page.

## Release status

**Hold for daily use · 17 December 2026.** Three backends passed the pilot checks.
The direct Anthropic API still needs testing, followed by seven reviewed nights
and 30 volunteer errands. See the [release review](docs/unibrow-release.html),
[roadmap](docs/unibrow-roadmap.html), [pilot notebook](docs/unibrow-pilot.html)
and [qualification and rollback instructions](docs/RELEASE_CHECKS.md).
A four-week [real-site trial](docs/SITE_TRIAL.md) is planned but shelved.

## Elixir browser workspace

Launch the [persistent Linux workspace](docs/BEAM_WORKSPACE.md) from the repository root.

```sh
cargo build --locked -p shell
scripts/beam unibrow.browse
```

Press **Alt+1** to chat and **Alt+7** to select a model. Elixir restores the
tabs and split layout. The native shell runs the original agent, approval
cards and history in a separate profile. To enable desktop files, commerce,
and configured Google and MCP services, launch with
`scripts/beam unibrow.browse --connected`. Review the
[permissions and setup](docs/BEAM_WORKSPACE.md#choose-a-launch-mode) first.

The [agent migration map](docs/BEAM_AGENT_MIGRATION.md) lists restored features,
test results and remaining release checks. See also the
[engineering roadmap](docs/BEAM_ROADMAP.md), [three-pane demo](beam/README.md)
and [pilot measurements](docs/BEAM_RESULTS.md).

## Layout

```
crates/
  shell/            GPUI app: conversation, content area, trace pane, approvals
  agent-core/       Claude session loop, tools, streaming
  headless/         unibrow-mcp, a standalone MCP server over stdio
  router/           Tool and Rail traits, tool registry, shared site keys,
                    tool-input checks and the isolated-instance check
  policy/           Approval rules, always-allow list, site scope, spend limit, per-turn caps
  trace/            Append-only action log
  page-model/       A11y tree + DOM + screenshot → structured input
  evals/            Replayable task fixtures
  browsing/         History, focus sites, watches, and site maps
  chats/            Saved chats, the operation ledger and the file change log
  rails/
    rail-api/        Gmail and Google Calendar
    rail-commerce/   UCP catalog and carts, ACP and UCP checkout sessions
    rail-browser/    Embedded engine (CEF), last resort
    rail-files/      Files on the user's computer: read, search, write, edit, move, Trash
    rail-mcp/        Tools from user-configured stdio MCP servers
```

Microsoft Graph and Plaid are planned for `rail-api`.

Dependencies point one way: shell → agent-core → router ← rails. The `Tool`
and `Rail` traits live in `router`; the shell constructs each rail and
registers it, so no rail knows about another.

## Milestones

- **M0** Shell skeleton: three-pane GPUI window on macOS and Linux.
- **M1** Agent core + Gmail rail: draft replies, every tool call in the trace.
- **M2** Embedded engine + page model.
- **M3** Commerce and purchase controls. UCP supports shopping with merchant checkout. The [opt-in ACP client](docs/ACP.md) supports checkout sessions and a wallet adapter tested against local fixtures. Live provider qualification remains open.
- **M4** Long tail via browser, auth handoff, evals, Plaid. Plaid is not started.

The full list of browser-agent capabilities, phased, is in
[docs/BROWSER_AGENT_ROADMAP.md](docs/BROWSER_AGENT_ROADMAP.md). The home page
has its own: [docs/HOMEPAGE_ROADMAP.md](docs/HOMEPAGE_ROADMAP.md).

## Using it

While a chat is running, choose **New chat** or another chat in the strip.
Each running chat keeps its own tabs, conversation and approvals. Select the
chat marked as waiting to review a request. These panes share your signed-in
accounts and files. Only the foreground tabs reopen after a restart.

When a message needs a sharing decision, a panel above the chat input shows
the selected model and what will be shared. Scroll
the details as needed. **Send** and **Cancel** stay visible. Cancel restores
your message for editing.

Permission requests slide up above the chat input, one at a time. Scroll through
the details, then choose **Deny** or **Allow once**. A separate **Always allow**
option shows its scope when available. Click a thumbnail to inspect the screenshot.
**Esc** closes the preview without answering. For keyboard review, press **F6**,
use **↑/↓** to scroll, **I** to inspect an image, **Tab** to switch from Deny to
Allow once and **Enter** to confirm. **F8** toggles large text.

Ask for a web playlist, for example “Queue a live video on YouTube, then a
Bandcamp track, then a Spotify song.” Review up to 30 titles and sites in
**Queue**. **Play** opens a tab. The queue highlights the current item and
advances when the page reports that its main HTML player ended. Use **Next**
to skip an item or **Stop** to pause the embedded player and clear the queue.

Some sites need sign-in or a manual start. Leaving the reviewed page stops
automatic advancement. Press **Play** to retry in a new tab. This Linux build
lacks Widevine for [Spotify protected playback](https://support.spotify.com/us/article/web-player-help/).
**Open in browser** opens that item in your default browser. Control external
playback there and advance the queue manually.

Unibrow blocks ads and trackers with EasyList and EasyPrivacy. The shield in the toolbar
shows how many were blocked on the page. Click it to allow ads on that site, or turn
blocking off under **Settings → Preferences**. On a page with a saved login, **Fill login**
fills it in for you to submit. After you sign in somewhere new, Unibrow offers to save the login.
**Settings → Credentials → Import CSV** brings in passwords
exported from Chrome, Firefox, Bitwarden or 1Password. Chrome extensions aren't supported.
[Privacy](docs/PRIVACY.md#ad-blocking-and-saved-logins) covers what is stored and sent.

Open **History → Activity** or press **Alt+9** to see your time, pages and top sites in charts,
and ask Jev what stands out. It's counted on your computer, on by default, and can be turned
off under **Settings → Preferences**. [Privacy](docs/PRIVACY.md#your-activity) explains what is
kept and what a question to Jev sends.

Open **History → Ad profile dashboard** or press **Alt+8**. Try the fictional sample and
choose **Ignore cart views** to see how a single detail changes which example ads match.
**Privacy & sites** enables optional local collection for seven stores. Collection starts
off and ignores past history. [Privacy](docs/PRIVACY.md#local-ad-profile) explains what
gets saved, which visits count and how to delete the profile.

Agents now ask for approval on each history search, site map and tab history request.
Approving one of these requests gives no access to the ad profile.

See [Repeat visits](docs/REPEAT_WORKFLOWS.md) for dated supplier quotes,
watch recovery, order shortcuts and the measured cost of each route.

Each chat keeps its own agent and model, shown under its title on its tab. **+ New**
starts a chat with the current one's model, and **▾** beside it lets you pick another.
The **Model** button at the bottom changes the chat you're in. A working chat carries on
while you use another.

Open **Settings** with **Alt+7**. **Models** selects the agent and model for this chat.
**Credentials** shows setup status without exposing keys. **Explained**
(**Alt+5**) includes the in-app guide and shortcuts.

In **Preferences**, set the default homepage to a website or `about:blank`
and press **Enter** or **Save**. The page opens at startup, in new tabs and
when you close the last tab. **Reset** restores Unibrow Home. The same page
also controls large approval text, the built-in Home theme and spacing,
and the sidebar width.

Under **Settings → Preferences → Sidebar**, choose **Left** (the default)
or **Right**. Drag the edge facing the page to adjust the width. The app
remembers the position and width between launches.

Turn on **Overlay sidebar** to keep the page at
the same width while opening, closing or dragging the sidebar. The page
shows through with a light blur. Press **Ctrl+B** to reveal the covered
area. With the setting off (the default), the page resizes to fit.

A bar above the tabs says who has the page: the agent working ("Agent has control", with
Take over and Stop), the agent waiting for you ("Your turn", with what to do and Done),
or you after taking over ("You have control", with Continue). Icon-only buttons show
their name when you point at them or reach them with Tab.

**Studio** (Alt+6) records the active HTTP or HTTPS page, including visible private
text. In a split it captures only the focused pane. Choose **Record active tab**,
then **Stop and save** in Studio or **Stop** in the toolbar. The finished video
opens in a new tab. Select it in Studio to replay it after a restart.

**Ask the agent for a walkthrough** opens chat. Describe the demonstration, then
review the site before approving capture. The agent uses `browser_record` to start
and stop. Switching tabs, changing origin or reaching five minutes ends capture.
Agent recordings also stop when the turn ends. Wait for saving to finish before quitting.

**Make a YouTube report** in Studio opens a draft. Add a topic or links and send
it. For each excerpt the agent opens a public YouTube watch page in the foreground
and asks to use `studio_clip`. Review the video and time range. Approve only
material you may reuse. Keep the player fully visible at normal speed. Studio
seeks, plays and pauses it, recording 1–20 seconds of the visible player at a
time. Overlays can appear in the recording. The agent receives four sampled
frames and any visible captions, with no source audio or speech transcription.
The source stays open for the next take. Switching tabs or pressing **Cancel**
discards the current take. This workflow excludes live streams, ads and protected
video. Open Shorts as ordinary watch pages when available.

The agent can use `studio_report` to order, repeat and trim up to 20 saved cuts
(0.5–60 seconds each, five minutes total). Start offsets are relative to each local
recording. Review the edit list and original captions before rendering. A new
silent 720p WebM opens in a tab. YouTube clips retain a source link and adjusted
timestamp in the video as long as their generated filenames are intact. The
original files stay in Studio. For spoken commentary, select a Garble voice
before starting or choose **Narrate** on the finished report. Report editing
needs FFmpeg with drawtext and libvpx, GNU timeout and ffprobe.

**Garble voices** in Studio lets you name and describe a voice. Choose **Create and preview**
to save a local sample and select that voice. Preview any saved voice or click its name
to change the selection. Use **Narrate** beside a recording to write up to 1,600 characters
or ask the agent to draft a script. The agent uses `studio_narrate` and needs fresh script
approval. The copy uses the selected voice as its only audio track. Speech begins at the
start and Studio holds the final frame if the script runs longer. The original stays intact.

Narration requires local Garble with its VoxCPM2 engine, GNU timeout, ffprobe and
FFmpeg with libopus. Studio looks for Garble in `~/Apps/Garble/garble`,
`~/.local/bin/garble` and then on PATH. Wait for rendering to finish before quitting.

Studio requires FFmpeg with libvpx on PATH. It saves silent VP8 WebM at 12 fps
in the profile’s `Videos` folder. Recordings are local files and remain after
chat deletion. Avoid recording sign-ins, payment details or other sensitive pages.

From Home, choose **Settings and files → Open saved files** to open this profile's
folder in your file manager. The [Elixir launch modes](docs/BEAM_WORKSPACE.md#choose-a-launch-mode)
use separate folders. The original browser uses `~/Desktop/unibrow-workspace`.

Each folder contains `Screenshots` (the toolbar camera), `Videos`, `Downloads`, `Pages` (PDFs and
HTML pages created with `page_save`), `Chats` (Markdown exports) and `Files` (where the
agent can create new files without asking). The agent can save screenshots with
passwords and card numbers masked.

**Jev** has its own page under **Models**, next to **LLM**. Jev is a decision model: it
picks an answer and says how sure it is, and doesn't write prose. On an open website it
offers four jobs, each with examples to tap. **Find** quotes the part of the page that answers
a question, and **Show on page** scrolls to it. Asked what the page is about, it gives the kind
of page, its title and the passage that describes it best; when unsure, it shows the closest
part and says so. Of a very long page it reads the start and the parts closest to the question. **Check** says how likely the page is to want
money or personal details, charge again later, rush you or be a scam. **Pick** chooses the
links that best fit what you want. **Decide** chooses between options you type, or yes and no,
and reads no page. Your LLM chats can ask Jev too: it reads the pages and returns only the
passages that answer, which saves them tokens. A blue Jev card asks you before a page that looks private, such as mail or banking, goes to Jev. Switch that off on the same page. Percentages are Jev's estimate and can be wrong. **Learned sites** holds the sites it can search and check prices on. Chats under
LLM are always answered by the model on their tab.

**Long Cron** holds the pages Unibrow checks for you. Press the bell in the toolbar and choose
**Price drops**, **Back in stock** or **Price changes**. The app reads the page straight away, says
what it found, then checks it every hour while it is open, without using a model. For anything
else, such as a word appearing on a page, ask in a chat. **Bookmarks** are under **History**.

**Pop out** (the diagonal arrows at the top of the sidebar, or Ctrl+Shift+B) turns the sidebar into a tab in
the tab strip, next to your web tabs, with every open chat side by side. Drag the strip between
two chats to resize them, double-click it to make them all equal, and click a chat to write in
it. Chats that are working keep updating in their columns. History and the rest open there too.
The Sidebar tab's × returns it to the selected sidebar layout.

**Change log**: every file the agent changes is kept with the message that asked for it.
A strip after each reply lists the changes with Undo, and History → Changes shows all of
them and which chat made each (undo only touches files still as the agent left them).

**Decision gate**: with a Jev key saved (see Focus sites below), every click, Enter and
submit is first judged by Jev in about a tenth of a second: would it pay now, send or
publish something, or delete or change something stored? A likely yes puts an approval
card up with the probabilities on it, even when the button says only "Continue" or "Go".
The word rules still apply on their own, so Jev can only add asks, never remove one.
After an approved action, Jev reads what changed and the result carries a "Verify (Jev)"
line: took effect, failed, or no clear sign yet (in which case the agent is told not to
assume and never to repeat it). Before claiming something was sent, paid or saved, the
agent calls `browser_verify` with the claim and gets whether the page supports it. Decision
scores are stored alongside the chat trace in `*.decisions.jsonl`.

To translate an article, open it and enter `/translate English` (or another language) in chat. The selected agent extracts the article and returns the translation in the conversation.

**Shopping over ACP** is available in the Connected Elixir workspace for configured merchants. [Setup and payment boundaries](docs/ACP.md) cover merchant discovery, checkout sessions, one-time approvals and receipt verification. ACP is off by default.

**Shopping over UCP**: stores that publish a Universal Commerce Protocol manifest (most
Shopify stores do) can be shopped without their web pages. `shop_discover` says whether a
store does; `shop_search` and `shop_product` find products and variant ids;
`shop_cart_create` and `shop_cart_update` hold items and quote totals; `shop_checkout_start`
opens a checkout session and returns the page where you pay. For UCP, the agent opens
that page in the browser and you finish on the store's own
checkout, with the purchase approval card and spending limit. Stores fetch the app's agent
profile (`crates/rails/rail-commerce/profile/ucp.json`) before answering, so it has to be
hosted at a public HTTPS URL. It lives at https://www.hightowerbuilds.com/.well-known/ucp; `UNIBROW_UCP_PROFILE` overrides.

**Checkout simulations** use separate tools. Experiment offers
`shop_amazon_sandbox` with a ten-character ASIN, quantity and USD ceiling
in cents. Review the [data sent to Zinc](docs/PRIVACY.md#playlists-trial-notes-and-commerce-simulations)
before approving. A simulation receipt cannot confirm a real payment.

The isolated test store exercises a subset of [ACP](https://github.com/agentic-commerce-protocol/agentic-commerce-protocol/tree/main/spec/2026-04-17)
and [UCP](https://ucp.dev/2026-08-25/specification/shopping/checkout/mcp/).
It issues short-lived, single-use test tokens after approval and verifies the
receipt against the quote. The local merchant and payment provider are fixtures.
Run these cases in a graphical test session with a configured agent.

```sh
python3 crates/evals/run_evals.py delegated-acp-approve delegated-ucp-approve delegated-ucp-deny ucp-pay-asks
```

**Sessions**: when a site signs the user out, sends the agent to a sign-in page, or says
the session expired, the page carries a "Session:" note saying so, how to sign in (a
saved login through the app, or a handoff to you) and which page to go back to. The agent
is told to say so plainly rather than retry.

### Frames

Right-click another tab and choose **Join tabs** to create your first frame.
Use **Join group** or Ctrl+click to add pages, up to five per frame.

Each frame has a numbered label in the tab bar, followed by its own tabs.

- **◫+** at the end of the tab bar makes a new frame from two ungrouped tabs,
  starting with the current tab if it's ungrouped. If needed, Unibrow opens new tabs at your homepage.
- To choose both pages yourself, select an ungrouped tab and Ctrl+click
  another ungrouped tab.
- Click a frame's label to return to its last focused page. Each frame has its own
  color. Clicking one of its tabs opens the frame and focuses that tab.
- Right-click or double-click a label to rename the frame, or right-click one of its
  tabs and choose **Rename frame**. Enter a name up to 48
  characters and press Enter. Escape cancels. Clear the field and click
  **Save** to restore the numbered label. You can also ask the agent to
  rename a frame by number or by one of its pages. It can rename a background
  frame without changing your active page or layout.
- Drag a tab from the top strip or a page's header onto a frame label.
  The moved page opens in that frame. Moving one page out of a pair
  leaves its partner open as a solo tab. Full frames reject the drop.
- Click the arrow on a label, or right-click a tab and choose **Collapse
  frame**, to fold the whole frame into its label. Click
  the label to open the frame and its arrow to show its tabs again. You can still
  drop tabs on it, and its speaker mutes every page in the frame.
- **Separate tab** removes one page. **Close split view** dissolves the
  current frame. Both leave the pages open.

The dots at the top right show one dot per pane. Choose columns or rows
for two tabs. With three to five, you can also choose a grid or a larger
pane on the left, right, or top. Unibrow remembers the layout for each
group size. Click a pane to focus it. Drag the vertical divider between
joined pages left or right to resize them. Double-click a divider to
restore equal column widths. Each frame keeps its own layout and widths.

The agent can use the same layouts. Try either request in chat.

- “Open these four URLs in a square, in the order I give them.” Paste the
  four links. The first two go across the top, the next two across the bottom.
- “Keep this article on the left. Play BBC News and Sky News live on YouTube
  stacked on the right, both muted.” The agent can check the players without
  moving focus off the article. Some channels may be offline or require sign-in.

`browser_tabs` accepts a split with ordered panes. Each pane can open a URL or
reuse a tab ID. Setting `muted: true` silences that tab before loading the site.
Click the crossed-out speaker on the tab to hear it. The tab list reports pane positions,
mute and detected media playback. `browser_view_tabs` shows several pages at once.
With session recovery enabled, restoring tabs also restores frames, divider widths,
collapsed frames and mute settings. It does not replay the agent's clicks.

## Run

For Linux development, run `./dev` from the checkout. It opens **Agent-Unibrow · Development**
with a separate data folder at `~/.local/share/agent-unibrow-dev` and the Experiment
profile's tool restrictions and keyring settings. It uses `.cef/nightly-codecs`
when available, unless you specify `CEF_PATH`.

Saving files in `crates/shell/home/` refreshes open Home and Settings pages
in place. Rust and Cargo edits rebuild the app. A successful build restarts
the window and interrupts active work. A failed build leaves the previous
window running. Close the window to stop watching.

On Linux x86-64, see the [desktop guide](docs/DESKTOP.md) for prerequisites,
the optional codec build, shortcuts, recovery and measured performance.

```sh
cargo run -p shell --locked
```

The first build downloads stock CEF 158.0.7 under `.cef/`. To make a
movable application directory, run `python3 scripts/linux-package.py target/unibrow-linux`.
For AAC audio and H.264 playback, the package script recognizes a configured
[codec-enabled runtime](docs/DESKTOP.md#video-and-audio) in `CEF_PATH` or `.cef/nightly-codecs`.
Home opens with **Ask the agent** above **Recent** and **Focus sites**.
Press **Ctrl+L** to enter a web address or search term.

Use `cargo run -p shell -- --experiment` for a separate, persistent browser
profile. The window is titled **Agent-Unibrow · Experiment**. Its cookies,
saved site logins, chats, history, file workspace and policy live separately
from the daily profile. On Linux its data directory is
`~/.local/share/agent-unibrow-experiment/`. CLI agents still use their
configured accounts. Jev can use its configured model key.
Gmail and Calendar tools are disabled in this profile.

Under **Models → Permissions**, **Strict reads** limits agent requests to the
open focus page in a fresh, read-only session. **Normal reads for next task**
restores normal tools and approval checks once. **All chats** includes
inactivity limits and permanent deletion. See [Privacy](docs/PRIVACY.md)
for sharing choices, local storage, profile boundaries and test coverage.

### Agents

Pick one in the bar at the top of the conversation pane (saved in
`~/.config/agent-unibrow/settings.json`):

| Agent | Runs | Signed in with |
| --- | --- | --- |
| Claude Code (default) | `claude -p`, one long-lived process | your Claude subscription |
| Codex | `codex exec --json`, resumed per message | your ChatGPT sign-in |
| OpenCode | `opencode run --format json --standalone` | a provider from `opencode auth login` (set `opencode_model`) |
| API key | Messages API directly | an Anthropic API key |

The CLI agents get the app's tools from a local MCP server
(`127.0.0.1`, random port, per-launch bearer token). Their own built-in
tools (shell, file editing, browser) are switched off, so they can only act
through the app. Every tool call, from any agent, goes through the same
policy and approval cards, and shows in the trace.

The app only runs the `claude` command; it never reads or reuses Claude's
sign-in. OpenCode can't use a Claude subscription (Anthropic doesn't allow
subscription sign-ins in third-party tools), and its free models refuse
requests that don't come from OpenCode's own app.

### Use Unibrow tools from an MCP client

Build the standalone server on Linux and inspect the tools available to your profile.

```sh
cargo build --locked -p headless
./target/debug/unibrow-mcp --tools
```

Set the client's stdio command to the absolute path of that binary, without
arguments. It offers the clock, configured Google accounts and shopping
through checkout links. The user completes payment. Strict reads require
a focus page, so the server offers no tools in that mode.

Use a client you trust to present approval prompts and relay your answer.
If a call needs approval and the client lacks elicitation support, the server
refuses it. The desktop app and the server share saved policy settings.
The server resets turn limits after 60 seconds idle. It keeps an audit file
instead of a chat ledger. See [MCP privacy](docs/PRIVACY.md#mcp-tools).

### Use an existing MCP server in the desktop app

Save a file like this at `~/.config/agent-unibrow/mcp-servers.json`,
substituting the path to a trusted local executable.

```json
{
  "mcpServers": {
    "notes": { "command": "/absolute/path/to/notes-mcp", "args": [] }
  }
}
```

Restart the app. Each configured command starts in the background and can
receive an optional `env` object of string values. When discovery finishes,
the next normal turn can use up to 30 tools per server, with names like
`mcp_notes_find`. Check the trace for startup errors. Isolated profiles
skip these commands. The app trusts the server's `readOnlyHint` to run
reads without asking. Other calls require approval unless you have allowed
that tool on that server.

### Setup

- **Gmail and Google Calendar**: create a Google OAuth client of type *Desktop
  app* with the Gmail API and the Google Calendar API enabled and yourself as
  a test user, then save its JSON as `~/.config/agent-unibrow/google_client.json`.
  The first Gmail or Calendar tool call opens the consent screen; the refresh
  token is stored in the keyring. A sign-in from before calendar access was
  added asks once more, the first time the agent uses the calendar.
- **API key agent only**: set `ANTHROPIC_API_KEY`, or paste a key into the app
  when it asks (saved to the GNOME keyring).

`cargo test --workspace` includes UI tests (`crates/shell/src/ui_tests.rs`) that open the
real shell view in a GPUI test window and click its buttons where they are drawn: Learn
with Jev, the Settings pages, the control bar at narrow and full widths, and the names of
icon buttons on hover and keyboard focus. They need no browser, key or network.

Run the browser-agent eval suite (real agent turns on hidden, isolated
instances against the local test pages in `crates/evals/fixtures`):

```
cargo build -p shell
python3 crates/evals/run_evals.py          # or name cases: ... tabs widgets
```

For a shorter smoke run, these challenges cover browsing in a split pane while
the agent works, saving a quote from a downloaded CSV, recovering from a broken
link, and filling a multiline lesson plan.

```sh
python3 crates/evals/run_evals.py split-pane-browse-alongside-agent download-price-quote dead-click fill-form
```

Smoke-test an agent without the UI (clock tool plus a fake send that waits for
approval and is denied):

```
cargo run -p agent-core --example headless -- claude_code "What time is it?"
```

Traces are written to `~/.local/share/agent-unibrow/traces/` (one JSONL file
per chat, reopened across launches). Each chat also has its own decision
log and screenshot directory. Older timestamped session logs remain in the same folder. Send approvals marked "always allow" are kept in
`~/.config/agent-unibrow/policy.json`.

### API-key agent settings

`claude-opus-5-5` at `high` effort with adaptive thinking, streaming, prompt
caching, server-side refusal fallbacks (`fallbacks: "default"`), and progress
notes between tool calls (`thinking.display: "updates"`). See
`crates/agent-core/src/client.rs`.

GPUI is pinned to an exact version (`=0.2.2`); upgrade deliberately.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.
