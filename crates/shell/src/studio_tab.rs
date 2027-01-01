//! Studio's saved recordings belong to the profile, across chats and restarts.
use super::*;
use std::path::{Path, PathBuf};

#[derive(Default)]
pub(super) struct Library {
    generation: u64,
    scroll: ScrollHandle,
    clips: Vec<Clip>,
    error: Option<String>,
    /// The recording opened out, when popped out. `None`: the newest.
    chosen: Option<PathBuf>,
    /// A picture from the recording it names, once there is one.
    frame: Option<(PathBuf, Option<Arc<gpui::Image>>)>,
}

impl Library {
    fn shown(&self) -> Option<&Clip> {
        self.clips.iter().find(|c| Some(&c.path) == self.chosen.as_ref()).or(self.clips.first())
    }
}

/// A picture from a recording. Kept in memory only: recordings can show
/// private pages, and a saved copy would outlive a deleted one.
fn frame(path: &Path) -> Option<Arc<gpui::Image>> {
    let out = garble::command("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(path)
        .args(["-vf", "thumbnail=20,scale=1280:-2", "-frames:v", "1", "-f", "image2pipe", "-c:v", "png", "-"])
        .stdin(std::process::Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success() && !o.stdout.is_empty())?;
    Some(Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Png, out.stdout)))
}

struct Clip {
    path: PathBuf,
    title: String,
    detail: String,
    modified: std::time::SystemTime,
}

fn list(dir: &Path) -> std::io::Result<Vec<Clip>> {
    let mut clips = Vec::new();
    for entry in std::fs::read_dir(dir)?.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("webm") || !entry.file_type().is_ok_and(|ty| ty.is_file()) {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        let Ok(modified) = meta.modified() else { continue };
        let date: chrono::DateTime<chrono::Local> = modified.into();
        let title = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let size = if meta.len() < 1_000_000 {
            format!("{} KB", meta.len().div_ceil(1000))
        } else {
            format!("{:.1} MB", meta.len() as f64 / 1_000_000.)
        };
        let detail = format!("{}  ·  {size}", date.format("%b %e, %Y  %H:%M"));
        clips.push(Clip {
            path,
            title,
            detail,
            modified,
        });
    }
    clips.sort_by_key(|c| std::cmp::Reverse(c.modified));
    Ok(clips)
}

impl Shell {
    pub(super) fn refresh_videos(&mut self, cx: &mut Context<Self>) {
        self.videos.generation += 1;
        let generation = self.videos.generation;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async { list(&rail_browser::workspace::Folder::Videos.dir()) })
                .await;
            let _ = this.update(cx, |s, cx| {
                if generation != s.videos.generation {
                    return;
                }
                match result {
                    Ok(clips) => {
                        s.videos.clips = clips;
                        s.videos.error = None;
                    }
                    Err(e) => s.videos.error = Some(format!("Could not list recordings: {e}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Gets a picture of the recording opened out, if it isn't there yet.
    pub(super) fn load_video_frame(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.videos.shown().map(|c| c.path.clone()) else { return };
        if self.videos.frame.as_ref().is_some_and(|(p, _)| *p == path) {
            return;
        }
        self.videos.frame = Some((path.clone(), None));
        cx.spawn(async move |this, cx| {
            let from = path.clone();
            let image = cx.background_executor().spawn(async move { frame(&from) }).await;
            let _ = this.update(cx, |s, cx| {
                if let Some((p, slot)) = &mut s.videos.frame && *p == path {
                    *slot = image;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The recording opened out, large.
    fn video_preview(&self, can_narrate: bool, cx: &mut Context<Self>) -> gpui::Div {
        let Some(clip) = self.videos.shown() else {
            return full_screen::panel()
                .h(px(260.))
                .justify_center()
                .items_center()
                .child(full_screen::note("Your recordings will appear here."));
        };
        let image = self.videos.frame.as_ref().filter(|(p, _)| *p == clip.path).and_then(|(_, i)| i.clone());
        let (play, play_image) = (clip.path.clone(), clip.path.clone());
        let file = clip.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        full_screen::panel()
            .gap_3()
            .child(
                div()
                    .id("studio-preview")
                    .debug_selector(|| "studio-preview".into())
                    .flex()
                    .justify_center()
                    .items_center()
                    .h(px((self.sidebar.span * 0.28).min(560.)))
                    .rounded_md()
                    .overflow_hidden()
                    .bg(rgb(theme::PANE))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.chat.browser.update(cx, |pane, cx| pane.play_video(&play_image, cx));
                    }))
                    .map(|d| match image {
                        Some(image) => d.child(gpui::img(image).size_full().object_fit(gpui::ObjectFit::Contain)),
                        None => d.child(div().text_size(px(40.)).text_color(rgb(theme::ACCENT)).child("▶")),
                    }),
            )
            .child(full_screen::title(clip.title.clone()))
            .child(full_screen::note(clip.detail.clone()))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(Self::small_button("studio-play".into(), "▶  Play in a new tab", true).on_click(cx.listener(
                        move |this, _, _, cx| this.chat.browser.update(cx, |pane, cx| pane.play_video(&play, cx)),
                    )))
                    .when(can_narrate, |d| {
                        d.child(Self::small_button("studio-narrate".into(), "Narrate", false).on_click(cx.listener(move |this, _, _, cx| {
                            this.voice.choose_recording(file.clone());
                            cx.notify();
                        })))
                    }),
            )
    }

    pub(super) fn render_studio(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let full = self.full_screen();
        let (recording, saving) = self.chat.browser.read(cx).studio_status();
        let active = recording.is_some();
        let taking = self.chat.browser.read(cx).taking_clip();
        let label = match recording {
            Some(seconds) if taking => format!("■   Cancel clip    {}:{:02}", seconds / 60, seconds % 60),
            Some(seconds) => format!("■   Stop and save    {}:{:02}", seconds / 60, seconds % 60),
            None if saving => "Saving video…".into(),
            None => "●   Record active tab".into(),
        };
        let action = div()
            .id("studio-record")
            .debug_selector(|| "studio-record".into())
            .flex()
            .justify_center()
            .rounded_md()
            .py_2()
            .text_sm()
            .bg(rgb(theme::RAISED))
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(rgb(if active { theme::ERROR } else if saving { theme::MUTED } else { theme::FG }))
            .child(label)
            .when(!saving, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(rgb(theme::HOVER)))
                    .on_click(cx.listener(|this, _, _, cx| this.chat.browser.update(cx, |pane, cx| pane.toggle_studio(cx))))
            });
        let mut clips = div().flex().flex_col().gap_2();
        if let Some(error) = &self.videos.error {
            clips = clips.child(div().text_color(rgb(theme::ERROR)).child(error.clone()));
        } else if self.videos.clips.is_empty() {
            clips = clips.child(
                div()
                    .rounded_md()
                    .bg(rgb(theme::RAISED))
                    .p_3()
                    .text_color(rgb(theme::MUTED))
                    .child("Your recordings will appear here. Select a video to play it in a new tab."),
            );
        }
        for (i, clip) in self.videos.clips.iter().enumerate() {
            let path = clip.path.clone();
            let file = path.file_name().unwrap().to_string_lossy().into_owned();
            let chosen = full && self.videos.shown().is_some_and(|c| c.path == path);
            clips = clips.child(
                div()
                    .id(("studio-video", i))
                    .debug_selector(move || format!("studio-video-{i}"))
                    .flex()
                    .items_center()
                    .gap_3()
                    .p_2()
                    .rounded_md()
                    .bg(rgb(if full && !chosen { theme::BG } else { theme::RAISED }))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(theme::HOVER)))
                    .child(
                        div()
                            .flex_none()
                            .rounded_md()
                            .bg(rgb(theme::JOINED))
                            .text_color(rgb(theme::ACCENT))
                            .px_3()
                            .py_2()
                            .child("▶"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .child(div().child(theme::one_line(clip.title.clone())))
                            .child(div().text_color(rgb(theme::MUTED)).child(clip.detail.clone())),
                    )
                    .when(!full && !active && !saving && !self.voice.busy, |row| row.child(
                        div().id(("narrate", i)).debug_selector(move || format!("narrate-{i}"))
                            .flex_none().cursor_pointer().px_2().py_1().rounded_md()
                            .text_color(rgb(theme::FG)).hover(|s|s.bg(rgb(theme::HOVER))).child("Narrate")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.voice.choose_recording(file.clone());
                                this.videos.scroll.set_offset(Default::default());
                                cx.notify();
                            }))
                    ))
                    .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                        if full && event.click_count() < 2 {
                            this.videos.chosen = Some(path.clone());
                            cx.notify();
                        } else {
                            this.chat.browser.update(cx, |pane, cx| pane.play_video(&path, cx));
                        }
                    })),
            );
        }
        let controls = div()
            .flex()
            .flex_col()
            .gap_3()
                    .child(div().text_lg().child("Unibrow Studio"))
                    .child(
                        div()
                            .p_3()
                            .rounded_lg()
                            .bg(rgb(theme::BG))
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .justify_between()
                                    .child(if taking { "YouTube clip" } else if active { "Recording" } else { "Tab recording" })
                                    .child(div().text_color(rgb(theme::MUTED)).child(if taking { "WebM  ·  Silent  ·  20 s max" } else { "WebM  ·  Silent  ·  5 min max" })),
                            )
                            .child(action)
                            .child(
                                div().text_color(rgb(theme::MUTED)).child(
                                    if taking {
                                        "Keep the player visible. Switching tabs or cancelling discards this take."
                                    } else {
                                        "Records visible page content, including private text. Switching tabs or leaving this site stops recording."
                                    },
                                ),
                            ),
                    )
                    .when(!active && !saving, |d| {
                        d.child(
                            div()
                                .id("studio-ask")
                                .debug_selector(|| "studio-ask".into())
                                .cursor_pointer()
                                .text_color(rgb(theme::MUTED))
                                .hover(|s| s.text_color(rgb(theme::FG)).underline())
                                .child("Ask the agent for a walkthrough  →")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    if this.input.read(cx).text().is_empty() {
                                        let prompt = if this.voice.selected.is_some() {
                                            "Record a Studio walkthrough, then use studio_narrate with my selected Garble voice to explain how to "
                                        } else {
                                            "Record a Studio walkthrough on this page showing how to "
                                        };
                                        this.use_example(prompt, window, cx);
                                    } else {
                                        this.show_tab(SidebarTab::Chat, window, cx);
                                    }
                                })),
                        )
                    })
                    .when(!active && !saving, |d| d.child(
                        theme::action("studio-report", true)
                            .debug_selector(|| "studio-report".into())
                            .p_3()
                            .child("Make a YouTube report  →")
                            .on_click(cx.listener(|this, _, window, cx| {
                                if this.input.read(cx).text().is_empty() {
                                    let voice = if this.voice.selected.is_some() {
                                        " Then narrate the report with my selected Garble voice."
                                    } else { "" };
                                    this.use_example(&format!(
                                        "Make a Studio video report. Review the YouTube sources, capture approved excerpts with studio_clip, then use studio_report to trim, order and caption them. Cite each source and timestamp.{voice} Topic or links: "
                                    ), window, cx);
                                } else {
                                    this.show_tab(SidebarTab::Chat, window, cx);
                                }
                            })),
                    ))
                    .when(!active && !saving, |d| d.child(self.voice_panel(cx)));
        let heading = div()
                            .flex()
                            .justify_between()
                            .items_center()
                            .pt_2()
                            .child(div().text_sm().child("Recordings"))
                            .child(
                                div()
                                    .id("studio-refresh")
                                    .cursor_pointer()
                                    .text_color(rgb(theme::MUTED))
                                    .hover(|s| s.text_color(rgb(theme::FG)))
                                    .child("Refresh")
                                    .on_click(cx.listener(|this, _, _, cx| this.refresh_videos(cx))),
                            );
        if full {
            let list = div()
                .id("studio-recordings")
                .flex()
                .flex_col()
                .flex_1()
                .min_h(px(0.))
                .overflow_y_scroll()
                .gap_3()
                .p_4()
                .text_xs()
                .text_color(rgb(theme::FG))
                .child(self.video_preview(!active && !saving && !self.voice.busy, cx))
                .child(heading.flex_none())
                .child(clips.flex_none());
            return full_screen::panes("studio", "controls", list, controls.text_xs().text_color(rgb(theme::FG))).into_any_element();
        }
        div()
            .id("studio-body")
            .track_scroll(&self.videos.scroll)
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .p_3()
            .text_xs()
            .text_color(rgb(theme::FG))
            .child(controls.child(heading).child(clips))
            .into_any_element()
    }
}

#[test]
fn library_skips_partial_files_directories_and_links() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    std::fs::write(dir.join("walkthrough.webm"), b"demo").unwrap();
    std::fs::write(dir.join(".studio-progress"), b"partial").unwrap();
    std::fs::create_dir(dir.join("directory.webm")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(dir.join("walkthrough.webm"), dir.join("linked.webm")).unwrap();
    let clips = list(dir).unwrap();
    assert_eq!(clips.len(), 1);
    assert_eq!(clips[0].title, "walkthrough");
    assert!(clips[0].detail.ends_with("1 KB"));
}
