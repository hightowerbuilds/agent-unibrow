//! The front request in the active chat owns the drawer, keyboard review and image viewer.
use super::*;
use gpui::{Animation, AnimationExt};

impl PendingApproval {
    pub(crate) fn persistent_label(&self) -> Option<&'static str> {
        if router::shares_history(&self.name)
            || self.reason.starts_with("Purchase:")
            || self.reason.contains("unresolved")
            || self.reason.starts_with("Beyond the reviewed")
            || self.name == "reorder_proposal"
            || router::kind::always_asks(self.kind)
            || self.name.starts_with("file_")
        {
            return None;
        }
        Some(if self.kind == router::kind::SEND {
            "Always allow sending on this site"
        } else if self.kind == router::kind::CHANGE {
            "Always allow changes on this site"
        } else if self.name.starts_with("browser_") {
            "Always allow on this site"
        } else if self.name.starts_with(rail_mcp::PREFIX) {
            "Always allow this tool"
        } else {
            "Always allow these recipients"
        })
    }
}

impl Shell {
    pub(crate) fn approval_drawer(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let a = self.chat.approvals.first()?;
        let reviewing = self.access.previous.is_some();
        let n = self.chat.approvals.len();
        let label = if n > 1 {
            format!("Permission needed · 1 of {n}")
        } else {
            "Permission needed".into()
        };
        // Put the requested action ahead of the profile metadata added in turns.rs.
        let (profile, action) = a.description.split_once('\n').unwrap_or(("", &a.description));
        let button = |allow: bool| {
            let selected = if reviewing { self.access.approve == allow } else { allow };
            let accent = if reviewing { 0xffffff } else { theme::ACCENT };
            let id = a.id.clone();
            let key = if allow { "approve" } else { "deny" };
            div()
                .id(SharedString::from(format!("{key}-{id}")))
                .debug_selector(move || format!("permission-{key}"))
                .flex_1()
                .flex()
                .justify_center()
                .items_center()
                .py_1()
                .border_1()
                .rounded_md()
                .cursor_pointer()
                .border_color(rgb(if selected || reviewing { accent } else { theme::RULE }))
                .bg(rgb(if selected {
                    accent
                } else if reviewing {
                    0
                } else {
                    theme::PANE
                }))
                .text_color(rgb(if selected { theme::BG } else { theme::FG }))
                .hover(|d| d.opacity(0.8))
                .child(if allow { "Allow once" } else { "Deny" })
                .on_click(
                    cx.listener(move |s, _, _, cx| s.resolve(&id, if allow { Approval::Approve } else { Approval::Deny }, cx)),
                )
        };
        let drawer = div()
            .id(SharedString::from(format!("permission-{}", a.id)))
            .debug_selector(|| "permission-drawer".into())
            .relative()
            .flex()
            .flex_col()
            .gap_1()
            .px_3()
            .py_2()
            .border_t_1()
            .border_color(rgb(theme::WARN))
            .bg(rgb(if reviewing { 0 } else { theme::RAISED }))
            .text_color(rgb(theme::FG))
            .text_size(px(if self.access.large {
                32.
            } else if reviewing {
                16.
            } else {
                13.
            }))
            .when(reviewing, |d| {
                d.track_focus(&self.access.handle)
                    .key_context("ApprovalReview")
                    .on_action(cx.listener(|s, _: &ReviewNext, _, cx| {
                        s.access.approve = !s.access.approve;
                        cx.notify();
                    }))
                    .on_action(cx.listener(|s, _: &ReviewChoose, w, cx| s.review_choose(w, cx)))
                    .on_key_down(cx.listener(|s, ev: &gpui::KeyDownEvent, w, cx| {
                        match ev.keystroke.key.as_str() {
                            "i" => s.open_evidence(w, cx),
                            "up" | "down" => {
                                let scroll = &s.access.details;
                                let step = if ev.keystroke.key == "up" { 48. } else { -48. };
                                let y = (scroll.offset().y + px(step)).clamp(-scroll.max_offset().height, px(0.));
                                scroll.set_offset(gpui::point(px(0.), y));
                                cx.notify();
                            }
                            _ => return,
                        }
                        cx.stop_propagation();
                    }))
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_xs()
                    .child(div().text_color(rgb(theme::WARN)).child(label))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_color(rgb(theme::MUTED))
                            .child(a.name.clone()),
                    )
                    .child(
                        div()
                            .id("review-toggle")
                            .flex_none()
                            .cursor_pointer()
                            .hover(|d| d.underline())
                            .on_click(cx.listener(|s, _, w, cx| s.review_focus(w, cx)))
                            .text_color(rgb(theme::ACCENT))
                            .child(if reviewing { "F6 return" } else { "F6 review" }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        div()
                            .id("permission-details")
                            .flex_1()
                            .min_w(px(0.))
                            .when(!reviewing && !self.access.large, |d| d.line_height(px(18.)))
                            .max_h(px(if self.access.large || reviewing { 208. } else { 90. }))
                            .track_scroll(&self.access.details)
                            .overflow_y_scroll()
                            .child(div().child(action.to_owned()))
                            .child(
                                div()
                                    .text_color(rgb(if reviewing { 0xffffff } else { 0xc2cdd5 }))
                                    .child(a.reason.clone()),
                            )
                            .child(div().text_color(rgb(theme::MUTED)).child(profile.to_owned())),
                    )
                    .child(detail_indicator(self.access.details.clone()))
                    .when_some(a.image.clone(), |row, path| {
                        let id = a.id.clone();
                        row.child(
                            div()
                                .id("permission-thumbnail")
                                .debug_selector(|| "permission-thumbnail".into())
                                .flex_none()
                                .flex()
                                .flex_col()
                                .items_center()
                                .cursor_pointer()
                                .text_color(rgb(theme::ACCENT))
                                .text_xs()
                                .hover(|s| s.underline())
                                .child(gpui::img(path).w(px(78.)).h(px(48.)).bg(rgb(theme::BG)).rounded_md())
                                .child(if reviewing { "I · Enlarge" } else { "Enlarge" })
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    if s.access.current.as_ref() == Some(&id) {
                                        s.open_evidence(w, cx);
                                    }
                                })),
                        )
                    }),
            )
            .when(reviewing, |d| {
                d.child(div().text_xs().child("↑↓ scroll · Tab switch · Enter choose · F8 zoom"))
            })
            .child(div().flex().gap_2().mt_1().child(button(false)).child(button(true)))
            .when_some(a.persistent_label(), |d, label| {
                let id = a.id.clone();
                d.child(
                    div().flex().justify_center().child(
                        div()
                            .id(SharedString::from(format!("always-{id}")))
                            .debug_selector(|| "permission-always".into())
                            .text_xs()
                            .text_color(rgb(theme::MUTED))
                            .cursor_pointer()
                            .hover(|d| d.underline().text_color(rgb(theme::FG)))
                            .child(label)
                            .on_click(cx.listener(move |s, _, _, cx| s.resolve(&id, Approval::AlwaysAllow, cx))),
                    ),
                )
            });
        // Clip the entrance above the composer. A fresh request gets a fresh
        // animation and scroll position, even when the queue never empties.
        Some(
            div().flex_none().overflow_hidden().child(
                drawer.with_animation(
                    SharedString::from(format!("approval-slide-{}", a.id)),
                    Animation::new(if cfg!(test) {
                        Duration::from_nanos(1)
                    } else {
                        Duration::from_millis(190)
                    })
                    .with_easing(|t| 1. - (1. - t).powi(3)),
                    |d, t| d.top(px((1. - t) * 180.)).opacity(t),
                ),
            ),
        )
    }

    fn open_evidence(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.access.image_prior.is_some() || self.chat.approvals.first().and_then(|a| a.image.as_ref()).is_none() {
            return;
        }
        self.access.image_prior = Some(window.focused(cx).unwrap_or_else(|| self.focus_handle.clone()));
        window.focus(&self.access.image_handle);
        cx.notify();
    }

    pub(super) fn close_evidence(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(prior) = self.access.image_prior.take() {
            window.focus(&prior);
            cx.notify();
        }
    }

    pub(crate) fn evidence_modal(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        self.access.image_prior.as_ref()?;
        let a = self.chat.approvals.first()?;
        let path = a.image.clone()?;
        // Paint into the available space below the header. An img element can grow
        // the layout to its natural aspect height and cut off the bottom of the page.
        let preview = match window.use_asset::<gpui::ImgResourceLoader>(&path.into(), cx) {
            Some(Ok(image)) => gpui::canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    let fit = gpui::ObjectFit::Contain.get_bounds(bounds, image.size(0));
                    let _ = window.paint_image(fit, gpui::Corners::default(), image, 0, false);
                },
            )
            .size_full()
            .into_any_element(),
            Some(Err(_)) => div().child("Screenshot unavailable").into_any_element(),
            None => div().child("Loading screenshot…").into_any_element(),
        };
        Some(
            div()
                .id("evidence-modal")
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .p_6()
                .bg(gpui::rgba(0x000000bf))
                .track_focus(&self.access.image_handle)
                .on_action(cx.listener(|s, _: &StopAgent, w, cx| s.close_evidence(w, cx)))
                .on_key_down(cx.listener(|s, ev: &gpui::KeyDownEvent, w, cx| {
                    if matches!(ev.keystroke.key.as_str(), "escape" | "enter" | "space" | "i") {
                        s.close_evidence(w, cx);
                    }
                    cx.stop_propagation();
                }))
                .on_click(cx.listener(|s, _, w, cx| s.close_evidence(w, cx)))
                .child(
                    div()
                        .id("evidence-frame")
                        .size_full()
                        .flex()
                        .flex_col()
                        .rounded_lg()
                        .bg(rgb(theme::PANE))
                        .text_color(rgb(theme::FG))
                        .shadow_lg()
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .flex()
                                .flex_none()
                                .items_center()
                                .gap_2()
                                .px_3()
                                .h(px(48.))
                                .text_sm()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .truncate()
                                        .child(format!("Permission preview · {}", a.name)),
                                )
                                .child(
                                    div()
                                        .id("evidence-close")
                                        .debug_selector(|| "evidence-close".into())
                                        .cursor_pointer()
                                        .px_3()
                                        .py_1()
                                        .rounded_md()
                                        .bg(rgb(theme::RULE))
                                        .hover(|d| d.bg(rgb(theme::JOINED_ACTIVE)))
                                        .child("Close   Esc")
                                        .on_click(cx.listener(|s, _, w, cx| {
                                            cx.stop_propagation();
                                            s.close_evidence(w, cx)
                                        })),
                                ),
                        )
                        .child(div().flex_1().min_h(px(0.)).bg(rgb(theme::BG)).child(preview)),
                ),
        )
    }
}

// ScrollHandle is updated in prepaint, so even the first frame shows when there is more to read.
fn detail_indicator(scroll: ScrollHandle) -> impl IntoElement {
    gpui::canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let max = scroll.max_offset().height;
            if max > px(0.) {
                let height = bounds.size.height;
                let thumb = (height * (height / (height + max))).max(px(10.)).min(height);
                let top = (height - thumb) * (-scroll.offset().y / max).clamp(0., 1.);
                window.paint_quad(gpui::fill(bounds, rgb(theme::RULE)));
                let bar = Bounds::new(bounds.origin + gpui::point(px(0.), top), size(bounds.size.width, thumb));
                window.paint_quad(gpui::fill(bar, rgb(theme::MUTED)));
            }
        },
    )
    .w(px(3.))
}
