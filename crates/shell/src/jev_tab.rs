//! Models › Jev: direct access to the decision model. It answers with a
//! choice and how sure it is, never with prose, so the page offers the jobs
//! that suits (find, check and pick on the open page, or decide), each with
//! examples to tap. Pressing a page job is what sends the page.

use super::*;
use crate::jev_learning::JevMode;

pub(super) fn inputs(cx: &mut Context<Shell>) -> (Entity<TextInput>, Entity<TextInput>, [Subscription; 2]) {
    let question = cx.new(|cx| {
        let mut t = TextInput::new("Type what you want to know", cx).with_colors(theme::chat::USER, theme::chat::SECONDARY);
        t.set_wrap(true, cx);
        t
    });
    let answers = cx.new(|cx| {
        TextInput::new("Options: tea, coffee (empty for yes or no)", cx).with_colors(theme::chat::USER, theme::chat::SECONDARY)
    });
    let subs = [
        cx.subscribe(&question, |this, _, ev: &Submit, cx| this.ask_jev_typed(ev.0.clone(), cx)),
        cx.subscribe(&answers, |this, input, ev: &Submit, cx| {
            // Enter empties the box it's pressed in; the answers are still wanted.
            input.update(cx, |i, cx| i.set_text(&ev.0, cx));
            let question = this.jev_input.read(cx).text().to_string();
            this.ask_jev_typed(question, cx);
        }),
    ];
    (question, answers, subs)
}

impl Shell {
    pub(super) fn render_jev(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let full = self.full_screen();
        if self.site_view.is_some() && !full {
            return self.render_learning(cx);
        }
        let sites = self.jev.sites_open || self.site_view.is_some();
        let page = if sites { self.render_learning(cx) } else { self.render_jev_ask(cx) };
        let switch = |id: &'static str, label, open: bool| {
            Self::small_button(id.into(), label, sites == open).on_click(cx.listener(move |this, _, window, cx| {
                this.jev.sites_open = open;
                this.site_view = None;
                this.select_tab(SidebarTab::Jev, window, cx);
            }))
        };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .px_2()
                    .pb_1()
                    .border_b_1()
                    .border_color(rgb(theme::RULE))
                    .child(switch("jev-ask-page", "Ask Jev", false))
                    .child(switch("jev-sites", "Learned sites", true)),
            )
            .child(page)
            .into_any_element()
    }

    /// A job as a card: its name and what it's for.
    fn jev_job(&self, mode: JevMode, chosen: bool, cx: &mut Context<Self>) -> gpui::AnyElement {
        let (id, name, about) = match mode {
            JevMode::Find => ("jev-find", "Find", "Get an answer from this page, quoted"),
            JevMode::Check => ("jev-check", "Check", "See if this page wants money or your details"),
            JevMode::Pick => ("jev-pick", "Pick", "Get the best link here for what you want"),
            JevMode::Decide => ("jev-decide", "Decide", "Choose between options, or yes and no"),
        };
        theme::action(id, chosen)
            .debug_selector(move || id.into())
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(130.))
            .gap_1()
            .p_2()
            .border_1()
            .border_color(rgb(if chosen { theme::FG } else { theme::RAISED }))
            .child(div().text_sm().child(name))
            .child(div().text_xs().font_weight(gpui::FontWeight::NORMAL).text_color(rgb(theme::MUTED)).child(about))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.jev.mode = Some(mode);
                this.jev.hint = None;
                this.select_tab(SidebarTab::Jev, window, cx);
            }))
            .into_any_element()
    }

    fn render_jev_ask(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let muted = muted_line;
        let (url, _) = self.chat.browser.read(cx).location();
        let site = site_of(&url);
        let mode = self.jev_mode(cx);
        let jobs: Vec<_> = [JevMode::Find, JevMode::Check, JevMode::Pick, JevMode::Decide]
            .into_iter()
            .filter(|m| site.is_some() || *m == JevMode::Decide)
            .map(|m| self.jev_job(m, m == mode, cx))
            .collect();
        // Each is sent as it stands when tapped: the question, and for
        // Decide the answers to pick from.
        let examples: &[(&'static str, &'static str)] = match mode {
            JevMode::Find => &[("What does it cost?", ""), ("How do I contact them?", ""), ("What is this page about?", "")],
            JevMode::Check => &[],
            JevMode::Pick => &[("The contact page", ""), ("The cheapest one", ""), ("The newest one", "")],
            JevMode::Decide => &[
                ("Is a whale a fish?", ""),
                ("What's quickest to cook tonight?", "omelette, lasagna, beef stew"),
                ("Your invoice is 30 days overdue. What kind of email is this?", "urgent, can wait, junk"),
            ],
        };
        let examples = examples.iter().enumerate().map(|(i, &(question, answers))| {
            let id = format!("jev-example-{i}");
            theme::action(SharedString::from(id.clone()), false)
                .debug_selector(move || id)
                .px_2()
                .py_1()
                .text_xs()
                .child(question)
                .when(!answers.is_empty(), |d| d.child(div().text_color(rgb(theme::MUTED)).child(answers)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.jev_answers.update(cx, |i, cx| i.set_text(answers, cx));
                    this.ask_jev_typed(question.into(), cx);
                }))
        });
        let examples: Vec<_> = examples.collect();
        let field = |input: &Entity<TextInput>| {
            div().px_2().py_1().rounded_md().bg(rgb(theme::RAISED)).text_sm().child(input.clone())
        };
        let waiting = self.jev.pending.as_ref();
        let go = match mode {
            JevMode::Find => "Find it",
            JevMode::Check => "Check this page",
            JevMode::Pick => "Pick a link",
            JevMode::Decide => "Decide",
        };
        let sends = if mode == JevMode::Pick {
            "Sends this page's links and what you ask to Jev."
        } else if mode == JevMode::Decide {
            "Sends only what you type. Jev can't look things up. Name a learned site to search it."
        } else {
            "Sends this page's visible text to Jev."
        };
        let count = self.jev.exchanges.len();
        let rows: Vec<_> = (0..count).rev().map(|i| self.jev_exchange(i, &url, cx)).collect();
        let full = self.full_screen();
        let answers = div()
            .flex()
            .flex_col()
            .flex_none()
            .gap_4()
            .children(waiting.map(|p| {
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .gap_1()
                    .child(div().text_sm().text_color(rgb(theme::chat::USER)).child(p.asked.clone()))
                    .child(muted("Jev is deciding…"))
            }))
            .children(rows)
            .when(count > 0, |d| d.child(muted("Percentages show how sure Jev is. It can be wrong. Answers are cleared when you close Unibrow.")));
        let ask = div()
            .id("jev-exchanges")
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .track_scroll(&self.jev_scroll)
            .p_3()
            .when(full, |d| d.p_4())
            .gap_4()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .gap_2()
                    .child(match &site {
                        Some(site) => div().text_sm().child(format!("What should Jev do on {site}?")),
                        None => div().text_sm().child("Jev makes quick decisions"),
                    })
                    .child(div().flex().flex_wrap().gap_2().children(jobs))
                    .when(site.is_none(), |d| d.child(muted("Open a website and Jev can also find answers in it, check it, or pick a link.")))
                    .child(div().flex().child(
                        Self::small_button("jev-activity".into(), "Ask about my browsing activity", false)
                            .on_click(cx.listener(|this, _, _, cx| this.open_activity(false, cx))),
                    ))
                    .when(mode != JevMode::Check, |d| d.child(field(&self.jev_input)))
                    .when(mode == JevMode::Decide, |d| d.child(field(&self.jev_answers)))
                    .children(self.jev.hint.clone().map(|h| {
                        div().debug_selector(|| "jev-hint".into()).text_xs().text_color(rgb(theme::WARN)).child(h)
                    }))
                    .child(div().flex().child(if waiting.is_some() {
                        Self::small_button("jev-stop".into(), "Stop", true).on_click(cx.listener(|this, _, _, cx| this.stop_jev(cx)))
                    } else {
                        Self::small_button("jev-ask".into(), go, true).on_click(cx.listener(|this, _, _, cx| {
                            let text = this.jev_input.read(cx).text().to_string();
                            this.ask_jev_typed(text, cx);
                        }))
                    }))
                    .when(!examples.is_empty(), |d| {
                        d.child(muted("Or tap one to try it:")).child(div().flex().flex_wrap().gap_1().children(examples))
                    })
                    .child(muted(sends)),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.))
                            .child(div().text_sm().child("Let your LLM chats ask Jev"))
                            .child(muted("Jev reads pages for them and returns just the answers, which saves tokens. Sends those pages' text to TypeSafe, which runs Jev. Asks you first for mail, banking, health, accounts and pages you're signed in to.")),
                    )
                    .child({
                        let on = self.agents_ask_jev();
                        Self::small_button("jev-agents".into(), if on { "● On" } else { "Off" }, on)
                            .on_click(cx.listener(move |this, _, _, cx| this.set_agents_ask_jev(!on, cx)))
                    }),
            );
        if full {
            // A new answer opens at its top.
            let key = count * 2 + usize::from(waiting.is_some());
            let empty = count == 0 && waiting.is_none();
            let answers = answers.when(empty, |d| d.child(muted("Jev's answers show up here.")));
            return full_screen::panes("jev", key, ask, answers).into_any_element();
        }
        ask.when(count > 0 || waiting.is_some(), |d| d.child(answers)).into_any_element()
    }

    /// A question and its answer, with what can be done next.
    fn jev_exchange(&self, i: usize, url: &str, cx: &mut Context<Self>) -> gpui::AnyElement {
        let e = &self.jev.exchanges[i];
        let picks = e.picks.iter().enumerate().map(|(n, pick)| {
            let id = format!("jev-open-{i}-{n}");
            let url = pick.url.clone();
            theme::action(SharedString::from(id.clone()), n == 0)
                .debug_selector(move || id)
                .flex()
                .gap_2()
                .p_2()
                .text_sm()
                .child(div().flex_1().min_w(px(0.)).child(pick.name.clone()))
                .child(div().flex_none().font_family(theme::MONO).text_xs().text_color(rgb(theme::MUTED)).child(format!("{}%", pick.sure)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.chat.browser.update(cx, |b, cx| b.open_in_new_tab(&url, cx));
                }))
        });
        let picks: Vec<_> = picks.collect();
        let show = e.find.as_ref().filter(|(page, _)| page == url).map(|(_, words)| {
            let words = words.clone();
            Self::small_button(format!("jev-show-{i}").into(), "Show on page", false).on_click(cx.listener(move |this, _, _, cx| {
                this.chat.browser.update(cx, |b, cx| b.show_text(&words, cx));
            }))
        });
        let llm = (!e.answered || e.summary).then(|| {
            let asked = e.asked.clone();
            Self::small_button(format!("jev-to-llm-{i}").into(), if e.summary { "Get a written summary in an LLM chat" } else { "Take it to an LLM chat" }, false).on_click(cx.listener(
                move |this, _, window, cx| {
                    this.input.update(cx, |input, cx| input.set_text(&asked, cx));
                    this.select_tab(SidebarTab::Chat, window, cx);
                },
            ))
        });
        div()
            .flex()
            .flex_col()
            .flex_none()
            .gap_1()
            .child(div().text_sm().text_color(rgb(theme::chat::USER)).child(e.asked.clone()))
            .when(!e.answer.is_empty(), |d| {
                d.child(
                    div()
                        .debug_selector(move || format!("jev-answer-{i}"))
                        .p_2()
                        .rounded_md()
                        .bg(rgb(theme::RAISED))
                        .text_sm()
                        .text_color(rgb(if e.answered { theme::FG } else { theme::WARN }))
                        .children(e.answer.lines().map(|l| div().child(l.to_string()))),
                )
            })
            .when(!picks.is_empty(), |d| d.child(muted_line("Tap to open in a new tab:")).children(picks))
            .when(!e.note.is_empty(), |d| {
                d.child(div().font_family(theme::MONO).text_xs().text_color(rgb(theme::MUTED)).child(e.note.clone()))
            })
            .child(div().flex().gap_1().children(show).children(llm))
            .into_any_element()
    }
}

fn muted_line(text: &'static str) -> gpui::Div {
    div().text_xs().text_color(rgb(theme::MUTED)).child(text)
}
