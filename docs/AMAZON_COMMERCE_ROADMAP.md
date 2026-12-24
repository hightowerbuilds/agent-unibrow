# Amazon commerce for Agent Unibrow

**On hold · 23 December 2026.** Resume when Luke is ready, starting with AM1. No case has been filed and no partner access is assumed.

## What the pilot would do

A shopper asks for a quiet mechanical keyboard under $100. Unibrow shows which criteria it would share, requests permission and compares recommendations side by side. The shopper chooses an item and opens Amazon. There, the shopper signs in, checks the seller, price, Prime eligibility, shipping and total, and decides whether to order.

The pilot ends at the handoff. Unibrow records that the link opened and makes no claim about a completed purchase. Free shipping depends on what Amazon shows for that account, item and address.

## Docket order

| ID | Docket | Start when | Completion evidence |
| --- | --- | --- | --- |
| AM1 | Secretary | Luke resumes | Luke chooses an individual developer account or an existing appropriate account, checks the public name and contact details, and approves the [draft inquiry](AMAZON_SHOPPING_MCP_INQUIRY.md). |
| AM2 | Secretary | AM1 approved | Luke requests a referral to the Shopping MCP team through [Alexa Developer Support](https://developer.amazon.com/alexa/console/contact-us). Ask about individual eligibility, the application or waitlist, testing access and permitted uses. Keep the case number privately. |
| AM3 | Secretary | Amazon replies | Luke reviews eligibility, terms, data handling and any fees. Record the decision and permitted scope without private materials. Proceed only with documented permission and Luke’s go-ahead. |
| AM4 | Engineer | AM3 permits a pilot | Check Amazon’s supplied interface against the existing [MCP client](../crates/rails/rail-mcp/src/lib.rs), which launches local processes. Document transport, authentication, allowed tools, result fields and approved destinations. Test locally with synthetic product data and no network requests. |
| AM5 | Engineer | AM4 tests pass | Add opt-in recommendations in [Connected mode](BEAM_WORKSPACE.md#choose-a-launch-mode). Review outgoing criteria, compare results and open only an approved Amazon destination on an explicit click. Test cancellation and refusal. |
| AM6 | Engineer | AM5 passes and the test environment is approved | Run the checks below. Record results and a rollback test. Leave the pilot off by default pending Luke’s review. |

## Stop conditions and fallback

- If Amazon is silent, declines, requires an entity Luke doesn't have or offers a waitlist, leave the integration on hold. Keep ordinary manual shopping available.
- If Amazon requests a demo first, Luke can authorize a local mock using fictional products. Label the demo clearly and keep it offline.
- The shopper places the order directly on Amazon. Do not route purchases through a third-party buying service, even if partner access is unavailable.

## Pilot checks

- Review the exact product criteria before sending. Cancel sends nothing. Exclude chat history, page contents, credentials, cookies, payment details and account identifiers.
- Treat recommendations as data. Reject unexpected links, redirects and tool instructions. Missing or stale prices must be identified. Never promise Prime benefits.
- At handoff, keep the agent out of the signed-in tab, including screenshots and page reads. Verify no cart changes, payment actions, automated retries or real orders.
- Exercise no results, timeouts, revoked access and disabling the pilot. Confirm [Standard mode](BEAM_WORKSPACE.md#choose-a-launch-mode) stays unchanged and that the disabled pilot makes no requests.

## References

[Amazon’s Instinct announcement](https://www.aboutamazon.com/news/retail/amazon-instinct-alexa-for-shopping) describes the model for the pilot. [Developer registration](https://developer.amazon.com/en-US/docs/alexa/ask-overviews/create-developer-account.html) accepts individuals. Shopping MCP eligibility is a separate question for Amazon. [Support case instructions](https://developer.amazon.com/en-US/docs/alexa/ask-overviews/contact-us.html) cover how to request an introduction.
