//! Shared agent limits and separate, per-origin browser permissions.

use crate::{Shell, full_screen, theme};
use gpui::{Context, IntoElement, SharedString, div, prelude::*, px, rgb};
use rail_browser::permissions;

/// Choices for "Warn about purchases over".
const PURCHASE_LIMITS: [(Option<f64>, &str); 5] = [
    (None, "Off"),
    (Some(0.0), "$0"),
    (Some(50.0), "$50"),
    (Some(200.0), "$200"),
    (Some(1000.0), "$1000"),
];

impl Shell {
    pub(super) fn strict_reads(&self) -> bool {
        self.policy.lock().unwrap_or_else(|e| e.into_inner()).strict_reads()
    }

    pub(crate) fn render_safety(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (focus_only, limit, limits) = {
            let p = self.policy.lock().unwrap_or_else(|e| e.into_inner());
            (p.focus_only(), p.purchase_limit(), p.limits())
        };
        let strict = self.strict_reads();
        let no_focus = self.lists.focus_sites(&self.store).is_empty();

        let scope = div().flex().items_center().gap_2().child(
            Self::small_button(
                "safety-focus-only".into(),
                if focus_only {
                    "● Only act on focus sites"
                } else {
                    "Only act on focus sites"
                },
                focus_only,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                let now = {
                    let mut p = this.policy.lock().unwrap_or_else(|e| e.into_inner());
                    p.set_focus_only(!focus_only);
                    p.focus_only()
                };
                this.chat.trace.push(
                    trace::Kind::Info,
                    if now {
                        "Site scope: only act on focus sites"
                    } else {
                        "Site scope: act on any site"
                    },
                    None,
                );
                cx.notify();
            })),
        );
        let scope_help = if strict {
            "Action limits also apply during a one-task exception."
        } else if focus_only && no_focus {
            "On, but no sites are in focus yet: every click or entry asks first."
        } else if focus_only {
            "Agents can read and open any site, but clicking, typing or signing in elsewhere asks you first."
        } else {
            "Off: agents may act on any site (risky actions still ask)."
        };

        let chips = PURCHASE_LIMITS.iter().map(|(value, label)| {
            let value = *value;
            Self::small_button(SharedString::from(format!("safety-limit-{label}")), label, limit == value).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.policy.lock().unwrap_or_else(|e| e.into_inner()).set_purchase_limit(value);
                    cx.notify();
                },
            ))
        });

        let full = self.full_screen();
        let about = div().flex().flex_col().gap_2()
            .child(div().text_xs().text_color(rgb(theme::ACCENT)).child(format!("ALL MODELS · {} profile",crate::profile_label())))
            .when(router::instance::beam_connected(), |d| d.child(div().text_xs().text_color(rgb(theme::MUTED)).child("Connected workspace with desktop files, commerce and configured Google and MCP tools. CLI agents and Jev use desktop sign-ins.")))
            .when(crate::experiment() && !router::instance::beam_connected(), |d| d.child(div().text_xs().text_color(rgb(theme::MUTED)).child("Google tools are off. Claude Code, Codex and OpenCode share desktop sign-ins. Jev shares its saved key. Environment keys also apply. The saved Anthropic API key is separate.")));
        let reads = div().flex().flex_col().gap_2()
            .child(div().flex().flex_wrap().gap_1()
                .child(Self::small_button("strict-reads".into(),if strict {"● Strict reads"} else {"Strict reads"},strict)
                    .on_click(cx.listener(move |s,_,_,cx| {
                        if s.chat.busy || s.background_running() || s.sharing() || s.preview.is_some() || !s.jev.progress.is_empty() || s.jev.pending.is_some() {
                            s.notice("Finish or cancel pending work before changing privacy settings.".into());
                        } else {
                            s.end_agent(cx);
                            for chat in s.background.values_mut() {
                                chat.agent = None;
                                chat._events = None;
                                chat.pending_recap = None;
                                chat.change_log.told_agent.clear();
                            }
                            let saved = s.policy.lock().unwrap().set_strict_reads(!strict);
                            if let Err(e)=saved {s.notice(e);s.tab=crate::SidebarTab::Chat;}
                            s.chat.pending_recap = None;
                            s.chat.change_log.told_agent.clear();
                            s.start_backend(cx);
                        }
                        cx.notify();
                    })))
                .when(strict, |d|d.child(Self::small_button("allow-once".into(),
                    if self.read_exception {"Cancel exception"} else {"Normal reads for next task"},self.read_exception)
                    .on_click(cx.listener(|s,_,_,cx| {
                        if !s.chat.busy && !s.sharing() && s.preview.is_none() {s.read_exception = !s.read_exception;}
                        cx.notify();
                    })))))
            .child(div().text_xs().text_color(rgb(theme::MUTED)).child(
                "Strict reads use only visible text on the current focus site in a fresh session. No actions. An exception restores normal tools and approval checks for one task."));
        let scope = div().flex().flex_col().gap_2()
            .child(scope)
            .child(div().text_xs().text_color(rgb(theme::MUTED)).child(scope_help));
        let buys = div().flex().flex_col().gap_2()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_1()
                    .child(div().text_xs().text_color(rgb(theme::FG)).child("Warn about purchases over"))
                    .children(chips),
            )
            .child(div().text_xs().text_color(rgb(theme::MUTED)).child(format!(
                "All purchases require approval. Each turn allows {} tool calls or {} actions that send, \
                 buy, post or delete.",
                limits.max_calls_per_turn, limits.max_commits_per_turn
            )));
        div()
            .id("model-permissions")
            .debug_selector(|| "model-permissions".into())
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .border_b_1()
            .border_color(rgb(theme::RULE))
            .map(|d| {
                if !full {
                    return d.child(about).child(reads).child(scope).child(buys);
                }
                let panels = [(6, "READING", reads), (4, "WHERE AGENTS CAN ACT", scope), (4, "PURCHASES AND LIMITS", buys)].map(|(tall, name, body)| {
                    let name = div().text_xs().text_color(rgb(theme::ACCENT)).child(name);
                    (tall, full_screen::panel().gap_3().child(name).child(body).into_any_element())
                });
                d.p_4().gap_3().child(about).child(full_screen::columns(self.full_columns(), panels))
            })
    }

    pub(super) fn render_recovery(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div().flex().flex_col().gap_1()
            .child(Self::small_button("desktop-recovery".into(), if router::instance::beam_desktop() {
                if self.recovery.enabled { "● Save chat drafts" } else { "Save chat drafts" }
            } else if self.recovery.enabled { "● Save tabs and chat drafts" } else { "Save tabs and chat drafts" }, self.recovery.enabled)
                .on_click(cx.listener(|s, _, _, cx| s.toggle_recovery(cx))))
            .child(div().text_xs().text_color(rgb(theme::MUTED)).child(
                if router::instance::beam_desktop() {
                    "Store unsent drafts as plain text in this profile. Turning this off erases saved drafts. Elixir restores tabs independently."
                } else { "Store up to 100 tab URLs and unsent chat drafts as plain text in this profile. Reopen tabs on request. Turning this off erases the saved copies." }))
    }
}

impl Shell {
    /// A watch shows only its exact origin. Settings can manage all saved decisions.
    pub(super) fn render_site_permissions(
        &self,
        saved: &[(String, permissions::Kind, bool)],
        origin: Option<&str>,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let mut rows = saved
            .iter()
            .filter(|(site, _, _)| origin.is_none_or(|o| o == site))
            .cloned()
            .peekable();
        let all = origin.is_none();
        div()
            .flex()
            .flex_col()
            .gap_1()
            .text_xs()
            .text_color(rgb(theme::MUTED))
            .when(rows.peek().is_none(), |d| d.child("No saved permissions."))
            .children(rows.map(|(site, kind, allowed)| {
                let label = format!("{} · {}", kind.label(), if allowed { "Allowed" } else { "Denied" });
                let id = format!("perm-forget-{site}-{}", kind.label());
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .when(all, |d| d.child(div().text_color(rgb(theme::FG)).child(site.clone())))
                    .child(div().flex().items_center().gap_2().child(div().flex_1().child(label)).child(
                        Self::small_button(id.into(), "Reset", false).on_click(cx.listener(move |this, _, _, cx| {
                            if permissions::forget_kind(&site, kind).is_err() {
                                this.notice("Could not reset the site permission.".into());
                            }
                            cx.notify();
                        })),
                    ))
            }))
    }
}
