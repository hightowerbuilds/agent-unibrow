//! A local, version-bound editor. Saving never executes a route.
use super::*;
use browsing::sitemap::Playbook;

pub(super) struct Repair {
    route: Playbook,
    index: usize,
    name: Option<Entity<TextInput>>,
    target: Entity<TextInput>,
    error: Option<String>,
}

impl Shell {
    pub(super) fn route_step(&self, p: &Playbook, index: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let step = &p.steps[index];
        let lined = |t: String| div().text_xs().text_color(rgb(theme::MUTED)).child(t);
        let title = format!("{}. {}", index + 1, step.describe());
        let from = if step.from.is_empty() { "Start" } else { &step.from };
        let route = format!("{from} → {}", if step.to.is_empty() { "same page" } else { &step.to });
        let mut row = div()
            .flex()
            .flex_col()
            .gap_1()
            .py_1()
            .child(div().text_xs().text_color(rgb(theme::FG)).child(title))
            .child(lined(route));
        let id = p.id;
        if let Some(edit) = self
            .repair
            .as_ref()
            .filter(|r| r.route.id == id && r.index == index && r.route.version == p.version)
        {
            if let Some(name) = &edit.name {
                row = row.child(lined("Exact control name".into())).child(name.clone());
            }
            row = row
                .child(lined(if step.action == "open" {
                    "New starting address".into()
                } else {
                    "Expected address after this step (optional)".into()
                }))
                .child(edit.target.clone())
                .children(
                    edit.error
                        .clone()
                        .map(|e| div().text_xs().text_color(rgb(theme::WARN)).child(e)),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            Self::small_button("save-repair".into(), "Save new version", true).on_click(cx.listener(
                                |s, _, _, cx| {
                                    if s.chat.busy {
                                        s.notice("Wait for the current request to finish.".into());
                                        return;
                                    }
                                    let Some(edit) = s.repair.as_mut() else { return };
                                    let label = edit.name.as_ref().map(|n| n.read(cx).text()).unwrap_or_default();
                                    match s.store.repair_step(
                                        &edit.route,
                                        edit.index,
                                        label,
                                        edit.target.read(cx).text(),
                                    ) {
                                        Ok(version) => {
                                            s.chat.trace.push(
                                                Kind::Info,
                                                format!(
                                                    "Repaired step {} of {} on {} · v{version}",
                                                    edit.index + 1,
                                                    edit.route.name,
                                                    edit.route.site
                                                ),
                                                None,
                                            );
                                            s.repair = None;
                                            s.publish_home(cx);
                                        }
                                        Err(e) => edit.error = Some(e),
                                    }
                                    cx.notify();
                                },
                            )),
                        )
                        .child(
                            Self::small_button("cancel-repair".into(), "Cancel", false).on_click(cx.listener(
                                |s, _, _, cx| {
                                    s.repair = None;
                                    cx.notify();
                                },
                            )),
                        ),
                );
        } else {
            let pb = p.clone();
            row = row.child(
                Self::small_button(format!("repair-{id}-{index}").into(), "Repair step", false).on_click(cx.listener(
                    move |s, _, window, cx| {
                        let target = cx.new(|cx| TextInput::new("Same-site URL or path", cx));
                        let name = pb.steps[index].target.as_ref().filter(|t| !t.matches_params).map(|t| {
                            cx.new(|cx| {
                                let mut n = TextInput::new("Accessible name", cx);
                                n.set_text_selected(&t.name, cx);
                                n
                            })
                        });
                        window.focus(&name.as_ref().unwrap_or(&target).focus_handle(cx));
                        s.repair = Some(Repair {
                            route: pb.clone(),
                            index,
                            name,
                            target,
                            error: None,
                        });
                        cx.notify();
                    },
                )),
            );
        }
        row
    }
}
