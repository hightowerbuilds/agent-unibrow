//! The Activity page and its part of Settings.

use super::report::{Split, count, duration, hour};
use super::*;
use gpui::{AnyElement, rgba};

const BAR_HEIGHT: f32 = 120.;
const TOP_SITES: usize = 8;
const QUESTIONS: [&str; 4] =
    ["What stands out?", "Where does my time go?", "When do I browse the most?", "What changed from before?"];

fn row() -> gpui::Div {
    div().flex().flex_wrap().items_center().gap_2()
}

fn panel() -> gpui::Div {
    div().flex().flex_col().flex_none().gap_3().bg(rgb(theme::BG)).rounded_lg().p_3()
}

fn muted(text: impl Into<SharedString>) -> gpui::Div {
    div().text_xs().text_color(rgb(theme::MUTED)).child(text.into())
}

fn heading(text: &'static str) -> gpui::Div {
    div().flex_1().min_w(px(120.)).text_sm().text_color(rgb(theme::FG)).child(text)
}

fn key(color: u32, name: &'static str) -> gpui::Div {
    div().flex().items_center().gap_1().child(div().size(px(8.)).rounded_sm().bg(rgb(color))).child(muted(name))
}

struct Tip(SharedString);
impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().pt_4().child(div().bg(rgb(theme::RAISED)).rounded_md().px_2().py_1().child(muted(self.0.clone())))
    }
}

/// A figure, what it is, and a line under it.
fn figure(label: &'static str, value: String, note: Option<String>) -> gpui::Div {
    panel()
        .gap_1()
        .flex_1()
        .min_w(px(150.))
        .child(muted(label))
        .child(div().text_size(px(22.)).text_color(rgb(theme::ACCENT)).child(theme::one_line(value)))
        .child(muted(note.unwrap_or_else(|| "\u{a0}".into())))
}

/// A track with a filled part.
fn meter(part: u64, whole: u64, color: u32) -> gpui::Div {
    let share = (part as f32 / whole.max(1) as f32).clamp(0., 1.);
    div().h(px(6.)).w_full().rounded_full().bg(rgb(theme::RAISED)).child(
        div().h_full().min_w(px(3.)).w(gpui::relative(share)).rounded_full().bg(rgb(color)),
    )
}

/// Bars for each day or hour, stacked by who browsed.
fn bars(report: &Report, m: Measure) -> gpui::Div {
    let peak = report.bars.iter().map(|(_, s)| m.of(&s.all())).max().unwrap_or(0).max(1);
    let n = report.bars.len();
    let columns = report.bars.iter().enumerate().map(|(i, (label, s))| {
        let mut tip = format!("{label} · {}", m.show(m.of(&s.yours())));
        if m.of(&s.agent) > 0 {
            tip += &format!(" · agent {}", m.show(m.of(&s.agent)));
        }
        let tip: SharedString = tip.into();
        let part = |t: &Tally, color: u32| {
            let amount = m.of(t);
            (amount > 0).then(|| div().w_full().bg(rgb(color)).h(px((BAR_HEIGHT * amount as f32 / peak as f32).max(2.))))
        };
        div()
            .id(("activity-bar", i))
            .flex_1()
            .min_w(px(1.))
            .h_full()
            .flex()
            .flex_col()
            .justify_end()
            .hover(|d| d.bg(rgb(theme::RAISED)))
            .tooltip(move |_, cx| cx.new(|_| Tip(tip.clone())).into())
            .children(part(&s.agent, theme::BLUE))
            .children(part(&s.you, theme::GREEN))
            .children(part(&s.before, theme::DISABLED))
    });
    let middle = report.bars[n / 2].0.clone();
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .flex()
                .items_end()
                .gap(px(if n > 31 { 1. } else { 3. }))
                .h(px(BAR_HEIGHT + 4.))
                .border_b_1()
                .border_color(rgb(theme::RULE))
                .children(columns),
        )
        .child(
            div()
                .flex()
                .justify_between()
                .child(muted(report.bars[0].0.clone()))
                .child(muted(middle))
                .child(muted(if report.range == Range::Today { report.bars[n - 1].0.clone() } else { "Today".into() })),
        )
}

/// Days of the week by hour: the stronger the green, the more browsing.
fn week(report: &Report, m: Measure) -> gpui::Div {
    const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    let peak = report.week.iter().flatten().map(|t| m.of(t)).max().unwrap_or(0).max(1);
    let line = |d: usize| {
        div().flex().items_center().gap(px(2.)).child(muted(DAYS[d]).w(px(34.)).flex_none()).children((0..24).map(move |h| {
            let n = m.of(&report.week[d][h]);
            let tip: SharedString = format!("{} {} · {}", DAYS[d], hour(h as u32), m.show(n)).into();
            // From a quarter strength up, so a little still shows.
            let strength = 0x40 + (0xbf as f32 * n as f32 / peak as f32) as u32;
            div()
                .id(("activity-hour", d * 24 + h))
                .flex_1()
                .h(px(14.))
                .rounded_sm()
                .bg(if n == 0 { rgb(theme::RAISED) } else { rgba(theme::GREEN << 8 | strength) })
                .tooltip(move |_, cx| cx.new(|_| Tip(tip.clone())).into())
        }))
    };
    div().flex().flex_col().gap(px(2.)).children((0..7).map(line)).child(
        div()
            .flex()
            .pl(px(36.))
            .pt_1()
            .children([0, 6, 12, 18].map(|h| muted(hour(h)).flex_1())),
    )
}

impl Shell {
    pub(crate) fn render_activity(&self, cx: &mut Context<Self>) -> AnyElement {
        let a = &self.activity;
        let (r, m, on) = (&a.report, a.measure(), a.store.enabled());
        let (full, wide) = (self.sidebar.popped_out, self.full_screen());
        let ranges = Range::ALL.map(|range| {
            Self::small_button(format!("activity-{}", range.days()).into(), range.label(), a.range == range)
                .on_click(cx.listener(move |this, _, _, cx| this.set_activity_range(range, cx)))
        });
        let measures = [(Measure::Time, "activity-time", "Time"), (Measure::Pages, "activity-pages", "Pages")].map(|(which, id, label)| {
            Self::small_button(id.into(), label, m == which).on_click(cx.listener(move |this, _, _, cx| {
                this.activity.measure = Some(which);
                cx.notify();
            }))
        });
        let top = div()
            .flex()
            .flex_col()
            .flex_none()
            .gap_2()
            .child(
                row()
                    .child(div().flex_1().min_w(px(140.)).text_size(px(22.)).child("Your activity"))
                    .when(full && a.restore_sidebar, |d| {
                        d.child(
                            Self::small_button("activity-dock".into(), "Back to sidebar", false)
                                .on_click(cx.listener(|this, _, _, cx| this.close_activity(cx))),
                        )
                    })
                    .when(!full, |d| {
                        d.child(
                            Self::small_button("activity-full".into(), "Full size", false)
                                .on_click(cx.listener(|this, _, _, cx| this.open_activity(true, cx))),
                        )
                    }),
            )
            .child(muted("Kept on this computer, for you only. Jev gets totals only when you ask it something."))
            .child(row().children(ranges).child(div().flex_1()).children(measures));
        let off = (!on).then(|| {
            panel()
                .child(div().text_sm().text_color(rgb(theme::WARN)).child(if a.store.working() {
                    "Activity tracking is off. Nothing new is counted."
                } else {
                    "Activity can't be counted: its storage didn't open. Restart Unibrow to try again."
                }))
                .when(a.store.working(), |d| {
                    d.child(div().flex().child(
                        Self::small_button("activity-turn-on".into(), "Turn on", true)
                            .on_click(cx.listener(|this, _, _, cx| this.set_activity_tracking(true, cx))),
                    ))
                })
        });
        let body = div()
            .id("activity")
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .track_scroll(&a.scroll)
            .p_3()
            .gap_3()
            .text_color(rgb(theme::FG))
            .child(top)
            .children(off);
        if r.is_empty() {
            let text = match a.range {
                Range::Today => "Nothing counted today yet. Browse a little and come back.",
                _ => "Nothing counted in this period yet. Browse a little and come back.",
            };
            return body.child(panel().child(muted(text))).into_any_element();
        }
        let yours = r.total.yours();
        let sites = r.sites.iter().filter(|s| s.split.yours() != Tally::default()).count();
        let (busy, busy_note) = match r.busiest(m) {
            Some((label, n)) => (label.to_string(), Some(m.show(n))),
            None => ("–".into(), None),
        };
        let time_note = match r.since {
            Some(since) => Some(format!("Counted since {}", since.format("%b %-d"))),
            None => r.change_line(Measure::Time),
        };
        body.child(
            div()
                .flex()
                .flex_wrap()
                .flex_none()
                .gap_2()
                .child(figure("Time browsing", duration(yours.millis), time_note))
                .child(figure("Pages opened", yours.pages.to_string(), r.change_line(Measure::Pages)))
                .child(figure("Sites", sites.to_string(), None))
                .child(figure(if a.range == Range::Today { "Busiest hour" } else { "Busiest day" }, busy, busy_note)),
        )
        .child(
            panel()
                .child(
                    row()
                        .child(heading(if a.range == Range::Today { "By hour" } else { "By day" }))
                        .child(key(theme::GREEN, "You"))
                        .child(key(theme::BLUE, "Agent"))
                        .when(r.total.before != Tally::default(), |d| d.child(key(theme::DISABLED, "From history"))),
                )
                .child(bars(r, m)),
        )
        .map(|d| {
            let mut panels = vec![(9, self.activity_jev(cx)), (4 + sites.min(TOP_SITES) * 2, self.activity_sites(m, cx))];
            if a.range != Range::Today {
                panels.push((11, panel().child(heading("When you browse")).child(week(r, m))));
            }
            panels.push((8, self.activity_agent(r, m)));
            if r.total.all().blocked > 0 {
                let list = r.top(|s| s.all().blocked);
                let most = list.first().map_or(1, |(_, n)| *n);
                panels.push((
                    9,
                    panel()
                        .child(heading("Ads and trackers blocked"))
                        .child(div().text_size(px(22.)).text_color(rgb(theme::ACCENT)).child(r.total.all().blocked.to_string()))
                        .children(list.into_iter().take(5).map(|(s, n)| self.activity_site_line(&s.site, n.to_string(), n, most, theme::ORANGE))),
                ));
            }
            if wide {
                d.child(full_screen::columns(self.full_columns(), panels.into_iter().map(|(tall, p)| (tall, p.into_any_element()))))
            } else {
                d.children(panels.into_iter().map(|(_, p)| p))
            }
        })
        .when(r.total.before != Tally::default(), |d| {
            d.child(muted("“From history” is pages opened before Unibrow started counting. History doesn't say how long you stayed, or whether you or the agent opened them."))
        })
        .into_any_element()
    }

    fn activity_site_line(&self, site: &str, amount: String, part: u64, whole: u64, color: u32) -> gpui::Div {
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(self.site_icons.view(&self.store, site))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.))
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .text_sm()
                            .child(div().flex_1().min_w(px(0.)).child(theme::one_line(site.to_string())))
                            .child(div().flex_none().text_color(rgb(theme::MUTED)).child(amount)),
                    )
                    .child(meter(part, whole, color)),
            )
    }

    fn activity_sites(&self, m: Measure, cx: &mut Context<Self>) -> gpui::Div {
        let a = &self.activity;
        let list = a.report.top(|s| m.of(&s.yours()));
        let most = list.first().map_or(1, |(_, n)| *n);
        let hidden = list.len().saturating_sub(TOP_SITES);
        panel()
            .child(heading("Top sites"))
            .when(list.is_empty(), |d| d.child(muted("No time counted yet. Choose Pages to see the pages you opened.")))
            .children(list.into_iter().take(TOP_SITES).enumerate().map(|(i, (s, n))| {
                let open = a.open_site.as_ref() == Some(&s.site);
                let site = s.site.clone();
                let line = self
                    .activity_site_line(&s.site, m.show(n), n, most, theme::GREEN)
                    .id(("activity-site", i))
                    .debug_selector(move || format!("activity-site-{i}"))
                    .cursor_pointer()
                    .hover(|d| d.bg(rgb(theme::RAISED)))
                    .rounded_md()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.activity.open_site = (!open).then(|| site.clone());
                        cx.notify();
                    }));
                div().flex().flex_col().gap_2().child(line).when(open, |d| d.child(self.activity_site(&s.site, &s.split, s.days.len(), cx)))
            }))
            .when(hidden > 0, |d| d.child(muted(format!("And {}", count(hidden as u64, "more site")))))
    }

    /// One site opened out: its totals, its pages and its controls.
    fn activity_site(&self, site: &str, split: &Split, days: usize, cx: &mut Context<Self>) -> gpui::Div {
        let yours = split.yours();
        let pages = self.lists.site_pages(&self.store, site, self.activity.range.days() as u32);
        let owned = site.to_string();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .pl(px(24.))
            .pb_2()
            .child(muted(format!("{} · {} · {}", duration(yours.millis), count(yours.pages, "page"), count(days as u64, "day"))))
            .children(pages.iter().enumerate().map(|(i, (url, title))| {
                let address = url.clone();
                div()
                    .id(("activity-page", i))
                    .text_xs()
                    .text_color(rgb(theme::chat::LINK))
                    .cursor_pointer()
                    .child(theme::one_line(if title.is_empty() { url.clone() } else { title.clone() }))
                    .on_click(cx.listener(move |this, _, _, cx| this.open_url(address.clone(), cx)))
            }))
            .child(div().flex().child(
                Self::small_button("activity-never".into(), "Forget and stop counting this site", false).on_click(cx.listener(
                    move |this, _, _, cx| {
                        let done = this.activity.store.set_never(&owned, true);
                        this.activity.open_site = None;
                        this.activity_changed(done, cx);
                    },
                )),
            ))
    }

    fn activity_agent(&self, r: &Report, m: Measure) -> gpui::Div {
        let (you, agent) = (m.of(&r.total.you), m.of(&r.total.agent));
        let list = r.top(|s| m.of(&s.agent));
        let most = list.first().map_or(1, |(_, n)| *n);
        panel()
            .child(heading("You and the agent"))
            .child(self.activity_share("You", m.show(you), you, you + agent, theme::GREEN))
            .child(self.activity_share("Agent", m.show(agent), agent, you + agent, theme::BLUE))
            .when(!list.is_empty(), |d| d.child(muted("Where the agent worked")))
            .children(list.into_iter().take(5).map(|(s, n)| self.activity_site_line(&s.site, m.show(n), n, most, theme::BLUE)))
    }

    fn activity_share(&self, name: &'static str, amount: String, part: u64, whole: u64, color: u32) -> gpui::Div {
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().flex().text_sm().child(div().flex_1().child(name)).child(div().text_color(rgb(theme::MUTED)).child(amount)))
            .child(meter(part, whole, color))
    }

    fn activity_jev(&self, cx: &mut Context<Self>) -> gpui::Div {
        let a = &self.activity;
        let waiting = matches!(a.reply, Reply::Waiting(_));
        let answer = match &a.reply {
            Reply::None => None,
            Reply::Waiting(_) => Some(muted("Jev is looking at your charts…")),
            Reply::Said(text) => Some(div().text_sm().text_color(rgb(theme::WARN)).child(text.clone())),
            Reply::Facts(facts) => Some(div().flex().flex_col().gap_2().children(facts.iter().enumerate().map(|(i, (fact, sure))| {
                div()
                    .debug_selector(move || format!("activity-fact-{i}"))
                    .flex()
                    .gap_2()
                    .p_2()
                    .rounded_md()
                    .bg(rgb(theme::RAISED))
                    .child(div().flex_1().min_w(px(0.)).text_sm().child(fact.clone()))
                    .child(muted(format!("{sure}%")).flex_none().font_family(theme::MONO))
            }))),
        };
        panel()
            .child(heading("Ask Jev about your activity"))
            .child(row().gap_1().children(QUESTIONS.iter().enumerate().map(|(i, &q)| {
                Self::small_button(format!("activity-ask-{i}").into(), q, i == 0 && !waiting)
                    .on_click(cx.listener(move |this, _, _, cx| this.ask_jev_activity(q.into(), cx)))
            })))
            .child(div().px_2().py_1().rounded_md().bg(rgb(theme::RAISED)).text_sm().child(a.question.clone()))
            .when(!a.asked.is_empty(), |d| d.child(div().text_sm().text_color(rgb(theme::chat::USER)).child(a.asked.clone())))
            .children(answer)
            .child(muted("Asking sends this period's totals and site names to TypeSafe, the company that runs Jev. Page titles and addresses are never sent."))
    }

    pub(crate) fn set_activity_tracking(&mut self, on: bool, cx: &mut Context<Self>) {
        let done = self.activity.store.set_enabled(on);
        self.activity_changed(done, cx);
    }

    /// Settings › Preferences: on or off, erasing, and the sites left out.
    pub(crate) fn render_activity_settings(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let a = &self.activity;
        let on = a.store.enabled();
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
                            .child(div().text_sm().child("Track my activity"))
                            .child(muted("Counts time, pages and blocked ads by site for History → Activity. Kept on this computer for 180 days.")),
                    )
                    .child(
                        Self::small_button("activity-toggle".into(), if on { "● On" } else { "Off" }, on)
                            .on_click(cx.listener(move |this, _, _, cx| this.set_activity_tracking(!on, cx))),
                    ),
            )
            .child(if a.confirm_clear {
                row()
                    .child(div().text_sm().child("Erase everything counted so far? This can't be undone."))
                    .child(Self::small_button("activity-erase-confirm".into(), "Erase", true).on_click(cx.listener(|this, _, _, cx| {
                        let done = this.activity.store.clear();
                        this.activity_changed(done, cx);
                    })))
                    .child(Self::small_button("activity-erase-cancel".into(), "Cancel", false).on_click(cx.listener(|this, _, _, cx| {
                        this.activity.confirm_clear = false;
                        cx.notify();
                    })))
            } else {
                row()
                    .child(
                        Self::small_button("activity-open".into(), "See my activity", false)
                            .on_click(cx.listener(|this, _, _, cx| this.open_activity(false, cx))),
                    )
                    .child(Self::small_button("activity-erase".into(), "Erase activity", false).on_click(cx.listener(|this, _, _, cx| {
                        this.activity.confirm_clear = true;
                        cx.notify();
                    })))
            })
            .children(a.store.never().into_iter().enumerate().map(|(i, site)| {
                row()
                    .child(div().flex_1().min_w(px(0.)).text_sm().child(theme::one_line(format!("Never counts {site}"))))
                    .child(Self::small_button(format!("activity-again-{i}").into(), "Count again", false).on_click(cx.listener(
                        move |this, _, _, cx| {
                            let done = this.activity.store.set_never(&site, false);
                            this.activity_changed(done, cx);
                        },
                    )))
            }))
    }
}
