//! The dashboard lives in the native sidebar tab, outside the page and
//! the tool registry. Both sample and real data use the same evaluator.
mod rules;
mod store;
#[cfg(test)]
mod tests;

use super::*;
use chrono::{Local, NaiveDate as Day};
use rules::Kind;
use rules::*;
use store::{Change, Mode, Store};

pub(crate) struct Observation(&'static str, Kind);
impl Observation {
    pub fn from_url(url: &str) -> Option<Self> {
        // Isolated desktop checks substitute a loopback fixture for a store.
        if let Some(port) = test_hooks::var("UNIBROW_TEST_AD_PORT").and_then(|v| v.parse::<u16>().ok())
            && let Some(path) = url.strip_prefix(&format!("http://127.0.0.1:{port}/"))
        {
            return classify(&format!("https://reverb.com/{path}")).map(|(site, kind)| Self(site, kind));
        }
        classify(url).map(|(site, kind)| Self(site, kind))
    }
}
impl gpui::EventEmitter<Observation> for BrowserPane {}

#[derive(Default, PartialEq, Clone, Copy)]
enum Page {
    #[default]
    Dashboard,
    Activity,
    Privacy,
}

pub(super) struct Dashboard {
    store: Store,
    demo: bool,
    page: Page,
    preview: Preview,
    expanded: Option<Rule>,
    confirm_delete: bool,
    restore_sidebar: bool,
    pub(super) clear_history: bool,
    pub(super) clear_failed: bool,
}

fn today() -> Day {
    Local::now().date_naive()
}

impl Dashboard {
    pub fn new() -> Self {
        let store = Store::new(
            Browsing::default_path().with_file_name(router::instance::AD_PROFILE_DB),
            today(),
        );
        Self {
            demo: store.mode() == Mode::Off,
            store,
            page: Page::Dashboard,
            preview: Default::default(),
            expanded: None,
            confirm_delete: false,
            restore_sidebar: false,
            clear_history: false,
            clear_failed: false,
        }
    }

    fn reset(&mut self) {
        self.preview = Preview::default();
        self.expanded = None;
        self.confirm_delete = false;
    }

    fn status(&self) -> &'static str {
        if self.store.failed {
            "Storage unavailable"
        } else {
            match self.store.mode() {
                Mode::Off => "Collection off",
                Mode::Paused => "Paused",
                Mode::On => "Collecting locally",
            }
        }
    }
}

impl Shell {
    pub(super) fn init_ad_profile(&mut self, cx: &mut Context<Self>) {
        self.sync_collection(cx);
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(60)).await;
                if this.update(cx, |s, cx| s.refresh_profile_date(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn observe_profile_pane(&mut self, browser: &Entity<BrowserPane>, cx: &mut Context<Self>) {
        self._subscriptions.push(
            cx.subscribe(browser, |this: &mut Self, pane, obs: &Observation, cx| {
                if pane != this.chat.browser { return; }
                let db = &mut this.ad_profile.store;
                if db.apply(Change::Visit(obs.0, obs.1), today()) || db.failed {
                    if db.failed {
                        this.sync_collection(cx);
                    }
                    cx.notify();
                }
            }),
        );
    }

    pub(super) fn sync_collection(&self, cx: &mut Context<Self>) {
        self.chat.browser
            .update(cx, |b, _| b.observe_manual_loads(self.ad_profile.store.collecting()));
    }

    fn refresh_profile_date(&mut self, cx: &mut Context<Self>) {
        let store = &mut self.ad_profile.store;
        if store.today != today() && !store.failed {
            store.apply(Change::Refresh, today());
            if store.failed {
                self.sync_collection(cx);
            }
            self.ad_profile.reset();
            cx.notify();
        }
    }

    pub(super) fn open_ad_profile(&mut self, cx: &mut Context<Self>) {
        self.refresh_profile_date(cx);
        self.ad_profile.reset();
        if self.history_sub != HistorySub::AdProfile || !self.sidebar.popped_out {
            self.ad_profile.restore_sidebar = !self.sidebar.popped_out;
        }
        self.tab = SidebarTab::History;
        self.ad_profile.page = Page::Dashboard;
        self.ad_profile.clear_history = false;
        self.history_sub = HistorySub::AdProfile;
        self.model_menu.open = false;
        self.set_popped_out(true, cx);
        self.chat.browser.update(cx, |b, cx| b.show_sidebar_tab(cx));
        cx.notify();
    }

    fn profile_change(&mut self, change: Change, cx: &mut Context<Self>) {
        let d = &mut self.ad_profile;
        d.reset();
        d.store.apply(change, today());
        if matches!(change, Change::Start | Change::Delete | Change::Refresh) {
            d.demo = d.store.mode() == Mode::Off;
            d.page = Page::Dashboard;
        }
        self.sync_collection(cx);
        cx.notify();
    }

    pub(super) fn clear_browsing_data(&mut self, cx: &mut Context<Self>) {
        self.profile_change(Change::Clear, cx);
        let d = &mut self.ad_profile;
        let activity = self.activity.clear();
        d.clear_failed = d.store.failed || self.store.try_clear_history().is_err() || !activity;
        d.clear_history = d.clear_failed;
        self.chat.browser.read(cx).refresh_home();
        cx.notify();
    }

    pub(super) fn render_ad_profile(&self, cx: &Context<Self>) -> gpui::AnyElement {
        let d = &self.ad_profile;
        let today = d.store.today;
        let nav = |id, label, page| {
            Self::small_button(id, label, d.page == page).on_click(cx.listener(move |this, _, _, cx| {
                this.ad_profile.page = page;
                this.ad_profile.confirm_delete = false;
                cx.notify();
            }))
        };
        let title = div()
            .flex()
            .flex_col()
            .gap_1()
            .flex_1()
            .min_w(px(190.))
            .child(div().text_xs().text_color(rgb(theme::ACCENT)).child(format!(
                "SIMULATION   /   {} profile   /   {}",
                profile_label(),
                d.status()
            )))
            .child(div().text_size(px(23.)).child("Your ad profile"));
        let header = row().justify_between().child(title).when(!self.full_screen() || d.restore_sidebar, |v| v.child(
            Self::small_button("ad-back".into(), "Back to history", false).on_click(cx.listener(|this, _, _, cx| {
                this.history_sub = HistorySub::Visits;
                this.ad_profile.reset();
                if this.ad_profile.restore_sidebar {
                    this.set_popped_out(false, cx);
                }
                cx.notify();
            })),
        ));
        let tabs = row()
            .child(nav("ad-dashboard".into(), "Overview", Page::Dashboard))
            .child(nav("ad-activity".into(), "Activity", Page::Activity))
            .child(nav("ad-privacy".into(), "Privacy & sites", Page::Privacy))
            .child(div().flex_1())
            .when(d.store.mode() == Mode::On, |v| {
                v.child(self.change_button("ad-pause", "Pause", Change::Pause, cx))
            })
            .when(d.store.mode() == Mode::Paused, |v| {
                v.child(self.change_button("ad-resume", "Resume", Change::Start, cx))
            });
        let body = div()
            .id("ad-scroll")
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .gap_3()
            .pr_1()
            .pb_4()
            .when(d.store.failed, |v| {
                v.child(
                    panel()
                        .child("Storage unavailable. Collection stopped. The last change may not have been saved.")
                        .child(self.change_button("ad-retry", "Retry opening storage", Change::Refresh, cx)),
                )
            })
            .when(d.page != Page::Privacy, |v| {
                v.child(
                    row()
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(180.))
                                .text_color(rgb(theme::WARN))
                                .child(if d.demo {
                                    "Sample data · Fictional visits only"
                                } else {
                                    "Your data · Last 30 days on this device"
                                }),
                        )
                        .when(d.store.mode() != Mode::Off, |v| {
                            v.child(
                                Self::small_button(
                                    "ad-demo".into(),
                                    if d.demo { "Show my data" } else { "Try sample" },
                                    false,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let d = &mut this.ad_profile;
                                    d.demo = !d.demo;
                                    d.reset();
                                    cx.notify();
                                })),
                            )
                        })
                        .when(d.store.mode() == Mode::Off && !d.store.failed, |v| {
                            v.child(nav("ad-setup".into(), "Set up collection", Page::Privacy))
                        }),
                )
            });
        let body = if d.page == Page::Privacy {
            body.child(self.privacy_panel(cx))
        } else {
            let demo;
            let all = if d.demo {
                demo = sample(today);
                &demo
            } else {
                d.store.rows()
            };
            if d.page == Page::Activity {
                body.child(muted("Every retained observation, including activity that matches no audience. Preview filters do not apply here."))
                    .children(all.iter().rev().map(|r|row().py_1().border_b_1().border_color(rgb(theme::RULE))
                        .child(muted(r.day.to_string()))
                        .child(div().min_w(px(140.)).flex_1().child(r.site))
                        .child(muted(r.kind.label()))
                        .when(!d.demo, |v|v.child(self.change_button(format!("ad-forget-{}-{}-{}",r.day,r.site,r.kind.label()),"Forget site",Change::Forget(r.site),cx)))))
                    .when(all.is_empty(),|v|v.child(muted("No observations yet. See Privacy & sites for covered stores.")))
            } else {
                let report = d.preview.report(all, today);
                let matches = report.audiences.iter().filter(|a| a.expires.is_some()).count();
                body.child(muted("Explore what an advertiser could infer. This simulation cannot tell who saw a visit or why a real ad appeared."))
                    .child(row().child(metric("Active days",report.days.len()))
                        .child(metric("Observations",report.rows.len())).child(metric("Audience matches",matches)))
                    .child(timeline(&report,today))
                    .child(self.preview_panel(&report,cx))
                    .when(all.is_empty(),|v|v.child(panel().child("Waiting for your first visit")
                        .child(muted("Open a covered store from the address bar or a link. Past history is never imported."))))
                    .when(!all.is_empty(), |v|v.child(div().text_lg().child("Audiences and example ads")))
                    .map(|v| {
                        let cards = report.audiences.iter().enumerate().map(|(i,a)| self.audience_card(i,a,cx));
                        if self.full_screen() {
                            v.child(full_screen::columns(self.full_columns(), cards.map(|c| (1, c.into_any_element()))))
                        } else {
                            v.children(cards)
                        }
                    })
            }
        };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .p_4()
            .gap_3()
            .text_sm()
            .text_color(rgb(theme::FG))
            .child(header)
            .child(tabs)
            .child(body)
            .into_any_element()
    }

    fn change_button(
        &self,
        id: impl Into<SharedString>,
        label: &'static str,
        change: Change,
        cx: &Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        Self::small_button(id.into(), label, matches!(change, Change::Start))
            .on_click(cx.listener(move |this, _, _, cx| this.profile_change(change, cx)))
    }

    fn privacy_panel(&self, cx: &Context<Self>) -> gpui::Div {
        let d = &self.ad_profile;
        let disabled = d.store.failed;
        let sites = SITES.iter().map(|&(host, topic, _, _)| {
            let excluded = d.store.excluded(host);
            let (label, change) = if excluded {
                ("Allow again", Change::Include(host))
            } else {
                ("Exclude", Change::Exclude(host))
            };
            row()
                .py_1()
                .child(div().flex_1().min_w(px(142.)).child(host))
                .child(muted(topic))
                .when(!disabled && d.store.mode() != Mode::Off, |v| {
                    v.child(self.change_button(format!("ad-site-{host}"), label, change, cx))
                })
        });
        let mut controls = row();
        if !disabled {
            controls = if d.store.mode() == Mode::Off {
                controls.child(self.change_button("ad-enable", "Enable local collection", Change::Start, cx))
            } else if d.confirm_delete {
                controls
                    .child("Stop collection and erase all observations and settings? History stays intact.")
                    .child(self.change_button("ad-confirm-delete", "Erase profile", Change::Delete, cx))
                    .child(
                        Self::small_button("ad-cancel".into(), "Cancel", false).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.ad_profile.confirm_delete = false;
                                cx.notify();
                            },
                        )),
                    )
            } else {
                controls.child(
                    Self::small_button("ad-delete".into(), "Delete ad profile", false).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.ad_profile.confirm_delete = true;
                            cx.notify();
                        },
                    )),
                )
            };
        }
        panel()
            .child(div().text_lg().child("Local collection"))
            .child("Save the date, site and page type for 30 days. Only new foreground visits to recognized store, product and cart pages count. Agent turns and background visits are skipped.")
            .child(muted("Rules run on this device. No model gets the profile. Ordinary browser history remains separate and agents must ask to search it. Anyone with access to your OS account or backups may see local files."))
            .child(muted("Pause keeps existing records until expiry. Excluding a site removes its records. Allowing it again starts fresh."))
            .children(sites)
            .child(controls)
    }

    fn preview_panel(&self, r: &Report, cx: &Context<Self>) -> gpui::Div {
        let p = &self.ad_profile.preview;
        let site_button = |id: SharedString, site: Option<&'static str>| {
            Self::small_button(id, site.unwrap_or("All stores"), p.site == site).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.ad_profile.preview.site = site;
                    cx.notify();
                },
            ))
        };
        panel()
            .child(row().justify_between().child("What if an advertiser saw less?").child(
                Self::small_button("ad-reset".into(), "Reset preview", false).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.ad_profile.reset();
                        cx.notify();
                    },
                )),
            ))
            .child(
                row().child(site_button("ad-all".into(), None)).children(
                    r.sites
                        .iter()
                        .map(|&s| site_button(format!("ad-only-{s}").into(), Some(s))),
                ),
            )
            .child(
                row()
                    .child(
                        Self::small_button(
                            "ad-cart".into(),
                            if p.ignore_cart {
                                "Restore cart views"
                            } else {
                                "Ignore cart views"
                            },
                            p.ignore_cart,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            let p = &mut this.ad_profile.preview;
                            p.ignore_cart = !p.ignore_cart;
                            cx.notify();
                        })),
                    )
                    .child(
                        Self::small_button(
                            "ad-product".into(),
                            if p.ignore_product {
                                "Restore products"
                            } else {
                                "Ignore products"
                            },
                            p.ignore_product,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            let p = &mut this.ad_profile.preview;
                            p.ignore_product = !p.ignore_product;
                            cx.notify();
                        })),
                    )
                    .child(muted("Preview only · No data changes")),
            )
    }

    fn audience_card(&self, i: usize, a: &Audience, cx: &Context<Self>) -> gpui::Div {
        let rule = a.rule;
        let expanded = self.ad_profile.expanded == Some(rule);
        let matched = a.expires.is_some();
        panel()
            .border_l_2()
            .border_color(rgb(if matched { theme::ACCENT } else { theme::RULE }))
            .child(
                row()
                    .justify_between()
                    .child(div().text_base().child(rule.name()))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(if matched { theme::OK } else { theme::MUTED }))
                            .child(a.expires.map_or("No match".into(), |day| {
                                format!("Matched · expires {}", day.format("%b %-d"))
                            })),
                    ),
            )
            .child(muted(a.progress()))
            .when(matched, |v| {
                v.child(
                    div()
                        .bg(rgb(theme::PANE))
                        .rounded_md()
                        .p_2()
                        .child(format!("Example ad   “{}”", rule.ad())),
                )
            })
            .child(
                row().child(
                    Self::small_button(
                        format!("ad-why-{i}").into(),
                        if expanded {
                            "Hide evidence"
                        } else if matched {
                            "Why this ad?"
                        } else {
                            "Why no match?"
                        },
                        expanded,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.ad_profile.expanded = (!expanded).then_some(rule);
                        cx.notify();
                    })),
                ),
            )
            .when(expanded, |v| {
                v.child(muted(rule.caveat()))
                    .children(
                        a.evidence
                            .iter()
                            .rev()
                            .map(|r| muted(format!("{}    {}    {}", r.day, r.site, r.kind.label()))),
                    )
                    .when(a.evidence.is_empty(), |v| {
                        v.child(muted("No qualifying observations in this preview."))
                    })
            })
    }
}

fn row() -> gpui::Div {
    div().flex().flex_wrap().items_center().gap_2().flex_none()
}
fn panel() -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .flex_none()
        .gap_2()
        .bg(rgb(theme::BG))
        .rounded_lg()
        .p_3()
}
fn muted(text: impl Into<SharedString>) -> gpui::Div {
    div().text_xs().text_color(rgb(theme::MUTED)).child(text.into())
}
fn metric(label: &'static str, n: usize) -> gpui::Div {
    panel().flex_grow().min_w(px(105.)).child(muted(label)).child(
        div()
            .text_size(px(24.))
            .text_color(rgb(theme::ACCENT))
            .child(n.to_string()),
    )
}

struct DaySummary(String);
impl Render for DaySummary {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().pt_4().child(panel().child(muted(self.0.clone())))
    }
}

fn timeline(r: &Report, today: Day) -> gpui::Div {
    let mut bins = [[0usize; 3]; 30];
    for row in &r.rows {
        if let Some(bin) = bins.get_mut((today - row.day).num_days() as usize) {
            bin[row.kind as usize] += 1;
        }
    }
    let peak = bins.iter().map(|b| b.iter().sum::<usize>()).max().unwrap_or(0).max(1);
    let palette = [theme::MUTED, theme::ACCENT, theme::WARN];
    panel()
        .child(
            row().child("Daily observations").child(div().flex_1()).children(
                ["Store", "Product", "Cart"]
                    .into_iter()
                    .enumerate()
                    .map(|(i, name)| muted(format!("● {name}")).text_color(rgb(palette[i]))),
            ),
        )
        .child(
            div()
                .flex()
                .items_end()
                .gap(px(3.))
                .h(px(54.))
                .children(bins.into_iter().enumerate().rev().map(|(age, bin)| {
                    let date = today - chrono::Duration::days(age as i64);
                    let summary = format!(
                        "{}   ·   {} store   ·   {} product   ·   {} cart",
                        date.format("%b %-d"),
                        bin[0],
                        bin[1],
                        bin[2]
                    );
                    div()
                        .id(("ad-day", age))
                        .h_full()
                        .justify_end()
                        .tooltip(move |_, cx| cx.new(|_| DaySummary(summary.clone())).into())
                        .hover(|s| s.bg(rgb(theme::RAISED)))
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(px(1.))
                        .border_b_1()
                        .border_color(rgb(theme::RULE))
                        .children(
                            bin.into_iter()
                                .enumerate()
                                .filter(|(_, n)| *n > 0)
                                .map(|(i, n)| div().bg(rgb(palette[i])).h(px(50. * n as f32 / peak as f32))),
                        )
                })),
        )
        .child(
            row()
                .justify_between()
                .child(muted((today - chrono::Duration::days(29)).format("%b %-d").to_string()))
                .child(muted((today - chrono::Duration::days(15)).format("%b %-d").to_string()))
                .child(muted(format!("Today · {}", today.format("%b %-d")))),
        )
}
