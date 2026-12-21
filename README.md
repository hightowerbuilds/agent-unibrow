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

## Layout

```
crates/
  shell/            GPUI app: conversation, content area, trace pane, approvals
  agent-core/       Claude session loop, tools, streaming
  router/           Intent → rail selection (Rail trait); shared site keys,
                    tool-input checks and the isolated-instance check
  policy/           Approval rules, always-allow list, site scope, spend limit, per-turn caps
  trace/            Append-only action log
  page-model/       A11y tree + DOM + screenshot → structured input
  evals/            Replayable task fixtures
  browsing/         History, focus sites, watches, site maps and playbooks
  chats/            Saved chats, the operation ledger and the file change log
  rails/
    rail-api/        Gmail and Google Calendar
    rail-commerce/   Shopping over UCP (Shopify stores): catalog, carts, checkout sessions
    rail-browser/    Embedded engine (CEF), last resort
    rail-files/      Files on the user's computer: read, search, write, edit, move, Trash
```

Not built: Microsoft Graph and Plaid (planned for `rail-api`) and an
aggregator rail for Amazon (Zinc, Crossmint).

Dependencies point one way: shell → agent-core → router ← rails. The `Tool`
and `Rail` traits live in `router`; the shell constructs each rail and
registers it, so no rail knows about another.

## Milestones

- **M0** Shell skeleton: three-pane GPUI window on macOS and Linux.
- **M1** Agent core + Gmail rail: draft replies, every tool call in the trace.
- **M2** Embedded engine + page model.
- **M3** Policy layer + commerce and aggregator rails; first one-step purchase. Policy is done; the commerce rail shops Shopify stores over UCP (catalog, carts, checkout sessions), with payment on the store's own checkout in the browser. The aggregator rail is not started.
- **M4** Long tail via browser, auth handoff, evals, Plaid. Plaid is not started.

The full list of browser-agent capabilities, phased, is in
[docs/BROWSER_AGENT_ROADMAP.md](docs/BROWSER_AGENT_ROADMAP.md). The home page
has its own: [docs/HOMEPAGE_ROADMAP.md](docs/HOMEPAGE_ROADMAP.md).

## Using it

While a chat is running, choose **New chat** or another chat in the strip.
Each running chat keeps its own tabs, conversation and approvals. Select the
chat marked as waiting to review a request. These panes share your signed-in
accounts and files. Only the foreground tabs reopen after a restart.

Ask for a web playlist by genre or artist. The agent searches for non-Spotify
music pages and queues up to 30 tracks. Review titles and sites under
**Queue**, then press **Play**. A new tab advances when the main HTML audio
or video player ends. Use **Next** to skip a page or **Stop** to pause and
clear the queue. Navigating away cancels automatic advancement. Some embedded
players and sign-in pages need manual playback.

Open **History → Ad profile dashboard** or press **Alt+8**. Try the fictional sample and
choose **Ignore cart views** to see how a single detail changes which example ads match.
**Privacy & sites** enables optional local collection for seven stores. Collection starts
off and ignores past history. [Privacy](docs/PRIVACY.md#local-ad-profile) explains what
gets saved, which visits count and how to delete the profile.

Agents now ask for approval on each history search, site map and tab history request.
Approving one of these requests gives no access to the ad profile.

See [Repeat visits](docs/REPEAT_WORKFLOWS.md) for dated supplier quotes, playbook repair,
watch recovery, order shortcuts and the measured cost of each route.

The sidebar's **Settings** tab (Alt+7) has four pages: **Models** (which agent and model
do the work), **Credentials** (what is set up for each agent, Jev and Google, shown
as status only, never the keys), **Appearance**, and **Explained** (Alt+5), the in-app
guide: what the agent can do, how to ask well, approvals and Stop, what it won't do, and
shortcuts. Its example requests drop straight into the chat box.

Under **Settings → Appearance → Sidebar**, choose **Left** (the default)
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

Everything the app saves goes to one folder, `~/Desktop/unibrow-workspace`:
`Screenshots` (the toolbar camera), `Downloads`, `Pages` (pages saved as PDF, and HTML pages the agent wrote with `page_save`), `Chats`
(exported chats) and `Files` (new files the agent writes, the one place it may create
files without asking). The sidebar's **Workspace** tab (Alt+6) browses it, with
thumbnails, open, rename, delete (to the Trash) and show in the file manager. The agent
can save screenshots there too ("save a screenshot of this page"), with passwords and
card numbers masked.

**Pop out** (⤢ at the top of the sidebar, or Ctrl+Shift+B) turns the sidebar into a tab in
the tab strip, next to your web tabs, with chat, history and the rest at full size; the
Sidebar tab's × returns it to the selected sidebar layout.

**Change log**: every file the agent changes is kept with the message that asked for it.
A strip after each reply lists the changes with Undo, and History → Changes shows all of
them and which chat made each (undo only touches files still as the agent left them).
Playbooks keep their earlier versions too: saving one again, or removing it, keeps the old
steps, and the site's view in Focus can restore any version.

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

**Shopping over UCP**: stores that publish a Universal Commerce Protocol manifest (most
Shopify stores do) can be shopped without their web pages. `shop_discover` says whether a
store does; `shop_search` and `shop_product` find products and variant ids;
`shop_cart_create` and `shop_cart_update` hold items and quote totals; `shop_checkout_start`
opens a checkout session and returns the page where you pay. The app never pays over the
protocol: the agent opens that page in the browser and you finish on the store's own
checkout, with the purchase approval card and spending limit. Stores fetch the app's agent
profile (`crates/rails/rail-commerce/profile/ucp.json`) before answering, so it has to be
hosted at a public HTTPS URL. It lives at https://www.hightowerbuilds.com/.well-known/ucp; `UNIBROW_UCP_PROFILE` overrides.

**Sessions**: when a site signs the user out, sends the agent to a sign-in page, or says
the session expired, the page carries a "Session:" note saying so, how to sign in (a
saved login through the app, or a handoff to you) and which page to go back to. The agent
is told to say so plainly rather than retry.

**Split view** shows 2 to 4 tabs at once: Ctrl+click a tab, or use the toolbar's split
button. The agent can set one up and look at several open tabs at once
(`browser_view_tabs`) without switching away from the one it's working in.

## Run

On Linux x86-64, see the [desktop guide](docs/DESKTOP.md) for prerequisites,
the optional codec build, shortcuts, recovery and measured performance.

```sh
cargo run -p shell --locked
```

The first build downloads stock CEF 154.0.34 under `.cef/`. To make a
movable application directory, run `python3 scripts/linux-package.py target/unibrow-linux`.
On Home, open **Get started** and choose **Save sample quote** to try the
app without a provider account. Look for the $56.46 receipt in Recent chats.

Use `cargo run -p shell -- --experiment` for a separate, persistent browser
profile. The window is titled **Agent-Unibrow · Experiment**. Its cookies,
saved site logins, chats, history, file workspace and policy live separately
from the daily profile. On Linux its data directory is
`~/.local/share/agent-unibrow-experiment/`. CLI agents still use their
configured accounts. Jev can use its configured model key.
Gmail and Calendar tools are disabled in this profile.

Under **Focus → Safety**, **Strict reads** limits agent requests to the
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
