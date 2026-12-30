# Everyday browsing on Linux

[Roadmap · 04](unibrow-roadmap.html) · Checked 16 December 2026

## Install and remove

Build from the checkout root on Linux x86-64. Use current stable Rust with Cargo and a C++ compiler, CMake, pkg-config, binutils, Python 3, Git and the Linux development headers. The reference build used Rust 1.100.0. Allow space for Cargo artifacts, the CEF download, its unpacked runtime and a separate **1.6 GB** package. The first build requires network access.

```sh
cargo run -p shell --locked
# Or build a directory you can move to another compatible Linux desktop.
python3 scripts/linux-package.py target/unibrow-linux
python3 scripts/linux-package.py --check target/unibrow-linux
target/unibrow-linux/agent-unibrow
```

The package command refuses an existing destination. It uses the locked development profile, strips debug information and includes both app licenses, CEF, locales, data, credits and the CEF license. Copy the whole directory. Keep the executable next to `unibrow-cef/`. The package check resolves shared libraries without `LD_LIBRARY_PATH`. Check packages only from a trusted build.

| Symptom | What to check |
| --- | --- |
| Cargo fails on a system library | Install development packages for OpenSSL, D-Bus, fontconfig, Wayland, X11/XCB, libxkbcommon and libxkbcommon-x11. Install XKB layout data for keyboard mapping. |
| `--check` lists missing shared objects | Install the matching distribution packages. CEF uses NSS and NSPR, GTK/GLib, ATK/AT-SPI, Pango, Cairo, ALSA, CUPS, GBM, udev and X11 libraries. Run the check again on the destination. |
| Black window or GPU initialization failure | Run inside a graphical Wayland or X11 session with a working Vulkan driver. Check the user session bus and GPU driver. |
| Missing CEF files or wrong version | Try `--stock-cef` with a fresh Cargo target directory. A damaged cache can be moved aside before downloading again. Avoid mixing archives. |
| Print unavailable | See [printing](#printing-and-file-drop). PDF export still works independently. |

### Video and audio

Stock CEF 154.0.34 plays WebM with Opus. An MP4 with VP9 video and AAC sound can show a moving picture with no sound. H.264/AAC playback also needs a compatible codec-enabled build. Use one where permitted.

The package script uses an explicit `CEF_PATH` first, then the locally configured `.cef/nightly-codecs` runtime, then Cargo's stock CEF cache. A broken link stops packaging so an update cannot silently drop codec support. Use `--stock-cef` to explicitly package stock CEF.

Supply a matching flattened CEF runtime with `archive.json`, headers, libraries, resources, locales, `CREDITS.html` and `LICENSE.txt`. For Arch builds with `licenses/LICENSE-CEF` and embedded Chromium credits, install the `brotli` command so packaging can extract the matching credits from `resources.pak`.

```sh
CEF_PATH=/absolute/path/to/cef CARGO_TARGET_DIR=target/codec \
  python3 scripts/linux-package.py target/unibrow-codec
```

To test a codec-enabled package, run the following on a graphical desktop with FFmpeg, libvpx, libopus and AAC encoding available. The test plays local clips through silent Web Audio outputs and checks both players for signal after switching between joined panes.

```sh
python3 crates/evals/joined_audio.py target/unibrow-codec/agent-unibrow
```

### Removal

To uninstall, quit Unibrow and remove only the installed directory. Daily and Experiment keep their own data in `~/.local/share/agent-unibrow/` and `~/.local/share/agent-unibrow-experiment/` by default. Keep configuration, workspaces, keyring entries and provider credentials unless you mean to erase them. See [Privacy](PRIVACY.md).

### Nightly builds

The nightly runner can use an installed codec build. Link the matching runtime directory to `.cef/nightly-codecs` in this checkout. An explicit `CEF_PATH` takes precedence. The link is local and ignored by Git. Remove the link to return nightly testing to stock CEF. Rebuild the shell before running the standalone eval runner after switching runtimes.

**Verification scope.** Built from the stock download, checked missing assets, launched the movable package with temporary profiles and exercised WebM on the reference desktop. The build and package checks used the same Linux host. Joined playback was also checked locally with VP9/AAC, H.264/AAC and WebM/Opus using the Arch codec build. A fresh OS installation remains unverified.

## First visit

By default, Home opens with **Ask the agent** above **Recent** and **Focus sites**.
Press **Ctrl+L** to visit a site, then **Ctrl+T** to see it under Recent. Select **Pin** to keep it
under Pinned. Use **Customize this page** to rearrange the sections.

In **Settings → Preferences**, enter a website or `about:blank` under
**Default homepage**. Select **Save** or press **Enter**. The change applies
to startup and new tabs in this profile. **Reset** restores Unibrow Home.
You can also visit `unibrow://home/` directly.

To connect an agent, sign in through its CLI and select it under **Agent and keys**
or in the sidebar model menu. Use the sidebar for Anthropic API key entry.
See [agent setup](../README.md#agents).

## Keep control

The bar above the tabs shows the agent’s tab, site, current step and any background tabs. **Show** brings the page forward. **Esc** stops the request. **Alt+T** stops the agent and moves focus to its page. A pending approval is denied and queued steering is discarded. An action that already reached a site can still have effects. Check its receipt before repeating it.

| Shortcut | Result |
| --- | --- |
| Ctrl+L · Ctrl+T · Ctrl+Tab | Address bar, new tab, next tab |
| Right-click a tab · Layout | Join or separate a tab and choose how the panes fit together |
| Ctrl+click a tab · Ctrl+Shift+B | Toggle a split pane, pop the sidebar into its own tab or dock it |
| F6 | Cycle between address, page and chat. With an approval pending, enter review with Deny selected. Press again to return. |
| Tab or Shift+Tab · Enter or Space | In review, move between Deny and Approve once, then choose. The previous focus returns. |
| F8 · Ctrl+plus/minus | Toggle 200% text in the high-contrast approval panel, or zoom the web page separately |
| Ctrl+P · Ctrl+Q · Alt+R | Print, quit, reopen saved tabs |

## Restart and recovery

Enable **Settings → Preferences → Save tabs and chat drafts** in each profile that needs it. The default keeps drafts in memory across chat switches. Opting in stores plain text in `chats.sqlite3`. Checkpoints run about every 400 ms and on clean exit. A sudden exit can lose recent edits.

- The snapshot covers up to 100 tabs, including the active and split panes. It keeps HTTP(S) URLs without fragments. Local files, URLs with credentials and common sign-in query parameters reopen as Home. Other paths and queries can contain private text.
- Drafts return to their own chat. Masked key entry, form values, approval replies and agent instructions to resume work are excluded. Avoid typing secrets into ordinary drafts.
- **Previous session** indicates a clean exit. **Unexpected exit** indicates an unclean shutdown. A crashed renderer stays in the running window with a reload option.
- **Reopen tabs** loads saved addresses. **Start fresh** dismisses the previous tab list and keeps drafts. Neither choice sends a message or retries a commitment. Verify interrupted actions in their receipts. Disable recovery to erase the saved snapshot and drafts.

## Keyboard and screen reader checks

Run `python3 crates/evals/desktop_manual.py` in a desktop session. It opens an isolated invoice with two inputs. A synthetic approval for **$13.98** appears after about 13 seconds. It has no merchant or payment connection. Use `--popout` to exercise the split-view takeover path. Quit with Ctrl+Q to remove the temporary profile.

- Focus the page with Ctrl+L then F6. Enter `aby`, Tab to the second input and enter `d`. Check that the fixture reports `y / KeyY` on US and `y / KeyZ` on German. Switch back and commit `你好` using Fcitx5 Pinyin. Ctrl+A, Ctrl+C, End and Ctrl+V should duplicate the field.
- With Orca running, press F8 and F6. Listen for the amount and Deny. Tab to Approve once, Shift+Tab back to Deny and press Enter. Type another character to confirm focus returned. Check for `browser_click denied` in the terminal after quitting.
- With the popped sidebar, press Alt+T. Confirm the correct page receives input, the approval disappears and the chat still contains **Unsent quote**.

Verified on an isolated X11 display with both layouts, Pinyin, clipboard selection, focus return and an actual file drag. Orca speech logs contained the amount and both choices. UTF-16 tests cover emoji. AT-SPI currently covers the primary native controls and approval, with no exposure of page contents or draft text through that tree. F8 enlarges approval text only. Custom layouts without a matching XKB name use fallback keycodes.

## Printing and file drop

Ctrl+P or **Print…** renders the selected page into a private temporary directory. A separate GTK 3 process opens the system dialog. It needs Python 3 with PyGObject, Cairo bindings and Poppler GLib introspection. On Arch, check `gtk3`, `python-gobject`, `python-cairo` and `poppler-glib`. **Save page as PDF** uses CEF directly.

In the invoice fixture, drag the sample file shown in the terminal onto the upload field. Confirm the filename appears and the page stays put. Cancel printing once, then choose **Print to File** and a new PDF path. Check with `pdftotext` for **Invoice UB-2041** and **$56.46**. These checks produced one readable PDF and no duplicate. Physical printers were disabled.

Drop regular files directly on a compatible file input. Folders, symbolic links and multiple files on a single-file input are rejected. Unibrow does not press Submit. A website can upload the moment files are selected.

## Performance budget

The reference machine was an Intel Core i7-8700K at 3.70 GHz with 31.2 GiB usable RAM, Omarchy 4.5.0, Linux 7.2.15-4-omarchy and Wayland. The [raw runs](desktop-baseline.json) use the packaged development build with stock CEF. Each trial starts a fresh profile with a local fixture. Filesystem caches stay intact.

| Metric | Run 1 | Run 2 | Run 3 | Median |
| --- | ---: | ---: | ---: | ---: |
| Launch to page ready, ms | 843 | 421 | 417 | 421 |
| Input to second animation frame, ms | 15.9 | 21.0 | 20.9 | 20.9 |
| Peak summed RSS, MiB | 2714.8 | 2714.5 | 2723.8 | 2714.8 |
| Mean CPU, % of one core | 12.2 | 12.0 | 12.4 | 12.2 |
| Video frames | 274 | 273 | 274 | 274 |
| Dropped frames | 0 | 0 | 0 | 0 |
| Hidden first-tab animation callbacks | 0 | 0 | 0 | 0 |

The workload types into the first tab, opens nine others, splits the last two, plays a looping 640×360 VP8 WebM at 30 fps and returns to the first tab. All three runs retained the typed text. Startup includes the local page's second animation callback and loopback report. Input timing starts at the DOM input event. Both measurements are browser timing proxies. They exclude display scanout. RSS sums Linux process-group samples every 250 ms and counts shared pages more than once. The first launch took twice as long as the next two. Compare like-for-like cache and system load before attributing a change to the app.

**Budget.** Investigate any cost median more than 10% over the reference across three comparable trials. For a zero baseline, any positive median triggers investigation. A lost field, missing page, absent split, stalled video or more than two hidden callbacks fails a trial. On different hardware record a new reference first. Keep the same compositor, power mode, build profile, CEF and media fixture.

**One-hour watch.** A separate 3,600-second run on the pre-04 development build with codec-enabled CEF sampled a static $56.46 listing every minute. Observed 56 successful checks, 65.28 CPU seconds (1.81% of one core), 1,119.8 MiB peak sampled RSS and 996.4 MiB at the end. The fixture process stopped near minute 25. The same app process stayed alive and resumed checking after the fixture came back on the same port. The interruption limits comparisons. Use a fresh hour on stock CEF for package comparisons.

### Reproduce

Use a graphical Linux session with FFmpeg and libvpx for playback. The restart, performance and watch scripts use new profiles and loopback fixtures. Run the performance and watch workloads separately on an otherwise idle machine. Keep the watch terminal alive for the full hour.

```sh
cargo build -p shell --locked
python3 -m unittest discover -s crates/evals
python3 -u crates/evals/desktop_restart.py
python3 -u crates/evals/desktop_perf.py --binary target/unibrow-linux/agent-unibrow \
  --baseline docs/desktop-baseline.json --output target/desktop-trials.json
python3 -u crates/evals/desktop_watch.py
```

Use a new filename with `--output`. Omit `--baseline` to establish a local reference. The restart script checks clean quit, forced exit, pending approvals, unsent text, split order, saved layout, a second profile and erasure. Run `python3 crates/evals/pane_input.py` for input and focus checks in each layout and `python3 crates/evals/web_playlist.py` for playback across three local origins. To repeat the live-agent checks, use a configured test agent. These calls can consume provider quota.

```sh
python3 -u crates/evals/run_evals.py home-launch home-pins home-layout home-keys home-model \
  split-view-user split-pane-browse-alongside-agent background-tab sidebar-pop-out \
  stop-mid-task stop-approval-restart interrupt-race renderer-crash chat-survives-crash
```

### Results on 16 December

- Workspace tests passed with 314 passing and three ignored. All 16 Python unit tests passed.
- All 13 selected browser cases passed across runs. The grouped run passed 12 of 13. In the renderer-crash case the browser recovered but the receipt filter hid a quoted article byline. After narrowing the filter and adding regression tests, the isolated rerun returned the author and reported the crash.
- A separate clean-profile keyboard check started the packaged executable, used Ctrl+L then F6 to focus Home, tabbed to Save sample quote and pressed Enter. The chat and Home both showed the $56.46 receipt. Ctrl+Q exited cleanly.
