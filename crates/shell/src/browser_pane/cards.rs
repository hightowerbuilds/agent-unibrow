//! Cards and bars shown over the page: an emailed code, a permission
//! request, a page dialog, a sign-in prompt and the crashed-page notice.

use super::*;

impl BrowserPane {
    /// Puts the code into the page's code field (the user's click).
    pub(super) fn fill_code(&mut self, cx: &mut Context<Self>) {
        let (Some(shown), Some(view)) = (self.code_card.as_ref(), self.view()) else { return };
        let code = serde_json::to_string(&shown.card.code).unwrap_or_default();
        let (tx, rx) = futures::channel::oneshot::channel();
        view.cdp(
            "Runtime.evaluate",
            serde_json::json!({"expression": format!("({FILL_CODE_JS})({code})"), "returnByValue": true}),
            tx,
        );
        cx.spawn(async move |this, cx| {
            let how = rx.await.ok().and_then(|r| r.ok()).and_then(|v| v["result"]["value"].as_str().map(str::to_string));
            let _ = this.update(cx, |pane, cx| {
                if let Some(shown) = pane.code_card.as_mut() {
                    shown.status = Some(match how.as_deref() {
                        Some("none") | None => "No code field found on this page. Use Copy and paste it in.".into(),
                        _ => "Filled in. Check it, submit the form, then press Done.".into(),
                    });
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The code from the user's email, big enough to read, with Copy and
    /// Fill. Only the user sees it; the agent is told it was shown.
    pub(super) fn code_card_view(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let shown = self.code_card.as_ref()?;
        let sender = shown.card.from.split('<').next().unwrap_or("").trim().trim_matches('"').to_string();
        let sender = if sender.is_empty() { shown.card.from.clone() } else { sender };
        let mins = (chrono::Utc::now().timestamp() - shown.card.received).max(0) / 60;
        let age = match mins {
            0 => "just now".to_string(),
            1 => "1 minute ago".to_string(),
            n => format!("{n} minutes ago"),
        };
        // "482913" reads as "482 913".
        let code = &shown.card.code;
        let spaced = if code.len() == 6 { format!("{} {}", &code[..3], &code[3..]) } else { code.clone() };
        let button = |id: &'static str, label: &'static str, primary: bool| {
            div()
                .id(id)
                .px_3()
                .py_1()
                .rounded_md()
                .text_sm()
                .cursor_pointer()
                .border_1()
                .border_color(rgb(if primary { theme::ACCENT } else { theme::RULE }))
                .bg(rgb(if primary { theme::ACCENT } else { theme::PANE }))
                .text_color(rgb(if primary { theme::BG } else { theme::FG }))
                .hover(|s| s.opacity(0.85))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(label)
        };
        let copy_code = code.clone();
        Some(
            div()
                .absolute()
                .top(px(8.))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .p_3()
                        .rounded_md()
                        .bg(rgb(theme::PANE))
                        .border_1()
                        .border_color(rgb(theme::ACCENT))
                        .shadow_lg()
                        .child(div().text_xs().text_color(rgb(theme::MUTED)).child(format!("Code from {sender} · {age}")))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_3()
                                .child(div().text_2xl().font_family("monospace").text_color(rgb(theme::FG)).child(spaced))
                                .child(button("code-copy", "Copy", false).on_click(cx.listener(move |this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(copy_code.clone()));
                                    if let Some(s) = this.code_card.as_mut() {
                                        s.status = Some("Copied. Paste it into the code field.".into());
                                    }
                                    cx.notify();
                                })))
                                .child(button("code-fill", "Fill the code field", true).on_click(cx.listener(|this, _, _, cx| this.fill_code(cx))))
                                .child(
                                    self.icons.button("code-dismiss", "Hide code", cx)
                                        .px_1()
                                        .text_color(rgb(theme::MUTED))
                                        .cursor_pointer()
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.code_card = None;
                                            cx.notify();
                                        }))
                                        .child("×"),
                                ),
                        )
                        .children(shown.status.clone().map(|t| div().text_xs().text_color(rgb(theme::ACCENT)).child(t))),
                ),
        )
    }

    /// A site asks for the camera, microphone, location or notifications
    /// (4.2). Only these buttons answer it; the agent has no way to.
    pub(super) fn permission_card(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let p = self.chrome.permission.clone()?;
        let what = rail_browser::permissions::describe(&p.kinds);
        let button = |id: &'static str, label: &'static str, primary: bool| {
            div()
                .id(id)
                .px_3()
                .py_1()
                .rounded_md()
                .text_sm()
                .cursor_pointer()
                .border_1()
                .border_color(rgb(if primary { theme::ACCENT } else { theme::RULE }))
                .bg(rgb(if primary { theme::ACCENT } else { theme::PANE }))
                .text_color(rgb(if primary { theme::BG } else { theme::FG }))
                .hover(|s| s.opacity(0.85))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(label)
        };
        let answer = |allow: bool| {
            cx.listener(move |this: &mut Self, _, _, cx| {
                if let Some(v) = this.view() {
                    v.answer_permission(allow, true);
                    cx.emit(BrowsingChanged);
                }
                cx.notify();
            })
        };
        Some(
            div().absolute().top(px(64.)).left_0().right_0().flex().justify_center().child(
                div()
                    .w(px(420.))
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_4()
                    .rounded_md()
                    .bg(rgb(theme::PANE))
                    .border_1()
                    .border_color(rgb(theme::WARN))
                    .shadow_lg()
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(theme::WARN))
                            .child(format!("Permission request · {} profile", crate::profile_label())),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(theme::FG))
                            .child(SharedString::from(format!("{} wants to use your {what}.", p.origin))),
                    )
                    .child(div().text_xs().text_color(rgb(theme::MUTED)).child(
                        "Reset this choice in Settings › Preferences. \
                         Agents can't answer this for you.",
                    ))
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_2()
                            .child(button("permission-deny", "Deny", false).on_click(answer(false)))
                            .child(button("permission-allow", "Allow", true).on_click(answer(true))),
                    ),
            ),
        )
    }

    /// The page's JavaScript dialog, shown to the user as a card.
    pub(super) fn dialog_card(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let d = self.chrome.dialog.clone()?;
        let title = match d.kind.as_str() {
            "confirm" => "The page asks you to confirm",
            "prompt" => "The page asks for input",
            "beforeunload" => "Leave this page?",
            _ => "The page says",
        };
        let has_cancel = d.kind != "alert";
        let default_text = d.default_text.clone();
        let button = |id: &'static str, label: &'static str, primary: bool| {
            div()
                .id(id)
                .px_3()
                .py_1()
                .rounded_md()
                .text_sm()
                .cursor_pointer()
                .border_1()
                .border_color(rgb(if primary { theme::ACCENT } else { theme::RULE }))
                .bg(rgb(if primary { theme::ACCENT } else { theme::PANE }))
                .text_color(rgb(if primary { theme::BG } else { theme::FG }))
                .hover(|s| s.opacity(0.85))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(label)
        };
        Some(
            div()
                .absolute()
                .top(px(64.))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    div()
                        .w(px(420.))
                        .flex()
                        .flex_col()
                        .gap_3()
                        .p_4()
                        .rounded_md()
                        .bg(rgb(theme::PANE))
                        .border_1()
                        .border_color(rgb(theme::WARN))
                        .shadow_lg()
                        .child(div().text_xs().text_color(rgb(theme::WARN)).child(title))
                        .child(div().text_sm().text_color(rgb(theme::FG)).child(SharedString::from(d.message.clone())))
                        .when(d.kind == "prompt" && !d.default_text.is_empty(), |c| {
                            c.child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(theme::MUTED))
                                    .child(SharedString::from(format!("OK sends: “{}”", d.default_text))),
                            )
                        })
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap_2()
                                .when(has_cancel, |r| {
                                    r.child(button("dialog-cancel", "Cancel", false).on_click(cx.listener(
                                        |this, _, _, cx| {
                                            if let Some(v) = this.view() {
                                                v.answer_dialog(false, None);
                                            }
                                            cx.notify();
                                        },
                                    )))
                                })
                                .child(button("dialog-ok", "OK", true).on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(v) = this.view() {
                                        v.answer_dialog(true, Some(&default_text));
                                    }
                                    cx.notify();
                                }))),
                        ),
                ),
        )
    }

    /// Shows the sign-in bar while the active tab's site waits for one.
    pub(super) fn sync_auth_prompt(&mut self, cx: &mut Context<Self>) {
        for t in &self.tabs {
            t.view.finish_auth();
        }
        let Some(tab) = self.tabs.get(self.active) else { return };
        let (tab_id, request) = (tab.id, tab.chrome.auth.clone());
        let current = self.auth.as_ref().map(|a| (a.tab_id, a.request.clone()));
        match request {
            None if self.auth.is_some() => {
                self.auth = None;
                cx.notify();
            }
            Some(req) if current != Some((tab_id, req.clone())) => {
                let user = cx.new(|cx| TextInput::new("Username", cx));
                let pass = cx.new(|cx| {
                    let mut t = TextInput::new("Password", cx);
                    t.set_masked(true, cx);
                    t
                });
                let subs = vec![
                    cx.subscribe(&user, |this: &mut Self, _, _: &Submit, cx| this.answer_auth(true, cx)),
                    cx.subscribe(&pass, |this: &mut Self, _, _: &Submit, cx| this.answer_auth(true, cx)),
                ];
                self.auth = Some(AuthPrompt { tab_id, request: req, user: user.clone(), pass: pass.clone(), _subscriptions: subs });
                // Test hook: sign in as `user:password` without the UI.
                if let Some((u, p)) = crate::test_hooks::var("UNIBROW_TEST_AUTH").as_deref().and_then(|v| v.split_once(':')) {
                    user.update(cx, |t, cx| t.set_text(u, cx));
                    pass.update(cx, |t, cx| t.set_text(p, cx));
                    self.answer_auth(true, cx);
                }
                cx.notify();
            }
            _ => {}
        }
    }

    pub(super) fn answer_auth(&mut self, sign_in: bool, cx: &mut Context<Self>) {
        let Some(prompt) = self.auth.take() else { return };
        if let Some(t) = self.tabs.iter().find(|t| t.id == prompt.tab_id) {
            if sign_in {
                let user = prompt.user.read(cx).text().to_string();
                let pass = prompt.pass.read(cx).text().to_string();
                t.view.answer_auth(Some((&user, &pass)));
            } else {
                t.view.answer_auth(None);
            }
        }
        cx.notify();
    }

    /// "example.com asks you to sign in", with username and password
    /// fields. Outside the page area, so typing here never reaches the page.
    pub(super) fn auth_bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let prompt = self.auth.as_ref()?;
        if self.tabs.get(self.active).map(|t| t.id) != Some(prompt.tab_id) {
            return None;
        }
        let r = &prompt.request;
        let who = if r.is_proxy { format!("The proxy {}", r.site()) } else { r.site() };
        let mut label = format!("{who} asks you to sign in");
        if !r.realm.is_empty() {
            label.push_str(&format!(" (“{}”)", r.realm));
        }
        if !r.is_proxy && self.chrome.url.starts_with("http://") {
            label.push_str(" · not a secure connection");
        }
        let button = |id: &'static str, text: &'static str, primary: bool| {
            div()
                .id(id)
                .px_3()
                .py(px(2.))
                .rounded_md()
                .text_xs()
                .border_1()
                .border_color(rgb(if primary { theme::ACCENT } else { theme::RULE }))
                .bg(rgb(if primary { theme::ACCENT } else { theme::PANE }))
                .text_color(rgb(if primary { theme::BG } else { theme::FG }))
                .cursor_pointer()
                .hover(|s| s.opacity(0.85))
                .child(text)
        };
        Some(
            div()
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py_1()
                .bg(rgb(theme::RAISED))
                .border_b_1()
                .border_color(rgb(theme::WARN))
                .child(div().text_xs().text_color(rgb(theme::WARN)).child(SharedString::from(label)))
                .child(div().w(px(180.)).child(prompt.user.clone()))
                .child(div().w(px(180.)).child(prompt.pass.clone()))
                .child(button("auth-cancel", "Cancel", false).on_click(cx.listener(|this, _, _, cx| this.answer_auth(false, cx))))
                .child(button("auth-sign-in", "Sign in", true).on_click(cx.listener(|this, _, _, cx| this.answer_auth(true, cx)))),
        )
    }

    /// "This page crashed" (or isn't responding) over the page area.
    pub(super) fn crash_overlay(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let crashed = self.chrome.crashed.clone();
        if crashed.is_none() && !self.chrome.unresponsive {
            return None;
        }
        let (title, detail) = match &crashed {
            Some(why) => ("This page crashed".to_string(), format!("Chromium's page process stopped: {why}.")),
            None => ("This page isn't responding".to_string(), "A script on the page may be stuck.".to_string()),
        };
        let button = |id: &'static str, text: &'static str, primary: bool| {
            div()
                .id(id)
                .px_3()
                .py_1()
                .rounded_md()
                .text_sm()
                .border_1()
                .border_color(rgb(if primary { theme::ACCENT } else { theme::RULE }))
                .bg(rgb(if primary { theme::ACCENT } else { theme::PANE }))
                .text_color(rgb(if primary { theme::BG } else { theme::FG }))
                .cursor_pointer()
                .hover(|s| s.opacity(0.85))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(text)
        };
        let actions = match crashed {
            Some(_) => div().flex().gap_2().child(button("crash-reload", "Reload", true).on_click(cx.listener(
                |this, _, _, cx| {
                    if let Some(v) = this.view() {
                        v.reload();
                    }
                    cx.notify();
                },
            ))),
            None => div()
                .flex()
                .gap_2()
                .child(button("hung-wait", "Wait", false).on_click(cx.listener(|this, _, _, cx| {
                    if let Some(v) = this.view() {
                        v.wait_unresponsive();
                    }
                    cx.notify();
                })))
                .child(button("hung-stop", "Stop page", true).on_click(cx.listener(|this, _, _, cx| {
                    if let Some(v) = this.view() {
                        v.stop_unresponsive();
                    }
                    cx.notify();
                }))),
        };
        Some(
            div()
                .id("crash-overlay")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .bg(rgb(theme::BG))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                .child(div().text_xl().text_color(rgb(theme::FG)).child(SharedString::from(title)))
                .child(div().text_sm().text_color(rgb(theme::MUTED)).child(SharedString::from(detail)))
                .child(div().text_xs().text_color(rgb(theme::MUTED)).child(SharedString::from(self.chrome.url.clone())))
                .child(actions),
        )
    }
}
