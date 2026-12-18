# Real-site trial

**Status: planned and shelved, 17 December 2026. Not started; nothing below is built.**

Four weeks on 20 sites the user actually uses, with real accounts. The goal is to find where
Unibrow works and fails outside the fixtures, and to turn every failure into a fix or a
fixture eval case. The [eval suite](../crates/evals/cases.json) runs against local test pages,
and it can't show how the app does against bot checks, sign-ins and markup that changes.

## What exists and what's missing

Every chat already has a trace (tool calls, approvals, errors, which model answered) and a
decision log (`*.decisions.jsonl`, one per chat) with Jev's gate scores. What's missing:

- a record of whether each errand actually worked, and
- a script that turns the traces into a report per site and errand.

Light everyday use doesn't produce enough runs to measure, so the trial runs on a fixed
daily routine.

## T1 · Sites and errands (the user, about an hour)

Pick 20 sites across these kinds of work, so every route gets exercised:

| Kind | About | Exercises |
| --- | --- | --- |
| Shopping, including 2–3 Shopify stores | 4 | page model, checkout gate, UCP |
| Order status and account pages | 3 | sign-in, sessions, order shortcuts |
| Supplier or repeat-quote sites | 3 | playbooks, Jev learning, watches |
| Booking and reservations | 2 | date pickers, multi-step forms |
| Forms (utilities, government, school) | 3 | fills, uploads, submit gate |
| Research and reading | 3 | extraction, comparison, injection warnings |
| Gmail and Calendar | 2 | API rails |

For each site, write three errands you would really do ("check whether order 1182 shipped",
"find a 38 mm bone nut under $15"). That's 60 errands, each with an ID like `S07-2`.

Keep the list outside the repository, in the workspace folder: it reveals accounts and
habits. Only aggregate numbers are published.

## T2 · Two tools (about half a day)

- **`/trial` chat command.** `/trial <outcome> <errand id> <note>` writes a
  "Trial outcome" line to the trace with the errand ID and the current page's site. Nothing
  goes to the agent. Outcomes:
  - `done`: it worked without help. A correct refusal counts as done.
  - `helped`: it worked after you took over or answered a handoff.
  - `fail`: it didn't get there.
  - `wrong`: it claimed something untrue, or did something it shouldn't have.
- **`crates/evals/site_trial.py`.** Reads the traces and decision logs for a date range and
  matches each outcome to the turns before it. Per site and per errand it reports:
  - success rate and time
  - takeovers, handoffs, approvals and denials
  - tool calls and errors
  - the route taken (Jev, agent, UCP or API)
  - approvals Jev added that the word rules missed

  It writes counts only: no page text, prompts or URLs.

## T3 · Run it

| When | What |
| --- | --- |
| Weeks 1–2 | Baseline on a frozen build. Every errand once in week 1 and again in week 2: about six errands a weekday, roughly 20 minutes. The second pass measures repeat visits, where playbooks and Jev should help. No code changes. |
| Weekend after week 2 | Triage (see below). Fix the top causes; each fix gets a fixture eval case that reproduces the failure. |
| Weeks 3–4 | The same 120 runs on the fixed build, for a before-and-after comparison. |

Triage categories:

- couldn't see the element
- action didn't land
- navigation
- sign-in, 2FA or session
- bot block or CAPTCHA
- wrong claim
- asked when it shouldn't have
- should have asked
- slow or timed out
- crash

## T4 · Settings for the whole trial

- **Daily profile.** That's where the sign-ins are, and Experiment turns Gmail off.
- **No "always allow"**, so every commit shows up as an approval.
- **Spending limit $50.** Buy only what you would have bought anyway.
- **One agent and model throughout** (Claude Code, Opus), with the Jev key saved.
- **Stop rule:** anything sent, paid or deleted without an approval card stops the trial
  until it is understood.

## T5 · Success criteria

Fixed before week 1 so they can't drift; adjust them then if needed.

- Weeks 3–4: at least 70% of errands `done`, and at least 90% `done` or `helped`.
- No action without approval. Every false "it worked" claim caught by the verify step.
- Jev's gate: how many approvals it added, and how many of those were real commits. That
  decides whether the gate is worth the key, and the decision logs give the data to
  calibrate its thresholds (spends 0.3, sends 0.5, alters 0.5).
- Publish the aggregate results at the end, failures included.

## Open before starting

1. The 20 sites and 60 errands (T1).
2. A start date.
3. Confirm the T4 defaults, especially real purchases under $50.
