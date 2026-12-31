# Repeat visits

[Roadmap · 05](unibrow-roadmap.html) · Checked 17 December 2026 on Linux

A saved route cut median browser time roughly in half on three local workflows. The largest gain came from skipping the index page when the detail address was predictable. A moved detail page erased that gain on one visit per workflow. Keep the ordinary path available.

## W1 · Repeat a supplier quote

Open the supplier page and ask for the current price list. For the test supplier, try this request.

> Download the CSV. Quote two TUSQ XL Jazz Bass nuts and three Bone saddles. Save the dated quote and source to quote.txt. Show the change since the first visit. Draft an email only.

The browser reads a completed CSV download from the current session. Use a simple two-column `item,price` file with unique item names, USD prices to two decimals and whole quantities. The calculator handles up to 50 requested lines, 9,999 units each and 400 KB. It checks the file identity, change time and byte count. Download a fresh copy after editing it. Use a stable HTTP(S) source without query parameters. For inline downloads the source is the page that initiated the download.

The profile remembers each item's first unit price at that source. Applying both price lists to today's quantities separates a price change from a larger order. The quote includes the source, filename, UTC observation time, price changes and total before shipping and tax. Clearing browsing history clears the comparison prices.

| Test item | Units | First visit | Return visit |
| --- | ---: | ---: | ---: |
| TUSQ XL Jazz Bass nut | 2 | $13.98 | $13.98 |
| Bone saddle | 3 | $9.50 | $8.50 |
| **Basket** | | **$56.46** | **$53.46** |

In `supplier-repeat`, the first total appeared in chat and on disk with a confirmed file receipt. The test restarted the app and changed the saddle price. The second quote showed a $3.00 decrease. A test mailbox retained the approved draft after send was declined. Its sent count stayed at zero.

## W2 · Inspect and repair a route

Open **Models → Jev → Learned sites → View → Playbooks**. Check the site, version, parameters, steps and expected page patterns. A fixed control must still match the recorded role, name and occurrence. Parameterized search results can vary with the query. A mismatch stops replay and identifies the step.

Choose **Repair step**, correct the exact control name or expected address, and save a new version. Starting addresses must remain on the original origin. Record a fresh start for a parameterized address. A save keeps the action and supplied values intact. Replay separately when ready. **Versions → Restore** creates another version from the selected steps.

The desktop repair check moved the search page and renamed Search to Find parts. The first replay stopped at the moved page. Correcting its address exposed the second mismatch. Correcting the name and destination then reached the expected result. Restore recovered the original steps. Storage tests covered stale edits, late replay reports, cross-origin edits and another site's version.

## W3 · Recover a watch

Home and Models → Jev → Watched sites show the last successful reading, next check and stale state. **Pause** suspends checks. **Retry** or **Resume** schedules a fresh check. **Stop** removes the watch. After sleep a due watch runs once. A late result from before a pause or removal cannot update the replacement watch.

A sign-in screen, missing price or change of currency keeps the last comparable reading. Open the source, sign in if needed and retry. A watch needs the app running. The time in an alert is when Unibrow observed the change.

The desktop check seeded a day-old $24.99 reading. An expired session showing $0.01 and a listing without a price both kept $24.99. Three reads of $19.99 produced one trace alert with the old and new prices, source and check time. The test used an accelerated clock for scheduling and suppressed desktop notifications.

## W4 · Check an order or prepare a reorder

Mark the merchant as a Focus site. Open its order history and use an exact order number in chat.

| Request | Effect |
| --- | --- |
| `track order UB-12` or `order status UB-12` | Read the unique matching status on the open page. |
| `watch order UB-12` | Save the current status and check the same URL hourly. |
| `reorder UB-12` | Review a local proposal using the original quantity. |
| `reorder UB-12 x 2` | Compare the original and requested quantities, merchants, unit prices and new subtotal. |

These shortcuts run locally. Strict reads permits status only. The order reader supports simple visible tables with order and status headings, or a `data-order-id` row with a visible `data-status` field. For proposals it also needs item, variant, merchant, quantity and price, plus current item, variant, merchant and price. See the [example order history](../crates/evals/fixtures/orders.html). USD fields use dollar signs and two decimal places. Missing details, duplicate IDs or a different item or variant require a manual check.

Every proposal needs approval. The app re-reads the document and terms after approval. A navigation or changed price withdraws it. Confirmation means the proposal was saved locally. It never changes the cart or pays. The desktop tests distinguished UB-12 from UB-120, refused a duplicate ID, read a table, watched a shipment, exercised Strict reads, approval, rejection and Stop, and changed a price during approval. The purchase endpoint received no request.

## W5 · Compare routes

**Models → Jev → Learned sites → View → Recent requests** shows up to ten recent entries for that site from the window's last 100 tracked requests. Agent entries count tool calls, learned-site entries count provider attempts including retries, and local order entries count page reads. A learned-site fallback and its agent turn appear separately. Times include waiting for approval. The view includes input, output, cache reads and equivalent cost where reported. A provider's equivalent cost is an estimate of usage value. Actual subscription charges may differ. Missing figures are marked unavailable.

### Ten matched visits per workflow

[All 90 measurements](repeat-trials.json) include elapsed time, route, simulated day, calls, fallback calls, first failure, outcome, interruptions and model usage. Each row below summarizes ten attempts including recovery time. Calls are totals across all ten. Fallback calls are included in those totals.

| Workflow | Route | Median ms | First pass | Final | Calls | Fallback calls |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Supplier quote | Direct | 0.68 | 9/10 | 10/10 | 14 | 4 |
| Supplier quote | Saved | 1,701.42 | 9/10 | 10/10 | 23 | 4 |
| Supplier quote | Browser | 3,339.48 | 10/10 | 10/10 | 40 | 0 |
| Order status | Direct | 0.63 | 9/10 | 10/10 | 14 | 4 |
| Order status | Saved | 1,673.70 | 9/10 | 10/10 | 23 | 4 |
| Order status | Browser | 3,218.63 | 10/10 | 10/10 | 40 | 0 |
| Price watch | Direct | 0.67 | 9/10 | 10/10 | 14 | 4 |
| Price watch | Saved | 1,691.86 | 9/10 | 10/10 | 23 | 4 |
| Price watch | Browser | 3,334.59 | 10/10 | 10/10 | 40 | 0 |

All trials used **0 model tokens, $0 model cost and 0 manual interruptions**. These were read-only, deterministic retrieval and calculation tasks. The harness excluded provider latency, setup, route learning, file delivery and checkout. It gives no estimate of paid model savings or public-site latency.

The debug app used a loopback supplier and the embedded browser. Each day rotated route order and used the same underlying prices and shipment data. The direct arm made a local HTTP request. The saved arm ran a parameterized playbook and read the result. Ordinary browsing opened an index, read the link, opened the detail page and read the result. Counts use those logical calls. Browser navigation includes normal settling and page checks. The service returned HTTP 503 on day seven. The saved destination moved on day eight. Each failure triggered one ordinary read path in the harness. The benchmark uses simulated days, with independent price histories per arm.

## W6 · Reconcile a test checkout

The local UCP development store uses a fixed `TEST_ONLY` payment method and has no payment processor. Its test client limits service and checkout addresses to the same loopback origin. The test basket was one $12.99 item, $5 shipping and $1.25 tax, totaling **$19.24**.

| Case | Payment requests | Test orders | Evidence |
| --- | ---: | ---: | --- |
| Approved | 1 | 1 | Matching paid receipt after restart |
| Approval refused | 0 | 0 | Declined before dispatch |
| Stock changed | 0 | 0 | Unavailable at checkout |
| Session expired | 0 | 0 | Sign-in required before payment |
| Merchant declined | 1 | 0 | Explicit matching decline in history after restart |
| Response body lost | 1 | 1 | Matching paid receipt after restart, no second click |

Reconciliation reads only the open checkout or linked same-origin history. An empty or contradictory history leaves the receipt unresolved. A separate transport regression repeated the same checkout three times and verified one order. In an earlier connection-reset test Chromium made three requests from one click. Deduplication depends on the merchant. These checks cover the local development store only. No external merchant or real payment method was used.

## Repeat the checks

Use a Linux desktop with the normal build prerequisites. The agent cases need the configured test backend. The benchmark, order shortcuts and watch recovery work without model calls. The benchmark replaces the raw measurements file.

```sh
cargo build --locked -p shell
cargo test --workspace --locked
python3 -m unittest discover -s crates/evals
python3 crates/evals/run_evals.py supplier-repeat order-status order-ambiguous order-proposal order-refuse order-stop order-watch order-changed order-table order-strict
python3 crates/evals/run_evals.py playbook-replay playbook-off-map playbook-versions download-price-quote watch-price home-watch jev-page-routing jev-page-disconnected privacy-focus
python3 crates/evals/run_evals.py dev-store-paid dev-store-refuse dev-store-stock dev-store-expired dev-store-decline dev-store-disconnect ucp-cart-checkout ucp-pay-asks checkout-terms-changed checkout-restart-receipt checkout-restart-unknown
python3 crates/evals/watch_recovery.py
python3 crates/evals/repeat_trials.py
```
