//! The Settings sidebar tab. Its sub-tabs: Models (which agent and model do
//! the work), Credentials (what's set up, never the secrets themselves),
//! Preferences, and the Explained guide.

use agent_core::BackendKind;
use gpui::{AnyElement, Context, Div, IntoElement, SharedString, Stateful, Window, div, prelude::*, px, rgb};

use crate::{Shell, SidebarTab, explained, home, preferences::SidebarSide, sidebar_width, theme};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum SettingsSub {
    #[default]
    Models,
    Credentials,
    Preferences,
    Explained,
}

impl SettingsSub {
    pub(crate) const ALL: [Self; 4] = [Self::Models, Self::Credentials, Self::Preferences, Self::Explained];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Models => "Models",
            Self::Credentials => "Credentials",
            Self::Preferences => "Preferences",
            Self::Explained => "Explained",
        }
    }

    /// The name in element ids and test steps.
    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Models => "models",
            Self::Credentials => "credentials",
            Self::Preferences => "preferences",
            Self::Explained => "explained",
        }
    }

    pub(crate) fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.key() == key)
    }
}

/// Which agent commands are installed: Claude Code, Codex, OpenCode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Commands {
    pub claude: bool,
    pub codex: bool,
    pub opencode: bool,
}

impl Commands {
    fn check() -> Self {
        Self { claude: on_path("claude"), codex: on_path("codex"), opencode: on_path("opencode") }
    }

    fn has(&self, kind: BackendKind) -> Option<bool> {
        match kind {
            BackendKind::ClaudeCode => Some(self.claude),
            BackendKind::Codex => Some(self.codex),
            BackendKind::OpenCode => Some(self.opencode),
            BackendKind::AnthropicApi => None,
        }
    }
}

/// Whether `name` is a program on the PATH, the way the backends start it.
fn on_path(name: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths)
            .any(|dir| std::fs::metadata(dir.join(name)).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0))
    })
}

/// One line of setup status: what it is, whether it's there, and what to
/// do about it. Never the secret.
struct Status {
    id: &'static str,
    name: &'static str,
    ready: bool,
    state: String,
    help: String,
}

impl Shell {
    /// Opens Settings at `sub`, loading what that page shows.
    pub(crate) fn show_settings(&mut self, sub: SettingsSub, cx: &mut Context<Self>) {
        self.tab = SidebarTab::Settings;
        self.settings_sub = sub;
        match sub {
            SettingsSub::Models => self.load_opencode_models(cx),
            SettingsSub::Credentials => self.check_credentials(cx),
            SettingsSub::Preferences => self.home_layout = Some(home::Layout::load()),
            SettingsSub::Explained => {}
        }
        cx.notify();
    }

    /// Looks the keys and agent commands up again (off the main thread:
    /// the keyring can be slow).
    pub(crate) fn check_credentials(&mut self, cx: &mut Context<Self>) {
        self.check_home_keys(cx);
        let task = cx.background_spawn(async { Commands::check() });
        cx.spawn(async move |this, cx| {
            let found = task.await;
            let _ = this.update(cx, |this, cx| {
                this.commands = Some(found);
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn render_settings(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let sub = self.settings_sub;
        let bar = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(rgb(theme::RULE))
            .children(SettingsSub::ALL.into_iter().map(|key| {
                let selected = sub == key;
                div()
                    .id(SharedString::from(format!("settings-sub-{}", key.key())))
                    .debug_selector(|| format!("settings-sub-{}", key.key()))
                    .px_3()
                    .py(px(3.))
                    .rounded_md()
                    .text_xs()
                    .text_color(rgb(if selected { theme::FG } else { theme::MUTED }))
                    .when(selected, |d| d.bg(rgb(theme::RAISED)))
                    .when(!selected, |d| d.cursor_pointer().hover(|s| s.text_color(rgb(theme::FG))))
                    .on_click(cx.listener(move |this, _, _, cx| this.show_settings(key, cx)))
                    .child(key.label())
            }));
        let body = match sub {
            SettingsSub::Models => self.render_settings_models(cx),
            SettingsSub::Credentials => self.render_settings_credentials(cx),
            SettingsSub::Preferences => self.render_settings_preferences(cx),
            SettingsSub::Explained => {
                let me = cx.entity().downgrade();
                let me2 = me.clone();
                explained::render(
                    self.explained_page,
                    move |page, _, cx| {
                        let _ = me2.update(cx, |this, cx| {
                            this.explained_page = page;
                            cx.notify();
                        });
                    },
                    move |text, window, cx| {
                        let _ = me.update(cx, |this, cx| this.use_example(text, window, cx));
                    },
                )
                .into_any_element()
            }
        };
        div().flex().flex_col().flex_1().min_h(px(0.)).child(bar).child(body).into_any_element()
    }

    fn settings_page(id: &'static str) -> Stateful<Div> {
        div().id(id).flex().flex_col().flex_1().min_h(px(0.)).overflow_y_scroll().px_3().py_3().gap_3()
    }

    fn settings_heading(text: &'static str) -> Div {
        div().text_xs().text_color(rgb(theme::ACCENT)).child(text)
    }

    fn settings_note(text: impl Into<SharedString>) -> Div {
        div().text_xs().text_color(rgb(theme::MUTED)).child(text.into())
    }

    /// Every agent with its models; picking one switches to it.
    fn render_settings_models(&self, cx: &mut Context<Self>) -> AnyElement {
        let current = (self.chat.settings.backend, self.chat.settings.model(self.chat.settings.backend).to_string());
        let mut page = Self::settings_page("settings-models")
            .child(Self::settings_heading("AGENT AND MODEL"))
            .child(Self::settings_note(format!(
                "In use: {} · {}. Picking another switches right away; the chat stays.",
                current.0.label(),
                self.model_label(current.0)
            )));
        // The API-key backend is left out, as in the Model menu.
        for kind in BackendKind::ALL.into_iter().filter(|k| *k != BackendKind::AnthropicApi) {
            let in_use = current.0 == kind;
            let plan = match kind {
                BackendKind::ClaudeCode => "Your Claude plan",
                BackendKind::Codex => "Your ChatGPT plan",
                BackendKind::OpenCode => "Your providers",
                BackendKind::AnthropicApi => "Billed to your API key",
            };
            let models = match kind {
                BackendKind::OpenCode => self.model_menu.opencode_models.clone().unwrap_or_default(),
                _ => agent_core::models::known(kind),
            };
            let mut group = div()
                .flex()
                .flex_col()
                .rounded_md()
                .border_1()
                .border_color(rgb(if in_use { theme::ACCENT } else { theme::RULE }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .py_1()
                        .child(div().text_sm().text_color(rgb(if in_use { theme::ACCENT } else { theme::FG })).child(kind.label()))
                        .child(div().flex_1())
                        .child(Self::settings_note(if in_use { "In use" } else { plan })),
                );
            if models.is_empty() {
                group = group.child(div().px_2().pb_1().child(Self::settings_note(if kind == BackendKind::OpenCode {
                    "Loading… (or none yet: sign in with `opencode auth login`)"
                } else {
                    "No models found"
                })));
            }
            for m in models {
                let selected = in_use && current.1 == m.id;
                let id = m.id.clone();
                group = group.child(
                    div()
                        .id(SharedString::from(format!("settings-model-{}-{}", kind.label(), m.id)))
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .py(px(4.))
                        .text_sm()
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(theme::RAISED)))
                        .on_click(cx.listener(move |this, _, _, cx| this.select_model(kind, id.clone(), cx)))
                        .child(div().w(px(12.)).text_color(rgb(theme::ACCENT)).child(if selected { "✓" } else { "" }))
                        .child(div().text_color(rgb(if selected { theme::ACCENT } else { theme::FG })).child(m.label))
                        .child(div().flex_1())
                        .child(Self::settings_note(m.note)),
                );
            }
            page = page.child(group);
        }
        page.into_any_element()
    }

    /// What's set up, in words: found or missing, and how to fix it.
    fn credential_rows(&self) -> Vec<Status> {
        let keys = &self.home_keys;
        let experiment = crate::experiment() && !router::instance::beam_connected();
        let mut rows = Vec::new();
        for (kind, id, sign_in) in [
            (BackendKind::ClaudeCode, "credential-claude", "claude"),
            (BackendKind::Codex, "credential-codex", "codex login"),
            (BackendKind::OpenCode, "credential-opencode", "opencode auth login"),
        ] {
            let found = self.commands.and_then(|c| c.has(kind));
            rows.push(Status {
                id,
                name: kind.label(),
                ready: found == Some(true),
                state: match found {
                    None => "Checking…".into(),
                    Some(true) => "Installed".into(),
                    Some(false) => "Not installed".into(),
                },
                help: match found {
                    Some(false) => format!("Install the `{}` command to use this agent.", sign_in.split(' ').next().unwrap_or(sign_in)),
                    _ => format!("Signs in through its own command, not through Unibrow: run `{sign_in}` in a terminal."),
                },
            });
        }
        rows.push(Status {
            id: "credential-anthropic",
            name: "Anthropic API key",
            ready: keys.anthropic,
            state: if keys.anthropic { "Saved in the keyring".into() } else { "Not saved".into() },
            help: "Only the API key agent uses it. Unibrow asks for it when that agent is chosen.".into(),
        });
        rows.push(Status {
            id: "credential-jev",
            name: "Jev",
            ready: keys.jev,
            state: if keys.jev { "Key saved".into() } else { "No key".into() },
            help: if keys.jev {
                "Answers on focus sites it has learned, without Claude.".into()
            } else {
                "Save one in a terminal: secret-tool store --label=\"agent-unibrow Jev key\" service agent-unibrow-models account jev".into()
            },
        });
        rows.push(Status {
            id: "credential-google",
            name: "Google (Gmail and Calendar)",
            ready: keys.gmail_signed_in,
            state: if experiment && router::instance::beam_desktop() {
                "Off in the standard workspace".into()
            } else if experiment {
                "Off in the experiment profile".into()
            } else if keys.gmail_signed_in {
                "Signed in".into()
            } else if keys.gmail_client {
                "Not signed in".into()
            } else {
                "Not set up".into()
            },
            help: if router::instance::beam_desktop() && !keys.gmail_signed_in {
                let client = rail_api::client_secret_path().unwrap_or_default();
                format!("Launch with --connected and put your OAuth client at {}. Google asks for consent on first use.", client.display())
            } else if experiment {
                "Google tools are disabled here.".into()
            } else if keys.gmail_signed_in {
                "The agent can read mail and the calendar; sending and changes ask first.".into()
            } else if keys.gmail_client {
                "Sign in from a terminal: agent-unibrow --google-signin".into()
            } else {
                "Put your Google client file in the config folder as google_client.json, then run: agent-unibrow --google-signin".into()
            },
        });
        rows
    }

    #[cfg(test)]
    pub(crate) fn credential_text(&self) -> String {
        self.credential_rows().iter().map(|r| format!("{} | {} | {}\n", r.name, r.state, r.help)).collect()
    }

    fn render_settings_credentials(&self, cx: &mut Context<Self>) -> AnyElement {
        let row = |s: Status| {
            div()
                .id(s.id)
                .flex()
                .flex_col()
                .gap(px(2.))
                .py_1()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().text_color(rgb(if s.ready { theme::OK } else { theme::WARN })).child("●"))
                        .child(div().text_sm().text_color(rgb(theme::FG)).child(s.name))
                        .child(div().flex_1())
                        .child(div().text_xs().text_color(rgb(if s.ready { theme::OK } else { theme::WARN })).child(s.state)),
                )
                .child(div().pl(px(20.)).child(Self::settings_note(s.help)))
        };
        let mut rows = self.credential_rows().into_iter();
        let agents: Vec<_> = rows.by_ref().take(4).map(&row).collect();
        let services: Vec<_> = rows.map(&row).collect();

        // What Jev has learned, site by site.
        let learned = self.lists.jev_sites(&self.store);
        let sites: Vec<_> = self
            .lists
            .focus_sites(&self.store)
            .iter()
            .map(|f| {
                let key = router::site::bare_host(&f.site);
                let line = self.jev_status_line(&key, learned.get(&key));
                div()
                    .flex()
                    .gap_2()
                    .text_xs()
                    .child(div().flex_none().text_color(rgb(theme::FG)).child(f.site.clone()))
                    .child(div().flex_1().min_w(px(0.)).text_color(rgb(theme::MUTED)).child(line.unwrap_or_else(|| "Not learned yet".into())))
            })
            .collect();
        let no_sites = sites.is_empty();
        let (strict, focus_only) = {
            let p = self.policy.lock().unwrap_or_else(|e| e.into_inner());
            (p.strict_reads(), p.focus_only())
        };

        Self::settings_page("settings-credentials")
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(Self::settings_heading("AGENTS"))
                    .child(div().flex_1())
                    .child(
                        Self::small_button("credentials-check".into(), "Check again", false)
                            .on_click(cx.listener(|this, _, _, cx| this.check_credentials(cx))),
                    ),
            )
            .child(Self::settings_note("Unibrow shows whether each one is set up. It never shows a key or a password."))
            .children(agents)
            .child(Self::settings_heading("CONNECTED SERVICES"))
            .children(services)
            .child(Self::settings_heading("JEV ON FOCUS SITES"))
            .children(sites)
            .when(no_sites, |d| d.child(Self::settings_note("No focus sites yet.")))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w(px(0.)).child(Self::settings_note(format!(
                        "Privacy: strict reads {} · focus sites only {}. Saved logins, site permissions and limits are in Focus.",
                        if strict { "on" } else { "off" },
                        if focus_only { "on" } else { "off" }
                    ))))
                    .child(
                        Self::small_button("settings-open-focus".into(), "Open Focus", false)
                            .on_click(cx.listener(|this, _, window, cx| this.select_tab(SidebarTab::Focus, window, cx))),
                    ),
            )
            .into_any_element()
    }

    /// Changes the home page's saved look and redraws open home pages.
    fn save_home_layout(&mut self, change: impl FnOnce(&mut home::Layout), cx: &mut Context<Self>) {
        let mut layout = home::Layout::load();
        change(&mut layout);
        if let Err(e) = layout.save() {
            self.notice(format!("Couldn't save the home page setting ({e})."));
            cx.notify();
            return;
        }
        self.home_layout = Some(layout);
        for pane in std::iter::once(&self.chat.browser).chain(self.background.values().map(|c| &c.browser)) {
            pane.read(cx).refresh_home_theme();
        }
        cx.notify();
    }

    pub(crate) fn set_sidebar_width(&mut self, width: f32, cx: &mut Context<Self>) {
        self.sidebar.width = sidebar_width::clamp(width);
        sidebar_width::save(self.sidebar.width);
        cx.notify();
    }

    fn render_settings_preferences(&self, cx: &mut Context<Self>) -> AnyElement {
        let layout = self.home_layout.clone().unwrap_or_default();
        let theme_now = if home::THEMES.contains(&layout.theme.as_str()) { layout.theme.clone() } else { "dark".to_string() };
        let large = self.access.large;
        let width = self.sidebar.width;
        let choice = |id: String, label: &'static str, on: bool| Self::small_button(id.into(), label, on);
        let line = |name: &'static str, note: &'static str| {
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.))
                .child(div().text_sm().text_color(rgb(theme::FG)).child(name))
                .child(Self::settings_note(note))
        };
        let setting = || div().flex().items_center().flex_wrap().gap_2();
        Self::settings_page("settings-preferences")
            .child(
                div().flex().flex_col().flex_none().gap_2()
                    .child(Self::settings_heading("DEFAULT HOMEPAGE"))
                    .child(Self::settings_note("Opens at startup and in new tabs. Enter a website or about:blank."))
                    .child(
                        div().flex().items_center().gap_2()
                            .child(div().flex_1().min_w(px(0.)).debug_selector(|| "homepage-input".into())
                                .child(self.homepage.input.clone()))
                            .child(Self::small_button("homepage-save".into(), "Save", true)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let text = this.homepage.input.read(cx).text().to_owned();
                                    this.save_homepage(&text, cx);
                                })))
                            .child(Self::small_button("homepage-reset".into(), "Reset", false)
                                .on_click(cx.listener(|this, _, _, cx| this.save_homepage("", cx)))),
                    )
                    .when_some(self.homepage.feedback, |d, (message, color)| {
                        d.child(div().text_xs().text_color(rgb(color)).child(message))
                    }),
            )
            .child(Self::settings_heading("APPROVALS"))
            .child(
                setting().child(line("Large approval text", "Doubles the text of approval requests in keyboard review (F6). Also F8.")).child(
                    choice("appearance-large".into(), if large { "● On" } else { "Off" }, large)
                        .on_click(cx.listener(|this, _, window: &mut Window, cx| this.toggle_large(window, cx))),
                ),
            )
            .child(Self::settings_heading("UNIBROW HOME"))
            .child(setting().child(line("Theme", "Dark uses Unibrow's own colors. Auto follows the desktop.")).children(
                home::THEMES.iter().map(|name| {
                    let label = match *name {
                        "light" => "Light",
                        "auto" => "Auto",
                        _ => "Dark",
                    };
                    choice(format!("appearance-theme-{name}"), label, theme_now == *name).on_click(cx.listener(
                        move |this, _, _, cx| this.save_home_layout(|l| l.theme = name.to_string(), cx),
                    ))
                }),
            ))
            .child(
                setting()
                    .child(line("Density", "Compact fits more of the home page on screen."))
                    .child(choice("appearance-roomy".into(), "Roomy", !layout.compact).on_click(cx.listener(
                        move |this, _, _, cx| this.save_home_layout(|l| l.compact = false, cx),
                    )))
                    .child(choice("appearance-compact".into(), "Compact", layout.compact).on_click(cx.listener(
                        move |this, _, _, cx| this.save_home_layout(|l| l.compact = true, cx),
                    ))),
            )
            .child(Self::settings_heading("SIDEBAR"))
            .child(
                setting()
                    .child(div().flex_1().text_sm().child("Position"))
                    .child(choice("sidebar-left".into(), "Left", self.sidebar.side == SidebarSide::Left)
                        .on_click(cx.listener(|this, _, _, cx| this.set_sidebar_side(SidebarSide::Left, cx))))
                    .child(choice("sidebar-right".into(), "Right", self.sidebar.side == SidebarSide::Right)
                        .on_click(cx.listener(|this, _, _, cx| this.set_sidebar_side(SidebarSide::Right, cx)))),
            )
            .child(
                setting()
                    .child(line("Overlay sidebar", "Keep the page full width and lightly blur it behind the sidebar."))
                    .child(choice("appearance-overlay".into(), if self.sidebar.overlay { "● On" } else { "Off" }, self.sidebar.overlay)
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_sidebar_overlay(cx)))),
            )
            .when(self.sidebar.save_failed, |d| {
                d.child(div().text_xs().text_color(rgb(theme::WARN)).child("Could not save the sidebar setting."))
            })
            .child(
                setting()
                    .child(line("Width", "Drag the sidebar's edge, or step it here."))
                    .child(div().text_xs().text_color(rgb(theme::FG)).child(format!("{width:.0} px")))
                    .child(
                        choice("appearance-narrower".into(), "Narrower", false)
                            .on_click(cx.listener(move |this, _, _, cx| this.set_sidebar_width(this.sidebar.width - 40., cx))),
                    )
                    .child(
                        choice("appearance-wider".into(), "Wider", false)
                            .on_click(cx.listener(move |this, _, _, cx| this.set_sidebar_width(this.sidebar.width + 40., cx))),
                    )
                    .child(
                        choice("appearance-width-reset".into(), "Reset", (width - sidebar_width::DEFAULT).abs() < 0.5)
                            .on_click(cx.listener(move |this, _, _, cx| this.set_sidebar_width(sidebar_width::DEFAULT, cx))),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sub_tabs_round_trip_by_key() {
        for sub in SettingsSub::ALL {
            assert_eq!(SettingsSub::from_key(sub.key()), Some(sub));
        }
        assert_eq!(SettingsSub::from_key("nope"), None);
        assert_eq!(SettingsSub::default(), SettingsSub::Models);
    }

    #[test]
    fn finds_programs_on_the_path() {
        assert!(on_path("sh"));
        assert!(!on_path("no-such-program-unibrow"));
    }
}
