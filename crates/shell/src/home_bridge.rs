//! The home page's side of the app: what the shell tells the page
//! (`publish_home`) and the commands the page sends back (`home_cmd`).

use super::*;

impl Shell {
    /// Tells the home page what the shell knows (agent, model, keys, Jev
    /// progress) and has open home tabs show it.
    pub(super) fn publish_home(&mut self, cx: &mut Context<Self>) {
        let kind = self.settings.backend;
        let choices = BackendKind::ALL
            .into_iter()
            .filter(|k| *k != BackendKind::AnthropicApi)
            .map(|k| {
                let models = match k {
                    BackendKind::OpenCode => self.opencode_models.clone().unwrap_or_default(),
                    _ => agent_core::models::known(k),
                };
                (backend_id(k), k.label().to_string(), models.into_iter().map(|m| (m.id, m.label)).collect())
            })
            .collect();
        home::publish(home::Status {
            agent: kind.label().to_string(),
            model: self.model_label(kind),
            busy: self.busy,
            keys: self.home_keys,
            jev_progress: self.jev_progress.clone(),
            choices,
            backend: backend_id(kind),
            model_id: self.settings.model(kind).to_string(),
            trace: self
                .trace
                .entries()
                .iter()
                .rev()
                .take(10)
                .rev()
                .map(|e| {
                    let kind = serde_json::to_value(e.kind).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
                    (kind, e.summary.clone(), e.at.timestamp())
                })
                .collect(),
            settings: serde_json::to_value(&self.settings).unwrap_or_default(),
            chat_id: self.chat_id,
        });
        self.browser.update(cx, |b, _| b.refresh_home());
    }

    /// Does what the home page asked (homepage H3). The command was checked
    /// by `home::parse_cmd`; here it's checked against the app's state too
    /// (the site is a focus site, the model is one on offer).
    pub(super) fn home_cmd(&mut self, cmd: home::Cmd, cx: &mut Context<Self>) {
        use home::Cmd;
        let done: Result<String, String> = match cmd {
            Cmd::Refused(why) => Err(why),
            Cmd::NewTab { url } => {
                self.browser.update(cx, |b, cx| b.open_in_new_tab(&url, cx));
                Ok(format!("opened {url} in a new tab"))
            }
            Cmd::OpenFolder { which } => match home::folder(&which) {
                // Test instances never open windows on the desktop.
                Some(dir) if router::instance::test() => {
                    Ok(format!("opened the {which} folder (test instance: not shown) {}", dir.display()))
                }
                Some(dir) => {
                    let _ = std::fs::create_dir_all(&dir);
                    match std::process::Command::new("xdg-open").arg(&dir).spawn() {
                        Ok(_) => Ok(format!("opened the {which} folder")),
                        Err(e) => Err(format!("couldn't open {}: {e}", dir.display())),
                    }
                }
                None => Err(format!("no folder {which}")),
            },
            Cmd::Show { tab, site, page } => {
                self.sidebar_open = true;
                self.site_view = None;
                match tab.as_str() {
                    "chat" => {
                        self.tab = SidebarTab::Chat;
                        self.focus_chat_pending = true;
                    }
                    "history" | "bookmarks" | "trace" => {
                        self.tab = SidebarTab::History;
                        self.history_sub = match tab.as_str() {
                            "bookmarks" => HistorySub::Bookmarks,
                            "trace" => HistorySub::Trace,
                            _ => HistorySub::Visits,
                        };
                    }
                    "explained" => {
                        self.show_settings(settings_tab::SettingsSub::Explained, cx);
                        if let Some(p) = page {
                            self.explained_page = p;
                        }
                    }
                    _ => {
                        self.tab = SidebarTab::Focus;
                        if let Some(site) = site.filter(|s| self.store.is_focused(s)) {
                            self.site_view = Some(site);
                        }
                    }
                }
                Ok(format!("showed {tab}"))
            }
            Cmd::DemoQuote { .. } if self.busy || self.needs_key || self.sharing() || self.preview.is_some() =>
                Err("Finish the current request or cancel setup before starting a sample.".into()),
            Cmd::DemoQuote { nuts, saddles } => {
                let cents = nuts * 1398 + saddles * 950;
                let total = format!("${}.{:02}", cents / 100, cents % 100);
                let id = self.chats.create();
                let receipt = format!("Sample quote · {total}\n{nuts} × TUSQ XL Jazz Bass nut at $13.98\n{saddles} × Bone saddle at $9.50\nNo tax or shipping. Calculated locally. No order placed.");
                self.chats.append(id, "system", &receipt);
                self.chats.rename(id, &format!("Sample quote · {total}"));
                self.tab = SidebarTab::Chat;
                self.sidebar_open = true;
                self.switch_chat(id, cx);
                Ok(format!("Local quote receipt · {total}"))
            }
            Cmd::OpenChat { id } => match self.chats.get(id) {
                None => Err(format!("there's no chat {id}")),
                Some(_) if self.busy && id != self.chat_id => {
                    Err("the agent is working in this chat; let it finish or press Stop first".into())
                }
                Some(chat) => {
                    self.tab = SidebarTab::Chat;
                    self.sidebar_open = true;
                    self.switch_chat(id, cx);
                    self.focus_chat_pending = true;
                    Ok(format!("opened the chat “{}”", chat.title))
                }
            },
            Cmd::Ask { .. } | Cmd::FillChat { .. } if self.needs_key =>
                Err("Finish or cancel API key setup first.".into()),
            Cmd::FillChat { text } => {
                self.tab = SidebarTab::Chat;
                self.sidebar_open = true;
                self.input.update(cx, |i, cx| i.set_text(&text, cx));
                self.focus_chat_pending = true;
                Ok("filled the chat box".into())
            }
            Cmd::Ask { text } => {
                self.tab = SidebarTab::Chat;
                self.sidebar_open = true;
                self.submit(text, cx);
                Ok("asked the agent".into())
            }
            Cmd::SetAgent { .. } if self.busy || self.sharing() || self.preview.is_some() =>
                Err("Finish or cancel the current request before switching agents.".into()),
            Cmd::SetAgent { backend, model } => {
                match serde_json::from_value::<BackendKind>(serde_json::json!(backend)) {
                    Ok(kind) if kind != BackendKind::AnthropicApi => {
                        let offered = match kind {
                            BackendKind::OpenCode => self.opencode_models.clone().unwrap_or_default(),
                            _ => agent_core::models::known(kind),
                        };
                        if model.is_empty() {
                            self.model_menu_open = false;
                            self.switch_backend(kind, cx);
                            Ok(format!("set the agent to {}", kind.label()))
                        } else if offered.iter().any(|m| m.id == model) {
                            self.select_model(kind, model.clone(), cx);
                            Ok(format!("set the agent to {} · {model}", kind.label()))
                        } else {
                            Err(format!("{model} isn't a {} model on offer", kind.label()))
                        }
                    }
                    _ => Err(format!("unknown agent {backend}")),
                }
            }
            Cmd::LearnJev { site } if self.store.is_focused(&site) || self.store.is_focused(&format!("www.{site}")) => {
                let key = router::site::bare_host(&site);
                if self.jev_progress.contains_key(&key) {
                    Err(format!("Jev is already learning {key}"))
                } else {
                    self.learn_with_jev(key.clone(), cx);
                    Ok(format!("learn_jev {key}"))
                }
            }
            Cmd::ToggleJev { site } => {
                let key = router::site::bare_host(&site);
                match self.store.jev_site(&key).filter(|j| j.status == "ready") {
                    Some(j) => {
                        self.store.set_jev_enabled(&key, !j.enabled);
                        Ok(format!("turned Jev {} for {key}", if j.enabled { "off" } else { "on" }))
                    }
                    None => Err(format!("Jev hasn't learned {key}")),
                }
            }
            Cmd::LearnJev { site } => Err(format!("{site} isn't a focus site")),
            Cmd::PauseWatch { id } => {
                self.store.pause_watch(id, true);
                Ok(format!("paused watch #{id}"))
            }
            Cmd::CheckWatch { id } => {
                self.store.check_watch_soon(id);
                Ok(format!("check_watch #{id}"))
            }
            Cmd::RemoveWatch { id } => {
                self.store.remove_watch(id);
                Ok(format!("removed watch #{id}"))
            }
            Cmd::RemoveBookmark { url } => {
                self.store.remove_bookmark(&url);
                Ok(format!("removed the bookmark {url}"))
            }
            Cmd::SaveLayout { layout } => match layout.save() {
                Ok(()) => Ok("saved the layout".into()),
                Err(e) => Err(format!("couldn't save the layout: {e}")),
            },
            Cmd::Pin { url, title } => {
                if self.store.pin(&url, &title) {
                    Ok(format!("pinned {url}"))
                } else {
                    Err(format!("{url} is already pinned, or there are {} pins", browsing::home_pins::MAX_PINS))
                }
            }
            Cmd::Unpin { url } => {
                self.store.unpin(&url);
                Ok(format!("unpinned {url}"))
            }
            Cmd::MovePin { url, by } => {
                self.store.move_pin(&url, by);
                Ok(format!("moved the pin {url}"))
            }
            Cmd::Customized(what) => Ok(format!("the agent changed the page: {what}")),
        };
        match done {
            Ok(what) => self.trace.push(Kind::Info, format!("Home: {what}"), None),
            Err(why) => self.trace.push(Kind::Info, format!("Home: refused: {why}"), None),
        };
        self.publish_home(cx);
        cx.notify();
    }

    /// Looks up which keys are saved (off the UI thread: it reads the
    /// keyring), then updates the home page.
    pub(super) fn check_home_keys(&mut self, cx: &mut Context<Self>) {
        let task = cx.background_spawn(async { home::Keys::check(load_api_key().is_some()) });
        cx.spawn(async move |this, cx| {
            let keys = task.await;
            let _ = this.update(cx, |this, cx| {
                this.home_keys = keys;
                this.publish_home(cx);
            });
        })
        .detach();
    }
}
