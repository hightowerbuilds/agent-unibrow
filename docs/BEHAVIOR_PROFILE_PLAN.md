# What advertisers might infer

Design and acceptance criteria · 17 December 2026

The first implementation opens with **Alt+8**. See [Privacy](PRIVACY.md#local-ad-profile) for current coverage, limitations and storage behavior. The release checks below describe the verification goals.

Give someone a way to see how ordinary browsing can turn into an advertising audience. After they turn it on, Unibrow does the counting and matching on their device. They can inspect every result, try removing a signal and erase the evidence. The feature works offline without a provider account.

## The first useful screen

Open **History → Ad profile**. A sample is available before enabling collection. Keep a visible **Simulation** label and show the active Unibrow profile, collection status, time window and last update. Explain that Unibrow cannot tell which companies saw a visit, what they stored or why a real ad appeared.

For example, a fictional music store might produce this card.

> **Considering music gear** · Simulated audience
>
> **Observed** · You viewed product pages on strings.example on Dec 12, 14 and 16. You viewed a cart on Dec 16.
>
> **Why you matched** · Product views on at least two days and a cart view at the same store in the past seven days.
>
> **Example ad** · “Still looking for guitar gear? Browse this week's offers.”
>
> **Where this could be wrong** · You might have been shopping for someone else. Opening a cart doesn't tell us whether you bought anything.

Select **Why this ad?** to see the dated evidence and the exact rule. Try **Ignore cart views** in a temporary preview. The shopping match disappears, while the broader music interest remains. Restoring the preview changes no saved data. **Forget this site** permanently removes its evidence and recalculates every affected match.

The difference between an observation and a guess should be visible even when a guess is wrong. Offer three ways to inspect the same activity.

| View | Question it answers |
| --- | --- |
| Activity | What did Unibrow record? Show the complete retained evidence by day and site, including evidence that matched no audience. |
| Audiences | What could someone infer? Show the rule, supporting days, last match, and when it will disappear if browsing stops. |
| Example ads | Which fictional campaigns would include me? Show the conditions that passed or failed and let me change one at a time. |

Use bundled text examples. No ads are requested, sold, clicked or reported. All thresholds are illustrative product choices. Never present a score as the probability that someone has a trait.

## First rules to try

Use distinct local calendar days, including today. A refresh or ten tabs in one afternoon contribute one day. The rule engine takes a date, a versioned list of rules and the retained evidence. It returns matches with the exact rows that support them. Calculate the first date each match would fail by moving the window forward without adding evidence.

| Possible audience | Match condition | Example use |
| --- | --- | --- |
| Returning visitor | Same store on two or more days in the last 14 days | A reminder from that store |
| Music gear interest | Music stores on three or more days in the last 30 days | A general music equipment offer |
| Considering a purchase | Product pages on two or more days plus a cart view at one store in the last seven days | A reminder about that store's products |

Show what changes when the observer can see only one store versus all covered stores. For instance, three days split across three music stores can trigger the interest rule in the combined view even though no store alone has enough evidence. This comparison is hypothetical. It makes no claim that the stores share information.

Start with a small, reviewable list of exact hosts and broad topics such as music equipment, books and outdoor gear. Show which sites qualify and let the user exclude any of them. Skip unknown and mixed-purpose sites. Avoid inferring identity, health, finances, politics, religion, sexuality, age, family circumstances or precise location. Even a broad interest can be private.

## What gets saved

**Off by default, independently for each profile.** Show the fields, covered sites, retention and model access policy before enabling. Start with new activity only. No scan of old history. A synthetic demo uses memory only.

1. Accept a successful top-level navigation initiated by a person in the active, foreground tab. Carry its origin through loading and redirects. Count the final eligible page once. Drop ambiguous events, failed loads, restored tabs, hidden work, agent actions, playbooks, watches and automated site learning. A visible tab alone doesn't establish who opened it.
2. In the shell, classify the final HTTPS address in memory using the bundled host list and simple site-specific path rules. Use `router::site::bare_host` on the parsed host. Emit only a known site ID and a page kind such as store, product or cart. Skip account, checkout, order and sign-in routes. Drop unrecognized routes. Never retain the address in the new feature.
3. Save one unique row per **local date × site ID × page kind**. A site ID maps to a visible host in the bundled list. Keep settings, excluded site IDs and rule version separately. Show the stored fields in Activity. Recompute matches locally from those rows. No second permanent copy of the inferred profile.
4. Update on accepted activity, day changes, launch, deletion and rule changes. Expire evidence after 30 calendar days even while paused. Apply the cutoff before displaying results after sleep or downtime. Refresh cached views on date changes even if the database revision hasn't changed.

Exclude titles, full URLs, search terms, page text, form values, identifiers from cookies, screenshots, keystrokes, precise timestamps, chat, files, mail and payment records. No additional page loads, scripts, external classification, telemetry, sync or remote lookups. Ordinary browser history has its own existing storage behavior.

| User action | Result |
| --- | --- |
| Pause and resume | Stop accepting observations immediately. Keep existing evidence until expiry. Never fill the gap later. |
| Forget this site | Delete its rows and refresh matches. Offer a separate exclusion to prevent future collection. |
| Exclude a site | Forget its evidence and keep only the exclusion preference until reversed. |
| Clear browsing history | Also clear profile evidence and previews. Explain the effect in the confirmation. |
| Delete ad profile | Stop collection, erase evidence and preferences, and return to the initial off state. Leave ordinary history untouched. |

Invalidate queued writes and cached results on each destructive change. A late page load or worker response must never resurrect a deleted record. Surface failures and pause collection if storage is unavailable. Explain that local storage can still be read by someone with access to the OS account or backups. Avoid promises of forensic erasure.

## Automation and model access

**Turning on analysis grants no model access.** Rust code runs the rules. No Jev, CLI agent, direct API or local language model is involved. The first version has no profile tool, model sharing button, export, or background agent task. Only the person using the native controls can enable or change collection.

Keep the screen in GPUI, outside the web page and the Home bridge. Keep its data out of prompts, tool results, screenshots available to tools, recaps, trace entries, errors, usage reports and notifications. Never put it in the file workspace. Test file access to the database and its SQLite side files for each profile. A later proposal for sharing would need a separate decision about sending selected data off device.

### Existing browsing history is a separate decision

Today a normal agent can call `browser_history` without approval. It can also get visit summaries from `site_map` and tab history from `browser_history_list`. Jev site learning can use prior searches. An agent could infer interests from some of the same visits independently. Strict reads already restricts the registry to `focus_read` for ordinary strict requests.

**History policy** — require a fresh user decision before sharing saved browsing history with a model. This changes existing workflows, so track it separately from the private profile. Show the recipient, requested range, site and fields. Denial, cancellation or changed scope releases nothing. No “always allow”. Keep strict reads restricted. Cover history-derived site maps, tab history and reuse of prior searches in the review. Keep local history browsing available.

Approving a history query would never authorize reading the ad profile. Explain separately that a model using the open browser can see pages it works on and normal messages may already include Focus sites. This feature cannot retract earlier disclosures.

## Build sequence

| Step | Work | Ready when |
| --- | --- | --- |
| 1 · Offline demo | Build a pure Rust rule evaluator, a small fixture catalog and a native view in `crates/shell/src/ad_profile.rs`. Link from History with a layout that fits a narrow sidebar. | With no account, network or real visits, a user can inspect the sample, switch observer scope, remove a signal, see exactly why a match disappears and reset. |
| 2 · Private storage and controls | Add a shell-owned SQLite store beside `Browsing::default_path()`, outside the shared tool registry. Keep Daily, Experiment and tests isolated. Connect deletion to `history_tab.rs` and handle partial failure explicitly. | Empty and upgraded profiles start off. Pause, expiry, site exclusion, clearing, restart and deletion work on seeded rows. Collection remains disconnected. |
| 3 · Access review | Settle the existing history policy above. Check `browsing/src/tools.rs`, browser history and Jev paths, `agent-core/src/host.rs`, `shell/src/backends.rs`, `turns.rs` and file protections. | Provider and tool tests show no route to the new data. Any changes to existing reads have their own approval and regression tests. |
| 4 · Live observations | Connect browser navigation events to the store. Follow main-frame loads in `rail-browser/src/handlers.rs` and tab ownership in `shell/src/browser_pane.rs`. Refresh a bounded in-memory snapshot after each transaction and on day changes. | A manual visit counts once. Equivalent agent, background and uncertain visits count zero. No database queries in rendering and no new network requests. |
| 5 · Release checks | Add isolated fixtures in `crates/evals`, GPUI tests, and update [Privacy](PRIVACY.md) with actual storage, limits and erasure behavior. | The checks below pass offline with synthetic data. |

The existing `visits` table merges repeat visits and redirects and lacks the initiator. Do not reconstruct human activity from it. Reuse the profile location and site normalization conventions, keeping the new evidence separate from agent-readable history.

## Checks that should block release

- **Reproduce the example.** On Dec 17 all three rules match the sample. On Dec 21 only Dec 16 remains inside the seven-day window. The purchase rule has expired. Verify midnight, clock changes, duplicate loads and gaps while paused.
- **Check attribution.** Compare user clicks, redirects, reloads, split tabs, restored tabs, agent navigation, handoffs and watches on the same fixture. A change of control during loading must never convert automation into a human observation.
- **Check privacy.** Seed a unique marker only in private evidence. Inspect mocked API and MCP traffic, Jev requests, traces, files, screenshots and logs for that marker. Run with the panel open and closed. Confirm the feature works with networking disabled and adds zero requests when online.
- **Check retained fields.** Put unique strings in URL parameters, titles and forms. Inspect the new store and its side files for those strings. Verify that its entire logical evidence set is visible in Activity.
- **Check deletion.** Pause or clear with a write pending, restart, then resume. Deleted data stays gone. Simulate a failed clear and require a visible retry. Deleting the profile leaves ordinary history intact. Clearing history removes both sets of evidence.
- **Check isolation.** Seed different profiles with different sites. Each sees only its own evidence. Repeat with no provider credentials, strict reads, normal reads and a one-task exception.
