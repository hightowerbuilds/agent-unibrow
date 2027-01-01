//! The ad blocker's part of Settings › Preferences.

use crate::{Shell, theme};
use gpui::{Context, IntoElement, SharedString, div, prelude::*, px, rgb};
use rail_browser::adblock::{self, Status};

/// One line on how the filter lists are doing.
fn list_note(s: &Status) -> String {
    if let Some(problem) = &s.problem {
        return problem.clone();
    }
    match (s.updating, s.ready, s.updated) {
        (true, _, _) => "Updating the ad lists…".into(),
        (_, false, _) => "The ad lists haven't loaded yet.".into(),
        (_, true, Some(at)) => {
            format!("Ad lists from {}. They update by themselves.", chrono::DateTime::<chrono::Local>::from(at).format("%-d %B"))
        }
        (_, true, None) => "Ad lists loaded.".into(),
    }
}

impl Shell {
    fn adblock_change(&mut self, result: Result<(), String>, cx: &mut Context<Self>) {
        if let Err(e) = result {
            self.notice(e);
        }
        cx.notify();
    }

    pub(crate) fn render_adblock_settings(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let s = adblock::status();
        let on = s.enabled;
        let muted = |text: String| div().text_xs().text_color(rgb(theme::MUTED)).child(text);
        div()
            .flex()
            .flex_col()
            .flex_none()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.))
                            .child(div().text_sm().text_color(rgb(theme::FG)).child("Block ads and trackers"))
                            .child(muted("Uses EasyList and EasyPrivacy on this computer. Reload open pages after changing it.".into())),
                    )
                    .child(
                        Self::small_button("adblock-toggle".into(), if on { "● On" } else { "Off" }, on)
                            .on_click(cx.listener(move |this, _, _, cx| this.adblock_change(adblock::set_enabled(!on), cx))),
                    ),
            )
            .when(on, |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().flex_1().min_w(px(0.)).child(muted(list_note(&s))))
                        .child(Self::small_button("adblock-update".into(), "Update now", false).on_click(cx.listener(|_, _, _, cx| {
                            adblock::update_now();
                            cx.notify();
                        }))),
                )
            })
            .children(s.allowed.into_iter().enumerate().map(|(i, site)| {
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w(px(0.)).text_sm().child(theme::one_line(format!("Ads allowed on {site}"))))
                    .child(
                        Self::small_button(SharedString::from(format!("adblock-block-{i}")), "Block again", false)
                            .on_click(cx.listener(move |this, _, _, cx| this.adblock_change(adblock::allow_site(&site, false), cx))),
                    )
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_how_the_lists_are() {
        let mut s = Status { enabled: true, ..Default::default() };
        assert!(list_note(&s).contains("haven't loaded"));
        s.ready = true;
        s.updated = Some(std::time::SystemTime::now());
        assert!(list_note(&s).starts_with("Ad lists from "));
        s.problem = Some("Couldn't update".into());
        assert_eq!(list_note(&s), "Couldn't update");
    }
}
