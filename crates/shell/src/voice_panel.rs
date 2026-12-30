//! Garble controls for the Studio sidebar.
use super::*;
use std::path::PathBuf;

pub(super) struct VoicePanel {
    name: Entity<TextInput>,
    style: Entity<TextInput>,
    script: Entity<TextInput>,
    pub selected: Option<String>,
    names: Vec<String>,
    designing: bool,
    recording: Option<String>,
    pub(super) busy: bool,
    status: String,
    _subs: Vec<Subscription>,
}

impl VoicePanel {
    pub(super) fn choose_recording(&mut self, file: String) {
        self.recording = Some(file);
        self.designing = self.selected.is_none();
        self.status.clear();
    }

    pub fn new(cx: &mut Context<Shell>) -> Self {
        let name = cx.new(|cx| TextInput::new("Voice name", cx));
        let style = cx.new(|cx| {
            let mut input = TextInput::new("Warm, unhurried storyteller", cx);
            input.set_wrap(true, cx);
            input
        });
        let script = cx.new(|cx| {
            let mut input = TextInput::new("Spoken narration (up to 1,600 characters)…", cx);
            input.set_wrap(true, cx);
            input
        });
        // The shared chat field clears on Enter. Keep these drafts until the user renders them.
        let subs = [&name, &style, &script].map(|input| {
            cx.subscribe(input, |_: &mut Shell, input, event: &Submit, cx| {
                input.update(cx, |i, cx| i.set_text(&event.0, cx));
            })
        });
        let selected = garble::selected();
        Self {
            name,
            style,
            script,
            designing: selected.is_none(),
            selected,
            names: garble::list(),
            recording: None,
            busy: false,
            status: String::new(),
            _subs: subs.into(),
        }
    }
}

enum Job {
    Design(String, String),
    Narrate(String, String, String),
}

impl Job {
    fn run(&self) -> Result<PathBuf, String> {
        match self {
            Self::Design(name, style) => garble::create(name, style),
            Self::Narrate(clip, name, script) => garble::narrate(clip, name, script),
        }
    }
}

impl Shell {
    fn render_voice_job(&mut self, job: Job, cx: &mut Context<Self>) {
        if self.voice.busy {
            return;
        }
        self.voice.busy = true;
        self.voice.status = match job {
            Job::Design(..) => "Creating your voice locally…",
            Job::Narrate(..) => "Rendering narration locally…",
        }
        .into();
        let browser = self.chat.browser.clone();
        let design = matches!(job, Job::Design(..));
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { job.run() }).await;
            let _ = this.update(cx, |shell, cx| {
                shell.voice.busy = false;
                match result {
                    Err(e) => shell.voice.status = e,
                    Ok(path) => {
                        if design {
                            shell.voice.names = garble::list();
                            shell.voice.selected = garble::selected();
                            shell.voice.designing = false;
                            shell.voice.status = "Voice saved. Play the sample again with Preview.".into();
                            shell.voice.name.update(cx, |i, cx| i.set_text("", cx));
                            shell.voice.style.update(cx, |i, cx| i.set_text("", cx));
                        } else {
                            shell.voice.recording = None;
                            shell.voice.script.update(cx, |i, cx| i.set_text("", cx));
                            shell.voice.status = "Narrated copy saved in Recordings.".into();
                            shell.refresh_videos(cx);
                        }
                        if shell.chat.browser == browser {
                            browser.update(cx, |b, cx| b.play_video(&path, cx));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn voice_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let v = &self.voice;
        let busy = v.busy;
        let button = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .debug_selector(|| id.to_string())
                .flex_none()
                .px_2()
                .py_1()
                .rounded_md()
                .text_color(rgb(theme::ACCENT))
                .cursor_pointer()
                .hover(|d| d.bg(rgb(theme::JOINED)))
                .child(label)
        };
        let primary = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .debug_selector(|| id.to_string())
                .rounded_md()
                .py_2()
                .flex()
                .justify_center()
                .bg(rgb(theme::ACCENT))
                .text_color(rgb(theme::BG))
                .cursor_pointer()
                .hover(|d| d.opacity(0.9))
                .child(label)
        };
        let mut panel = div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded_lg()
            .border_1()
            .border_color(rgb(theme::RULE))
            .bg(theme::panel())
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_sm().child("Garble voices"))
                    .when(!busy, |d| {
                        d.child(
                            button("garble-new", if v.designing { "Cancel" } else { "+ New voice" }).on_click(cx.listener(
                                |s, _, _, cx| {
                                    s.voice.designing = !s.voice.designing;
                                    s.voice.status.clear();
                                    cx.notify()
                                },
                            )),
                        )
                    }),
            );
        if !v.status.is_empty() {
            panel = panel.child(
                div()
                    .text_color(rgb(if busy { theme::ACCENT } else { theme::FG }))
                    .child(v.status.clone()),
            );
        }
        if busy {
            return panel;
        }
        if v.designing {
            return panel
                .child(v.name.clone())
                .child(v.style.clone())
                .child(
                    div()
                        .text_color(rgb(theme::MUTED))
                        .child("Describe the tone, pace and accent. Garble generates a local sample."),
                )
                .child(
                    primary("garble-create", "Create and preview").on_click(cx.listener(|s, _, _, cx| {
                        let name = s.voice.name.read(cx).text().trim().to_owned();
                        let style = s.voice.style.read(cx).text().trim().to_owned();
                        s.render_voice_job(Job::Design(name, style), cx);
                    })),
                );
        }
        if v.names.is_empty() {
            panel = panel.child("Create a voice for Studio narration.");
        }
        for (n, name) in v.names.iter().enumerate() {
            let selected = v.selected.as_ref() == Some(name);
            let pick = name.clone();
            let play = name.clone();
            panel = panel.child(
                div()
                    .flex()
                    .gap_1()
                    .items_center()
                    .child(
                        div()
                            .id(("garble-select", n))
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .cursor_pointer()
                            .hover(|d| d.bg(rgb(theme::RULE)))
                            .when(selected, |d| d.bg(rgb(theme::JOINED)).text_color(rgb(theme::ACCENT)))
                            .child(format!("{}  {name}", if selected { "✓" } else { "○" }))
                            .on_click(cx.listener(move |s, _, _, cx| {
                                match garble::select(&pick) {
                                    Ok(()) => {
                                        s.voice.selected = Some(pick.clone());
                                        s.voice.status.clear();
                                    }
                                    Err(e) => s.voice.status = e,
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .id(("garble-preview", n))
                            .cursor_pointer()
                            .text_color(rgb(theme::ACCENT))
                            .px_2()
                            .py_1()
                            .child("▶  Preview")
                            .on_click(cx.listener(move |s, _, _, cx| {
                                match garble::sample(&play) {
                                    Ok(path) => s.chat.browser.update(cx, |b, cx| b.play_video(&path, cx)),
                                    Err(e) => s.voice.status = e,
                                }
                                cx.notify()
                            })),
                    ),
            );
        }
        if let Some(name) = &v.selected {
            panel = panel.child(
                div()
                    .text_color(rgb(theme::MUTED))
                    .child("The agent uses the selected voice after you approve its script."),
            );
            if let Some(file) = &v.recording {
                let clip = file.clone();
                let voice = name.clone();
                let prompt = format!(
                    "Narrate the Studio recording {file} with my selected Garble voice. Use studio_narrate. The script should explain "
                );
                panel = panel
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .child(div().flex_1().min_w(px(0.)).truncate().child(file.clone()))
                            .child(button("garble-close", "Cancel").on_click(cx.listener(|s, _, _, cx| {
                                s.voice.recording = None;
                                s.voice.status.clear();
                                s.voice.script.update(cx, |i, cx| i.set_text("", cx));
                                cx.notify()
                            }))),
                    )
                    .child(v.script.clone())
                    .child(
                        primary("garble-render", "Save narrated copy").on_click(cx.listener(move |s, _, _, cx| {
                            let script = s.voice.script.read(cx).text().to_owned();
                            s.render_voice_job(Job::Narrate(clip.clone(), voice.clone(), script), cx);
                        })),
                    )
                    .child(
                        button("garble-ask", "Ask the agent to write the script  →").on_click(cx.listener(
                            move |s, _, window, cx| {
                                if s.input.read(cx).text().is_empty() {
                                    s.use_example(&prompt, window, cx);
                                } else {
                                    s.show_tab(SidebarTab::Chat, window, cx);
                                }
                            },
                        )),
                    );
            }
        }
        panel
    }
}
