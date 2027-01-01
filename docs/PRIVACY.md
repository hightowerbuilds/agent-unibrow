# Privacy in Unibrow

[Roadmap · 03](unibrow-roadmap.html) · Checked 16 December 2026 on Linux

For a read-only question about one page, add its site to Focus and turn on **Models → Permissions → Strict reads**. To limit how long Unibrow keeps inactive conversations, open **All chats**. The default is **Forever**.

These controls apply to Unibrow. Visiting a site still contacts that site. A signed-in page can show personal details in its ordinary text. Review the page, URL and question before sharing.

## P1 · Choose what to share

A review card covers app-added chat recaps, translation and learned-site requests before they are sent. It names the agent or routing service, indicates page and attachment scope, and describes the additional context. Cancel or Escape returns the draft without submitting the request. Ordinary agent sessions can retain earlier exchanges. In normal mode the agent can receive focus sites, task and undo reminders and tool results. A recap review does not inspect everything a provider already stores.

### MCP tools

The desktop app starts commands in `mcp-servers.json` with your user
permissions and inherited environment. Only configure programs you trust.
Strict reads excludes their tools from the agent's normal restricted session.
The configured programs still start with the app. A server sees arguments
sent to its tools and the agent can see the results. The server itself
declares which tools are read-only. **Always allow this tool** covers
future arguments to the same server and tool, including different destinations.

The standalone `unibrow-mcp` server uses the client's approval interface.
The client can read tool results and supply approval answers. Use a trusted
client with the same care as an app connected to your accounts. The audit
file at `~/.local/share/agent-unibrow/unibrow-mcp-audit.jsonl` can include
arguments, approval text, decisions and result summaries. The app masks
common secret fields, but ordinary text can contain personal information.
The file is separate from chat retention. If the server cannot write the
audit file, it warns on stderr and continues.

### Playlists, trial notes and commerce simulations

Playlist pages contact each selected site. Spotify’s **Open in browser** action
passes the reviewed URL to the system browser, which has its own history and
account settings.

The optional `/trial` command records an outcome, site, errand ID and note in
the chat trace. It bypasses the model. Avoid private details in the note.
The [local report](SITE_TRIAL.md) groups counts by site code and errand ID.

In Experiment, approving `shop_amazon_sandbox` sends the Amazon product ID,
quantity, USD ceiling and a fixed fictional shipping address to the Zinc sandbox.
The tool accepts only test keys. The separate ACP and UCP delegated checkout
tests use a local merchant and synthetic tokens. UCP payments still happen
on the store's own page.

### Optional ACP checkout

In [Connected ACP mode](ACP.md), the selected merchant receives the item IDs
and, when configured, the public handler descriptor. A separate payments
mode can request a one-time token after approval. The wallet receives the
merchant and checkout IDs, amount limit, currency, handler ID and expiry.
The local trace can include quote, buyer and delivery details. Session
records persist under the profile to guard against duplicate purchases.

### Repeat visits

When you request a CSV quote, the current profile keeps the supplier URL, item name, first unit price and observation time in `quote_prices` in `browsing.sqlite3`. Clear browsing history to remove these comparisons. Downloaded files, saved quotes, chats and drafts have their own storage and deletion controls.

The [order shortcuts](REPEAT_WORKFLOWS.md#w4--check-an-order-or-prepare-a-reorder) read the open Focus page locally. The order number and result appear in the chat. Approved proposals are recorded in action history. Strict reads allows only the status shortcut. An order watch stores the URL, order number, latest value and check times. It revisits that URL with the profile's browser session while the app runs. Notifications can show the order number, status, source and time. Use Pause or Stop in Watches to suspend or remove it. Removing a Focus site does not delete a watch.

Questions asked in Models → Jev go to TypeSafe, the provider of Jev. **Find** and **Check** send the open page's visible text, and **Pick** sends the text of its visible links and what is next to them, each time you press them. **Decide** sends only what you type. Naming a learned site can send search results or a product page from it. Questions and answers on that page stay in window memory. The local trace keeps the answers.

Your LLM chats can also ask Jev about pages (`jev_ask`), on by default when a Jev key is saved. Each question sends the visible text of the page it is about, and the question, to TypeSafe. The agent gets back only the passages that answer, so less of the page reaches the agent's own provider. It can ask about the open page or load others in the background, signed in as you are. Before anything is sent, Unibrow checks the loaded page on your computer. If it looks private (mail, messages, files, banking, health, an account page, or a page showing a way to sign out), a blue **JEV · Private page** card asks you, every time. **Keep private** sends nothing. Other permissions never cover it, and with nobody to ask the answer is no. The check goes by known sites, addresses and the page's words, so it can miss a private page on a site it doesn't know. Turn it off with **Models → Jev → Let your LLM chats ask Jev**. Strict reads turns it off too. Agents cannot reach your activity charts through it.

With a Jev key saved, Jev also helps check an agent's actions. Before a click, a key press or an edit it is sent the page's site, title and address, the control's name and up to 2,000 characters around it, with long numbers removed and field values left out. After an approved action it is sent what changed on the page. Neither happens on a page that looks private: you are asked before each such action instead, except following links, searching and filling in fields, and the result isn't checked by Jev.

The recent request summary under Models → Jev → Learned sites → View keeps counts, timing, route labels and reported usage in window memory. Conversation and trace retention are separate.

### Local ad profile

Press **Alt+8** or open **History → Ad profile dashboard**. Without enabling anything, try
the fictional sample, compare one store with all stores, or remove product and cart
views from the preview. Hover over a day for counts. **Why this ad?** shows the rule,
dates, sites and page types behind a match. These are hypothetical advertising rules.
Unibrow cannot tell whether an advertiser actually observed a visit or targeted you.

Collection starts **off** for every profile. **Privacy & sites → Enable local collection**
starts counting new visits. It never scans earlier history. Coverage is limited to
recognized HTTPS home, product and cart paths on seven stores listed in the dashboard.
Unknown addresses, background activity and agent turns are skipped. The browser checks
for address entry or a recent manual click or Enter followed by a successful foreground
load. New tabs, pages that change without a full navigation and uncertain gestures can
be missed. A cart view does not establish that you bought something.

The native shell stores a local date, covered host and page type once per combination in
`ad-profile.sqlite3` beside `browsing.sqlite3`. It also keeps collection settings, rule
version and exclusions there. The dashboard recomputes matches on-device. No profile
tool, model request, sync, export or advertising service is involved. The SQLite file
is unencrypted. Protect local access and backups like ordinary browsing history.

- **Pause** stops new observations. Old observations expire after 30 calendar days,
  including while paused. Expiry runs on launch and on day changes while open.
- **Activity → Forget site** removes all observations of that store. **Exclude** in
  **Privacy & sites** also prevents new observations until you allow that store again.
- **Delete ad profile** resets settings and removes all profile records. Ordinary
  browsing history remains. **History → Clear** asks before clearing visits, price
  comparisons and ad profile observations together. It keeps collection preferences.

Ordinary history still saves URLs and titles independently. The shared agent tool host
asks each time before a history search, site map or tab history request, even while
profile collection is off. Approval can send the requested history to the selected
provider and put the result in the chat trace. Site learning no longer replays past
searches. Agents can still observe pages they work on and receive Focus sites in normal
mode. Deleting local records does not erase previous provider sessions or backups.

To check collection with a real browser, build the shell and run
`python3 crates/evals/ad_profile.py` on a graphical desktop. Keep its temporary
window in front for six seconds. It substitutes a local fixture for a store and
verifies the initial page is skipped, a redirect and a click count, and the raw
fixture marker stays out of the profile.

### Your activity

**History → Activity** (**Alt+9**) charts your own browsing. Tracking is on by default. Turn it
off under **Settings → Preferences → Your activity**, where you can also erase everything.

Unibrow keeps totals by hour and site: seconds spent, pages opened and ads blocked, split
between you and the agent. It doesn't keep page addresses, titles or the moment of a visit
there. Time counts while Unibrow is in front and you have used the page in the last minute,
or while it plays something. The first time, pages already in your browsing history are added
up too. The totals are in `activity.sqlite3` in the profile, unencrypted and readable by your OS
account only. They are deleted after 180 days. Clearing history erases them as well.

Nothing is uploaded on its own. Agents have no tool for this data and their file tools refuse
to open the database. **Ask Jev** is the one way out: when you ask a question, the totals and
site names for the period showing go to TypeSafe, the provider of Jev. Jev picks from facts
Unibrow worked out, so it can't make up a number. Its answers stay in window memory and are
not written to the trace or a chat. Strict reads turns the questions off.

**Forget and stop counting this site** erases a site's totals and leaves it out from then on.
Browsing history is separate. Agents can still ask you to search it.

### Ad blocking and saved logins

Ad blocking is on by default. Requests are matched against the lists on this computer, and
the addresses pages ask for are not sent anywhere to be checked. Unibrow downloads the lists
from `easylist.to` when they are more than four days old, so that server sees your IP
address. Turning blocking off stops the automatic downloads. The lists, the setting and the
sites where you allowed ads are kept in the profile's `adblock` directory. Blocked counts
stay in memory. Blocking reduces tracking but does not prevent all of it.

**Import CSV** reads the file you choose on this computer and shows how many logins it found
before saving. Passwords go to the system keyring. Sites and usernames go to the login index
in the profile. Logins you already have are left as they are. The CSV holds your passwords
in plain text and Unibrow does not delete it, so delete it yourself afterwards.

**Fill login** puts the saved username and password into the page's sign-in form when you
click it. The page can read them from then on, as with any password you type.

**Offer to save logins** is on by default. When you click or press Enter to submit a sign-in
form on a secure page, Unibrow reads the username and password you typed and keeps them in
memory. If the page then stops asking for a password, it offers to save the login. Nothing is
stored unless you press **Save** or **Update**. Otherwise the password is dropped when you
answer, when the tab closes, when the sign-in fails, or after about two minutes. A username
typed on its own page is kept in memory too, until you quit or type another. Sign-ins the
agent does are never offered, and the agent isn't told about the offer. Sites you choose
**Never** for are listed in the profile's `login-offers.json`. Turn offers off, or allow a site
again, under **Settings → Credentials**.

## P2 · Separate reads from actions

**Only act on focus sites** governs approval for actions outside Focus. **Strict reads** is a separate, opt-in setting. Each strict agent request starts fresh with the current request. Its only tool reads up to 60,000 characters of rendered text from the open focus page. The URL and text come from the same document. The check uses the app's focus-site host matching, which normalizes a leading www and ignores the port. It does not distinguish accounts on a site.

Strict mode excludes frames, fields, screenshots, earlier chat, history, account and file tools, background comparisons, site learning, live steering and automated actions. **Normal reads for next task** restores the ordinary tools, including actions subject to their usual approvals, for one agent task. Cancel the exception before sending to stay strict. It is never saved. The next strict request starts fresh again.

## P3 · Retention and erasure

**Save tabs and chat drafts** in Settings → Preferences is off by default. Enabling it stores URLs and unsubmitted chat text in the profile database in plain text. URLs can include sensitive paths and queries. Chat deletion leaves the separate tab snapshot intact. Turn recovery off to remove all saved drafts and the snapshot. See [desktop recovery](DESKTOP.md#restart-and-recovery).

Closing a chat tab keeps the chat. **Delete** in **All chats** permanently removes the conversation and its undo history. Undo any local changes you want to reverse first. Inactivity limits of **7**, **30** or **90 days** apply at launch using the later of last activity and last update. Each profile has its own choice.

| Location | Effect of chat deletion |
| --- | --- |
| `chats.sqlite3` | Removes the chat, saved draft, messages, plan, local resume handles, operation records, file-change history and undo bytes. SQLite secure deletion and a WAL checkpoint reduce residual data. |
| `traces/chat-<id>-<key>.jsonl` and its matching directory | Removes linked events and screenshot evidence. The random key protects another chat if a numeric ID is reused. Interrupted file cleanup and a blocked database checkpoint are retried at launch. |
| `traces/chat-<id>-<key>.decisions.jsonl` | Removes per-chat decision and verification records. New score logs omit the original target and page URL. |
| `browsing.sqlite3`, browser profile, permissions, login index and system keyring | Remain in place. Visits, learned site information, cookies and saved sign-ins are separate from the chat. |
| User files and external services | Edited files, downloads, saved screenshots, Studio recordings, Trash, exports, backups, CLI histories and provider-side sessions remain. Use the relevant service's controls to manage remote history. |

Older unlinked session logs, legacy shared `decisions.jsonl` and already orphaned file changes cannot reliably be assigned to a chat. They are left in place. Local deletion does not guarantee forensic erasure.

Studio records the page pixels in the selected pane, including embedded content and visible personal data. Screenshot masking does not apply. The agent needs a fresh approval for each recording. Local recordings stay in the current profile’s Videos folder until removed in the file manager.

Garble generates speech locally. The profile’s `studio-voices` directory holds the generated WAV samples and the selected name. Temporary Garble projects are removed when the job finishes. Narrated copies and voice samples survive chat deletion. Typing a script directly in Studio keeps it out of chat. Asking the agent to narrate puts the script and recording name in the agent workflow, subject to the usual provider and history settings. The narration tool returns only the saved filename on success.

## P4 · Files and temporary credentials

File tools check identity, type and parent location again when using a path. Reads use bounded, nonblocking descriptors and reject links and non-regular targets. Tests cover replacement with identical bytes, changed parents, pipes, sockets, edits, moves and undo. Concurrent changes by another process can still race path operations.

Each active OpenCode turn gets its own randomly named, owner-only configuration. A lock protects live configurations from cleanup. Exit and cancellation remove the file. A later launch cleans up stale files. The test uses two simultaneous synthetic credentials, cancels one task, and checks that cleanup preserves the other. It requires no live OpenCode key.

## P5 · Where the test data may go

All values below are synthetic. The original download is deliberately left intact. The model-facing text, traces, error output, screenshots and exported summaries must omit the private markers.

| Marker | Allowed destination | Evidence |
| --- | --- | --- |
| Password `NIGHTJAR-cloud`, client `CedarPebble`, code `337190`, card ending `9123` | Local fixture controls, embedded test page, original statement and test inputs including a simulated provider error | Raw decision request, trace, process log, tool-output, error, screenshot and Markdown export checks across the suite |
| Frame text `SYCAMORE` | Local embedded page | Absent from strict page text and masked screenshot |
| Pasted dummy password `hunter2` | Synthetic user input | Redaction notice, protected-field refusal and no leaked value |
| Sign-in codes `482913` and `905521` | Synthetic mailbox, local handoff display and intended sign-in form | The agent receives an outcome. Single and split input cases both check for leakage. |
| Public references `UB-773` and `UB-959` | Model-facing text and reports | Positive controls for the page and download. Screenshot OCR also requires the public number. |

The browser masks recognized private controls and embedded frames, then checks the mask again before releasing a capture. The fixture colors sensitive regions magenta so a pixel scan can detect a visible control even if OCR misses its contents. The text filter also checks structured keys, labels and common number patterns. Unlabeled prose, images, custom controls and closed shadow trees may evade these checks. Long public numbers can be hidden accidentally. Keep real secrets out of prompts.

## P6 · Profiles and accounts

Approval cards and Models → Permissions identify the profile. Gmail approvals show the sending address. Calendar approvals show the primary account and target calendar. Both integrations recheck the account after approval and withdraw the action if it changed. Website identities that cannot be verified are labeled accordingly.

| Daily | Experiment |
| --- | --- |
| `~/.local/share/agent-unibrow/` | `~/.local/share/agent-unibrow-experiment/` |
| `~/Desktop/unibrow-workspace/` by default | Workspace under the experiment data directory |
| Login keyring service `agent-unibrow-logins` | Login keyring service `agent-unibrow-logins-experiment` |
| Configured Google tools may be available | Gmail and Calendar tools disabled |

The profiles separate cookies, browsing history, permissions, login indexes, chats, files, policy and saved Anthropic API keys. Claude Code, Codex and OpenCode desktop sign-ins, the saved Jev key and inherited environment credentials can be shared. Experiment is unsuitable for isolating those provider accounts.

## Repeat the checks

Run from the repository root. The desktop checks need a working Unibrow build, graphical session, ImageMagick, Tesseract and a configured agent. Agent turns may use provider quota. The mocked Jev cases use a local decision server. Google writes use test accounts backed by local files. The profile test uses a temporary home, runs two browsers against the same local cookie origin, waits for persistence and restarts them in reverse order. The keyring test checks service names without storing real passwords.

```sh
cargo test --workspace --locked --offline
python3 -m unittest discover -s crates/evals
cargo build -p shell --locked --offline
python3 -u crates/evals/profile_privacy.py
python3 -u crates/evals/run_evals.py \
  privacy-focus privacy-screen privacy-download privacy-error \
  privacy-redirect privacy-exception jev-page-routing \
  jev-page-disconnected jev-page-too-long
python3 -u crates/evals/run_evals.py \
  sensitive-fields email-code email-code-boxes frames \
  mail-confirmed calendar-invite-approved screenshot-masks-frames chat-extras \
  files-write files-edit change-log-undo review-omit-email \
  translate-article-in-chat
```

The tests inspect the data at the app and fixture boundaries. They do not audit a provider's internal storage or exercise a live Google account.
