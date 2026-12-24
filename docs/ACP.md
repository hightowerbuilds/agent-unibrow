# ACP checkout on the Elixir desktop

The Connected workspace can use the [2026-04-17 ACP REST checkout schema](https://github.com/agentic-commerce-protocol/agentic-commerce-protocol/tree/main/spec/2026-04-17). The feature is off by default. Tests use a loopback merchant and a fictional wallet. No live merchant or payment provider has been qualified.

## Try checkout without payment authority

Use the debug shell on Linux. Start with a merchant that has issued a checkout API key and publishes an ACP discovery document. Create `~/.config/agent-unibrow-beam/acp.json` privately (mode 0600, or the equivalent location under `XDG_CONFIG_HOME`). Use the bare domain without `www.`. The following values are placeholders.

```json
{
  "store.example": {
    "api_base_url": "https://checkout.store.example/v1",
    "bearer": "MERCHANT_API_KEY"
  }
}
```

Keep this file out of source control, chats and exported logs. Use trusted local integrations only. Connected MCP programs run with your OS permissions. The native shell reads credentials and Elixir passes only the launch mode. An invalid ACP file disables the shopping rail for that launch and reports the problem in the trace.

```sh
cargo build --locked -p shell
UNIBROW_ACP_MODE=checkout scripts/beam unibrow.browse --connected
```

Ask the agent to check the store, start a checkout for a known merchant item ID and show the quote. A site outside the file continues through UCP. The existing search and cart tools speak UCP. The ACP route starts from known item IDs and does not supply an ACP product catalog.

| Tool | Behavior |
| --- | --- |
| `shop_discover` | For enrolled sites, check `/.well-known/acp.json` without credentials. Require REST checkout, the pinned version and the configured API base. A mismatch stops the request. |
| `shop_checkout_start` | Send `site` and `items` such as `[{"variant_id":"book_1"}]`. Return the checkout ID, quote, status, available delivery options and a validated merchant link when present. |
| `shop_checkout_get` | Use `site` and `checkout_id` for an authenticated status read, including after restart. |
| `shop_checkout_update` | Add either replacement `items` or an advertised `option_id` for all lines. |
| `shop_checkout_cancel` | Cancel an open session. Placed orders require merchant support. |
| `shop_checkout_pay` | Only available in payments mode with a configured wallet. Requires a separate purchase decision. |

This implementation accepts 1–20 distinct items, one unit each, in USD. The pinned schema's request Item allows no quantity property. Identifiers must use ASCII letters, digits, underscores or hyphens and fit in 120 characters. Finish on the merchant site for other quantities, shipping addresses, additional identity checks or unsupported payment methods. Only HTTPS handoff links at the store's own domain are returned. No automatic fallback occurs after a failed ACP request.

## Optional wallet integration

A merchant key alone cannot pay. An authorized payment operator must provide a wallet service with an existing funding source. The wallet contract below is specific to Unibrow. It is **not a direct Stripe API endpoint**. The wallet operator handles payment credentials and must enforce a one-time allowance when issuing a shared payment token. Unibrow has no card collection form or built-in token issuer.

To integrate a compatible wallet, add a `payment` object inside the merchant entry. Use the public handler descriptor agreed with the merchant and wallet. Never put private fields inside `handler` because it is sent to the merchant at checkout creation.

```json
{
  "url": "https://wallet.example/issue",
  "bearer": "WALLET_API_KEY",
  "merchant_id": "store_1",
  "max_cents": 5000,
  "handler": {
    "id": "pay_1",
    "name": "dev.acp.tokenized.card",
    "version": "2026-04-17",
    "spec": "https://wallet.example/spec",
    "psp": "stripe",
    "requires_delegate_payment": true,
    "requires_pci_compliance": false,
    "config_schema": "https://wallet.example/config",
    "instrument_schemas": ["https://wallet.example/card"],
    "config": {}
  }
}
```

Only enable `UNIBROW_ACP_MODE=payments` with `--connected` after qualifying the wallet. The merchant must return the same handler and a ready USD quote within the configured cap. The approval card includes the amount, merchant, wallet, item IDs, charges and available buyer and fulfillment details. These review details can appear in the local trace.

After approval and a fresh quote check, the client POSTs to the configured wallet URL with bearer authorization, an idempotency key and this body shape.

```json
{
  "handler_id": "pay_1",
  "allowance": {
    "reason": "one_time",
    "merchant_id": "store_1",
    "checkout_session_id": "cs_1",
    "currency": "usd",
    "max_amount": 1250,
    "expires_at": "2030-01-01T00:00:00Z"
  }
}
```

The actual expiry is 60 seconds after the request is prepared. The wallet must return the same object plus a top-level `token` starting with `spt_`. After another quote check, Unibrow sends the token only to the pinned merchant completion endpoint. Merchant and wallet requests reject redirects. No model-supplied API URL, payment key or token is accepted.

## Recovery and rollback

The profile's `acp-dispatch/` directory keeps session IDs, merchant API bases and a digest of approved terms. Per-session locks serialize changes. A durable reservation blocks another completion even after a crash. The client checks an independent merchant status response for a matching order, checkout and terms. A missing or conflicting receipt leaves the outcome unknown. Check merchant order history before taking another action. Never clear the reservation to force a retry.

Relaunch without `UNIBROW_ACP_MODE` to disable ACP. Standard mode always disables it. Keep the session records when rolling back. Neither the existing desktop installation nor any provider account changes when building this workspace.

## Verification

```sh
cargo test --locked -p rail-commerce -p agent-core -p router -p policy
scripts/beam test
python3 -m unittest discover -s crates/evals -p test_dev_store.py
```

The ACP tests bind only to loopback. They cover routing, session edits and cancellation, approval refusal, changed terms before and after token issuance, mismatched wallet allowances, lost responses, conflicting orders, concurrent access and recovery with a new client. The separate development-store tests cover synthetic ACP and UCP tokens.
