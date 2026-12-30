# Daily driver plan

30 December 2026 · Follows the [30 December review](REVIEW_2026-12-30.md)

**Goal.** Someone on Linux can install Unibrow with one command and browse with it all
day, while keeping its split panes, frames, approvals and action history.

## Decision: keep the engine, drop extensions

Unibrow draws Chromium off-screen and paints pages into its own window. That is what
makes split panes and frames possible. It also rules out Chrome extensions, because CEF
(the library that embeds Chromium)
[always uses its limited mode for off-screen drawing](https://raw.githubusercontent.com/chromiumembedded/cef/master/include/internal/cef_types_runtime.h)
and [extensions work only in the other mode](https://groups.google.com/g/cef-announce/c/s1WaovAopFo).

Running a separate Chrome window would bring extensions back and lose the layout. We are
keeping the layout, and building the features people most often install extensions for.

Still unavailable with this engine: spellcheck, picture-in-picture, DevTools and Widevine
(Spotify and similar). See the [roadmap](BROWSER_AGENT_ROADMAP.md).

## 1 · Everyday features

**Built, not yet released**

- Ad and tracker blocking with EasyList and EasyPrivacy. A toolbar shield shows the count
  and allows ads on a site. Settings has the main switch.
- Password import from a CSV exported by Chrome, Firefox, Bitwarden or 1Password.
- A **Fill login** button on pages with a saved login.
- Page frames are freed while the window isn't drawn. Before, a moving page on another
  workspace used up memory without limit.

**Next, in order**

1. Offer to save a password after a new sign-in, and to update one that changed.
2. Import bookmarks, with a preview before anything is saved.
3. Register as a browser, so links from other apps open in Unibrow. The current shortcut
   doesn't declare that it handles web links.

## 2 · Keep Chromium current

This matters most for safety. Chromium moved from 154 to 158.0.8127.108 (CEF 158.0.7) on
30 December, with no code changes needed. That was the newest stable CEF release with
matching Rust bindings. It still has to be packaged and installed.

1. Write the update down as a repeatable script, including the build with H.264 and AAC.
   That build comes from Arch's `cef` package plus the `simdutf` library it was built with.
2. Check for new releases automatically, and aim to ship each one within a few days.

## 3 · Make it installable

1. **Shrink the package.** The documented 1.6 GB is mostly Chromium debug data. Stripping
   the stock library took under three seconds and cut it from 1.4 GB to 444 MB. The copy
   installed on this computer is 536 MB, or 193 MB compressed. The packaging script
   should strip this file every time.
2. **Build an optimized release.** Packages currently use the development build.
3. **Choose one launcher and one profile.** Keep the Elixir launcher, bundle its runtime
   as the installed copy does now, and offer to move the old profile across after a backup.
4. **Publish downloads.** Start with an Arch package (`agent-unibrow-bin`) and a plain
   archive with an install script. Add a `.deb` or AppImage after that works. Include
   checksums and build them automatically on each tagged release.
5. **Add a first-run screen.** Detect Claude Code, Codex and OpenCode, show which are
   signed in, and offer the password import. The browser should work with no agent.
6. **Make Gmail and Calendar optional.** Shipping a shared Google sign-in needs Google's
   review, because reading Gmail is a
   [restricted permission](https://developers.google.com/identity/protocols/oauth2/production-readiness/restricted-scope-verification).
   Until then, label it as an advanced step.

**Done when** a clean Arch install and a clean Ubuntu install each reach a first
completed agent task in under ten minutes, with no compiler and no file editing.

## 4 · Earn the daily driver label

Use it as your only browser for two weeks. Each time you open another one, write down
why. That list becomes the work queue.

| Measure | Target |
| --- | --- |
| Times you had to switch browsers | None in the last five days |
| Crashes or lost tabs | None in two weeks |
| Chromium security updates | Installed within a few days of release |
| Agent actions without a required approval | None |
| Weekly real errand | Less supervision time than doing it by hand |

## Assumptions

- The Elixir launcher is the one to keep.
- Arch comes first, then Ubuntu.

## Not yet verified

- The blocker over days of real browsing. Ten live sites loaded with it on, checked by
  their text and load times, without using each site by hand.
- The agent test suite on Chromium 158.
- The import screen with a real export, and choosing between several logins on one site.
- Whether a desktop-only app needs Google's paid security assessment for Gmail.
- Redistribution terms for the H.264 and AAC build in the installed copy. Check these
  before publishing any download that includes it.
