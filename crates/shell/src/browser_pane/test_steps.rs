//! `UNIBROW_TEST_PANE` steps: what the evals do to the pane as a user would.

use super::*;

impl BrowserPane {
    /// One `UNIBROW_TEST_PANE` step, done the way the user's input would
    /// do it, with the outcome logged to stderr. Steps: `zoom+`, `zoom-`,
    /// `zoom0`, `zoom:<percent>`, `click:X:Y`, `rclick:X:Y` (page pixels), `type:<text>`, `userclick:X:Y`
    /// (a click that counts as the user taking over), `menu:<label>`,
    /// `reader`, `mute`, `tab:<n>`, `wait`, `log`, `newtab` (Ctrl+T), `open:<address>`
    /// (typed in the address bar), `visits` (the history's URLs), `histmenu:back|forward` (the
    /// Back/Forward history list), `histpick:<n>` (its nth entry, nearest
    /// first), `shot:<name>`, `agentshot:<name>` (a frame of the agent's tab
    /// while it's in the background), and split view's `ctrltab:<n>`,
    /// `splitbutton`, `areaclick:X:Y` and `alongsideclick:X:Y` (wait for
    /// the agent to work in the other pane before clicking).
    pub(super) fn run_test_step(&mut self, step: &str, cx: &mut Context<Self>) {
        let (name, arg) = step.split_once(':').unwrap_or((step, ""));
        let xy = || {
            let mut it = arg.split(':').filter_map(|v| v.parse::<f32>().ok());
            Some((it.next()?, it.next()?))
        };
        eprintln!("pane test: {step}");
        match name {
            "playlist" => {
                self.stage_playlist(arg, cx);
                self.play_playlist(cx);
            }
            "playlist-stop" => self.stop_playlist(cx),
            "dropfile" => self.drop_files(self.active, 60., 60., &[arg.into()], cx),
            "print" => self.print_page(None, cx),
            "zoom+" => self.zoom(1, cx),
            "zoom-" => self.zoom(-1, cx),
            "zoom0" => self.zoom(0, cx),
            "zoom" => {
                // zoom:150 sets the active site's zoom to 150% at once.
                if let (Ok(percent), Some(t)) = (arg.parse::<f64>(), self.tabs.get(self.active)) {
                    let key = zoom_key(&t.chrome.url);
                    debug(|| format!("zoom {key} to {percent}%"));
                    self.site_zoom.insert(key, zoom_level_for(percent / 100.0));
                }
            }
            "shield" => self.toggle_shield(cx),
            "blocked" => eprintln!("pane test: blocked {}", self.chrome.blocked),
            "filllogin" => self.fill_login_clicked(cx),
            // Enter in the focused field, as the user presses it.
            "userenter" => {
                self.user_may_sign_in(None, cx);
                if let Some(v) = self.view() {
                    for down in [true, false] {
                        v.key(&KeyInput { layout: "", key: "enter", text: Some("\n"), modifiers: Modifiers::default(), down });
                    }
                }
            }
            "loginoffer" => eprintln!("pane test: offer {:?}", self.login_offer()),
            "offersave" => self.accept_login_offer(cx),
            "offernever" => self.refuse_login_offers(cx),
            "click" | "rclick" | "userclick" => {
                // userclick: the user clicking their page while the agent
                // works, which stops the agent if it's working in that tab.
                if name == "userclick" {
                    self.user_took_over(None, cx);
                }
                if let (Some(v), Some((x, y))) = (self.view(), xy()) {
                    let b = if name == "rclick" { rail_browser::MouseButton::Right } else { rail_browser::MouseButton::Left };
                    v.set_focus(true);
                    if name == "userclick" && self.can_observe() { v.manual_input(None); }
                    v.mouse_move(x, y, Modifiers::default());
                    v.mouse_button(x, y, b, false, 1, Modifiers::default());
                    v.mouse_button(x, y, b, true, 1, Modifiers::default());
                    if name == "rclick" {
                        self.user_right_click = Some((Instant::now(), x, y));
                    }
                }
            }
            // clicksel:<css selector>: a left click in the middle of that
            // element of the active page; signinsel does it as the user's own
            // click, which can lead to an offer to save the login.
            "clicksel" | "signinsel" => {
                let Some(t) = self.tabs.get(self.active) else { return };
                let (id, zoom) = (t.id, zoom_factor(t.zoom) as f32);
                let sel = serde_json::to_string(arg).unwrap_or_default();
                let rx = t.view.evaluate(&format!(
                    "(() => {{ const e = document.querySelector({sel}); if (!e) return null; \
                     const r = e.getBoundingClientRect(); return [r.x + r.width / 2, r.y + r.height / 2]; }})()"
                ));
                let (step, signing_in) = (step.to_string(), name == "signinsel");
                cx.spawn(async move |this, cx| {
                    let at = rx.await.ok().and_then(Result::ok).and_then(|v| {
                        let a = v["result"]["value"].as_array()?.clone();
                        Some((a.first()?.as_f64()? as f32, a.get(1)?.as_f64()? as f32))
                    });
                    let _ = this.update(cx, |pane, cx| {
                        let Some((x, y)) = at else {
                            eprintln!("pane test: {step}: no such element");
                            return;
                        };
                        let (x, y) = (x * zoom, y * zoom);
                        if signing_in {
                            pane.user_may_sign_in(Some((x, y)), cx);
                        }
                        let Some(t) = pane.tabs.iter().find(|t| t.id == id) else { return };
                        eprintln!("pane test: {step}: clicking at {x:.0},{y:.0}");
                        let m = Modifiers::default();
                        t.view.set_focus(true);
                        t.view.mouse_move(x, y, m);
                        t.view.mouse_button(x, y, rail_browser::MouseButton::Left, false, 1, m);
                        t.view.mouse_button(x, y, rail_browser::MouseButton::Left, true, 1, m);
                    });
                })
                .detach();
            }
            "menu" => {
                let found = self.menu.as_ref().and_then(|m| {
                    let chrome = &self.tabs.iter().find(|t| t.id == m.tab_id)?.chrome;
                    menu_entries(&m.info, chrome).into_iter().flatten().find(|(l, e, _)| *e && l.eq_ignore_ascii_case(arg))
                });
                match found {
                    Some((_, _, cmd)) => self.run_menu(cmd, cx),
                    None => eprintln!("pane test: no enabled menu item {arg:?} (menu open: {})", self.menu.is_some()),
                }
            }
            "playpause" => {
                if let Some(t) = self.tabs.get(self.active) { self.toggle_playback(t.id, cx); }
            }
            "reader" => self.toggle_reader(cx),
            "screenshot" => self.take_screenshot(cx),
            // Types text into the focused field (as committed keyboard input).
            "type" => {
                if let Some(v) = self.view() {
                    v.insert_text(arg);
                }
            }
            "newtab" => {
                // What Ctrl+T does, without the window focus.
                self.open_user_tab(cx);
                eprintln!("pane test: new tab, address bar {:?}", self.address.read(cx).text());
            }
            "bgtab" => {
                // bgtab:<url>: a background tab, as the agent opens one.
                let op = rail_browser::bridge::TabOp::New { url: Some(arg.to_string()), background: true, muted: false };
                if let Err(e) = self.apply_tab_op(op, cx) {
                    eprintln!("pane test: {step}: {e}");
                }
            }
            "open" => {
                // What typing an address and Enter does.
                self.navigate(arg, cx);
            }
            "visits" => {
                let q = browsing::HistoryQuery { text: None, site: None, since_days: None, limit: 50 };
                let urls: Vec<String> = self.store.history(&q).into_iter().map(|v| v.url).collect();
                eprintln!("pane test: visits={} {urls:?}", urls.len());
            }
            // Waits for a code card, then presses Fill.
            "fillcode" => {
                if self.code_card.is_some() {
                    self.fill_code(cx);
                } else {
                    self.test_steps.push_front(step.to_string());
                }
            }
            // Waits for a handoff, then presses Done.
            "handoffdone" => {
                if self.handoff.is_some() {
                    self.finish_handoff(true, cx);
                } else {
                    self.test_steps.push_front(step.to_string());
                }
            }
            // What Escape does over a fullscreen page.
            "esc" => {
                if let Some(v) = self.view().filter(|v| v.is_fullscreen()) {
                    v.exit_fullscreen();
                }
            }
            "js" | "jsfile" => {
                // js:<expression> evaluates in the active page and logs the
                // value (steps are split on ';', so keep it to one
                // expression); jsfile:<path> evaluates a file's script.
                let script = if name == "js" { arg.to_string() } else { std::fs::read_to_string(arg).unwrap_or_default() };
                if let Some(v) = self.view() {
                    let rx = v.evaluate(&script);
                    cx.spawn(async move |_, _| {
                        let out = match rx.await {
                            Ok(Ok(v)) => match &v["result"]["value"] {
                                serde_json::Value::String(s) => s.clone(),
                                serde_json::Value::Null => v.to_string(),
                                other => other.to_string(),
                            },
                            Ok(Err(e)) => format!("error: {e}"),
                            Err(_) => "error: no reply".into(),
                        };
                        eprintln!("pane test: js => {out}");
                    })
                    .detach();
                }
            }
            "shot" => {
                self.test_shot = Some(if arg.is_empty() { "shot".into() } else { arg.to_string() });
                if let Some(v) = self.view() {
                    v.invalidate();
                }
            }
            "agentshot" => {
                match self.agent_index().filter(|i| *i != self.active) {
                    Some(i) => {
                        self.test_agent_shot = Some(if arg.is_empty() { "agentshot".into() } else { arg.to_string() });
                        self.tabs[i].view.invalidate();
                    }
                    None => eprintln!("pane test: the agent isn't working in a background tab"),
                }
            }
            "histmenu" => {
                self.open_nav_menu(arg != "forward", cx);
                let items = self.nav_menu.as_ref().map(|m| m.items.clone());
                eprintln!("pane test: history menu {arg}: {items:?}");
            }
            "histpick" => {
                let pick = arg.parse::<usize>().ok().and_then(|n| {
                    let m = self.nav_menu.as_ref()?;
                    m.items.get(n).map(|(index, label)| (m.tab_id, *index, label.clone()))
                });
                match pick {
                    Some((tab_id, index, label)) => {
                        eprintln!("pane test: history jump to entry {index} ({label})");
                        self.jump_history(tab_id, index, cx);
                    }
                    None => eprintln!("pane test: no history menu item {arg}"),
                }
            }
            "mute" => {
                if let Some(id) = self.tabs.get(self.active).map(|t| t.id) {
                    self.toggle_mute(id, cx);
                }
            }
            "tab" => {
                if let Ok(i) = arg.parse::<usize>() {
                    self.activate(i, cx);
                }
            }
            // Split view (split.rs): ctrltab:<n> is a Ctrl+click on the nth
            // tab, splitbutton the toolbar button, areaclick:X:Y a click at
            // that point of the page area (whichever pane it's in).
            "ctrltab" => {
                if let Some(id) = arg.parse::<usize>().ok().and_then(|i| self.tabs.get(i)).map(|t| t.id) {
                    self.toggle_split_member(id, cx);
                }
            }
            // Folds the nth tab's frame in the tab bar, or opens it out.
            "collapse" | "expand" => {
                if let Some(id) = arg.parse::<usize>().ok().and_then(|i| self.tabs.get(i)).map(|t| t.id) {
                    self.collapse_frame(id, name == "collapse", cx);
                }
            }
            "tabright" => {
                let i = arg.parse::<usize>().unwrap_or_default();
                if let Some(tab) = self.tabs.get(i) {
                    self.tab_menu = Some((tab.id, point(px(120.), px(18.))));
                    cx.notify();
                }
            }
            "membership" => self.change_membership(cx),
            "layout" => {
                if let Some(&(layout, _)) = split::Layout::choices(self.split_shown().len())
                    .iter().find(|(l, _)| format!("{l:?}") == arg)
                {
                    self.choose_layout(layout, cx);
                    let cells = self.split_cells();
                    for (i, c) in &cells {
                        let origin = self.geometry.get().bounds.unwrap().origin;
                        let p = point(origin.x + px(c.x + c.w / 2.), origin.y + px(c.y + c.h / 2.));
                        assert_eq!(self.hit(p).unwrap().0, *i);
                    }
                    eprintln!("pane test: layout {layout:?} cells={} active={}", cells.len(), self.active);
                }
            }
            "closeactive" => self.close_tab(self.active, cx),
            "pinagent" => {
                self.agent_tab = self.tabs.first().map(|t| AgentTab { id: t.id, chosen: true });
            }
            "paneclick" => {
                // The middle of the requested pane, in window coordinates.
                let (index, cell) = self.split_cells()[arg.parse::<usize>().unwrap()];
                let origin = self.geometry.get().bounds.unwrap().origin;
                let p = point(origin.x + px(cell.x + cell.w / 2.), origin.y + px(cell.y + cell.h / 2.));
                let (i, x, y) = self.hit(p).unwrap();
                assert_eq!(index, i);
                self.user_took_over(Some(i), cx);
                self.activate(i, cx);
                let v = self.view().unwrap();
                let m = Modifiers::default();
                v.set_focus(true);
                v.mouse_move(x, y, m);
                v.mouse_button(x, y, rail_browser::MouseButton::Left, false, 1, m);
                v.mouse_button(x, y, rail_browser::MouseButton::Left, true, 1, m);
                v.wheel(x, y, 0., -100., m);
                eprintln!("pane input: active={i} agent={:?}", self.agent_index());
            }
            "splitbutton" => self.toggle_split(cx),
            "areaclick" | "alongsideclick" => {
                let agent_in_other_pane = self.agent_index().is_some_and(|i| {
                    i != self.active && self.split_shown().contains(&self.tabs[i].id)
                });
                if name == "alongsideclick" && !(self.agent_busy && self.agent_driving && agent_in_other_pane) {
                    self.test_steps.push_front(step.to_string());
                    return;
                }
                let origin = self.geometry.get().bounds.map(|b| b.origin).unwrap_or_default();
                let Some((x, y)) = xy() else { return };
                match self.hit(point(origin.x + px(x), origin.y + px(y))) {
                    Some((i, lx, ly)) => {
                        self.user_took_over(Some(i), cx);
                        if i != self.active {
                            self.activate(i, cx);
                        }
                        let v = &self.tabs[self.active].view;
                        let b = rail_browser::MouseButton::Left;
                        v.set_focus(true);
                        v.mouse_move(lx, ly, Modifiers::default());
                        v.mouse_button(lx, ly, b, false, 1, Modifiers::default());
                        v.mouse_button(lx, ly, b, true, 1, Modifiers::default());
                        eprintln!("pane test: areaclick went to tab {} at {lx:.0},{ly:.0}", self.tabs[self.active].id);
                    }
                    None => eprintln!("pane test: areaclick hit no page"),
                }
            }
            "log" => {
                for (i, t) in self.tabs.iter().enumerate() {
                    let st = t.view.page_state();
                    let url: String = t.chrome.url.chars().take(90).collect();
                    eprintln!(
                        "pane test: tab {i} id={} active={} agent={} opener={:?} visibility={:?} url={url} title={:?} zoom={:.0}% css={}x{} favicon={:?} audible={} muted={} reader_of={:?}",
                        t.id,
                        i == self.active,
                        Some(i) == self.agent_index() && self.agent_tab.is_some(),
                        t.opener,
                        t.view.visibility(),
                        t.chrome.title,
                        zoom_factor(t.zoom) * 100.0,
                        st.width,
                        st.height,
                        t.favicon.as_ref().map(|f| f.size(0)),
                        t.audio.audible,
                        t.audio.muted,
                        t.chrome.reader_of,
                    );
                }
                eprintln!("pane test: joined={} arrangement={:?} open={} active={}", self.split_shown().len(), self.layout(), self.tabs.len(), self.active);
                let painted = self.tabs.get(self.active).is_some_and(|t| t.painted);
                eprintln!("pane test: painted_since_load={painted} split={:?}", self.split_shown());
                let menu = self.menu.as_ref().map(|m| (m.x, m.y, m.info.clone()));
                eprintln!("pane test: menu={menu:?} notice={:?}", self.notice.as_ref().map(|n| &n.0));
            }
            _ => {}
        }
    }
}
