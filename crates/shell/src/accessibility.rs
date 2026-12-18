//! The native shell is drawn by GPUI. Publish a parallel AT-SPI tree for
//! its primary controls, without exposing chat drafts, passwords or page text.
use super::*;
use accesskit::{Action, ActionRequest, Live, Node, NodeId, Role, Tree, TreeId, TreeUpdate};

const ROOT: NodeId = NodeId(1);
const ADDRESS: NodeId = NodeId(2);
const CHAT: NodeId = NodeId(3);
const PAGE: NodeId = NodeId(4);
const STOP: NodeId = NodeId(5);
const TAKE: NodeId = NodeId(6);
const STATUS: NodeId = NodeId(7);

struct Initial(Arc<Mutex<TreeUpdate>>);
impl accesskit::ActivationHandler for Initial {
    fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
        Some(self.0.lock().unwrap().clone())
    }
}
struct Commands(async_channel::Sender<ActionRequest>);
impl accesskit::ActionHandler for Commands {
    fn do_action(&mut self, request: ActionRequest) {
        let _ = self.0.try_send(request);
    }
}
struct Inactive;
impl accesskit::DeactivationHandler for Inactive {
    fn deactivate_accessibility(&mut self) {}
}

pub(super) struct Access {
    adapter: accesskit_unix::Adapter,
    tree: Arc<Mutex<TreeUpdate>>,
    handle: FocusHandle,
    previous: Option<FocusHandle>,
    current: Option<String>,
    generation: u64,
    approve: bool,
    pub(super) large: bool,
}

fn node(role: Role, label: &str) -> Node {
    let mut n = Node::new(role);
    n.set_label(label);
    if role == Role::Button {
        n.add_action(Action::Click);
    }
    if matches!(
        role,
        Role::Button | Role::TextInput | Role::WebView | Role::PasswordInput
    ) {
        n.add_action(Action::Focus);
    }
    n
}

fn tree(mut children: Vec<(NodeId, Node)>, focus: NodeId) -> TreeUpdate {
    let mut root = node(Role::Window, "Agent Unibrow");
    root.set_children(children.iter().map(|(id, _)| *id).collect::<Vec<_>>());
    children.insert(0, (ROOT, root));
    TreeUpdate {
        tree: Some(Tree::new(ROOT)),
        tree_id: TreeId::ROOT,
        nodes: children,
        focus,
    }
}

impl Access {
    pub(super) fn new(window: &Window, cx: &mut Context<Shell>) -> Self {
        let tree = Arc::new(Mutex::new(tree(Vec::new(), ROOT)));
        let (tx, rx) = async_channel::bounded(32);
        let adapter = accesskit_unix::Adapter::new(Initial(tree.clone()), Commands(tx), Inactive);
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            while let Ok(request) = rx.recv().await {
                if cx
                    .update_window(handle, |_, window, cx| {
                        let _ = this.update(cx, |s, cx| s.access_action(request, window, cx));
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        Self {
            adapter,
            tree,
            handle: cx.focus_handle(),
            previous: None,
            current: None,
            generation: 100,
            approve: false,
            large: false,
        }
    }
}

impl Shell {
    fn focus_part(&mut self, id: NodeId, window: &mut Window, cx: &mut Context<Self>) {
        if id == CHAT {
            if self.popped_out {
                self.browser.update(cx, |b, cx| b.show_sidebar_tab(cx));
            }
            self.show_tab(SidebarTab::Chat, window, cx);
        } else {
            self.browser.update(cx, |b, cx| {
                b.show_page(cx);
                if id == ADDRESS {
                    b.focus_address(window, cx)
                } else {
                    window.focus(&b.focus_handle(cx))
                }
            });
        }
        cx.notify();
    }

    fn access_action(&mut self, request: ActionRequest, window: &mut Window, cx: &mut Context<Self>) {
        let id = request.target_node;
        if !matches!(request.action, Action::Click | Action::Focus) {
            return;
        }
        match id {
            ADDRESS | CHAT | PAGE => self.focus_part(id, window, cx),
            STOP if request.action == Action::Click => self.stop_agent("Stopped.", cx),
            TAKE if request.action == Action::Click => self.browser.update(cx, |b, cx| b.take_over(window, cx)),
            _ if id == NodeId(self.access.generation + 1) || id == NodeId(self.access.generation + 2) => {
                // A stale button can never answer a later prompt.
                if self.approvals.first().map(|a| &a.id) != self.access.current.as_ref() {
                    return;
                }
                if self.access.previous.is_none() {
                    self.review_focus(window, cx);
                }
                self.access.approve = id == NodeId(self.access.generation + 2);
                if request.action == Action::Click {
                    self.review_choose(window, cx);
                }
                cx.notify();
            }
            _ => {}
        }
    }

    fn end_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(prior) = self.access.previous.take() {
            if self.access.handle.is_focused(window) {
                window.focus(&prior);
            }
        }
        self.access.approve = false;
        cx.notify();
    }

    pub(super) fn review_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.access.previous.is_some() {
            self.end_review(window, cx);
        } else if !self.approvals.is_empty() {
            self.access.previous = Some(window.focused(cx).unwrap_or_else(|| self.focus_handle.clone()));
            self.access.approve = false;
            window.focus(&self.access.handle);
            cx.notify();
        } else {
            let next = if self.browser.read(cx).address_focused(window, cx) {
                PAGE
            } else if self.browser.focus_handle(cx).is_focused(window) {
                CHAT
            } else {
                ADDRESS
            };
            self.focus_part(next, window, cx);
        }
    }

    pub(super) fn review_choose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.access.handle.is_focused(window)
            || self.approvals.first().map(|a| &a.id) != self.access.current.as_ref()
        {
            return;
        }
        if let Some(id) = self.access.current.clone() {
            let answer = if self.access.approve {
                Approval::Approve
            } else {
                Approval::Deny
            };
            self.end_review(window, cx);
            self.resolve(&id, answer, cx);
        }
    }

    pub(super) fn toggle_large(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.access.large = !self.access.large;
        window.refresh();
        cx.notify();
    }

    pub(super) fn update_access(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.approvals.first().map(|a| a.id.clone());
        if id != self.access.current {
            self.end_review(window, cx);
            self.access.current = id;
            self.access.generation += 3;
        }
        let mut children = vec![
            (ADDRESS, node(Role::TextInput, "Address or search, Control L")),
            (PAGE, node(Role::WebView, "Web page")),
            (
                CHAT,
                if self.needs_key {
                    node(Role::PasswordInput, "API key")
                } else {
                    node(Role::TextInput, "Chat message, Alt 1")
                },
            ),
        ];
        let mut focus = if self.input.focus_handle(cx).is_focused(window) {
            CHAT
        } else if self.browser.read(cx).address_focused(window, cx) {
            ADDRESS
        } else if self.browser.focus_handle(cx).is_focused(window) {
            PAGE
        } else {
            ROOT
        };
        if self.busy {
            children.push((STATUS, node(Role::Status, &self.status)));
            children.push((STOP, node(Role::Button, "Stop, Escape")));
            if self.subq_task.is_none() {
                children.push((TAKE, node(Role::Button, "Take over, Alt T")));
            }
        }
        if let Some(a) = self.approvals.first() {
            let announcement = router::privacy::redact(&format!(
                "Approval required. {}. {}. F6 to review. Deny or approve once.",
                a.reason, a.description
            ));
            let mut alert = node(Role::Alert, &announcement);
            alert.set_live(Live::Assertive);
            let base = self.access.generation;
            children.push((NodeId(base), alert));
            children.push((NodeId(base + 1), node(Role::Button, &format!("Deny. {announcement}"))));
            children.push((NodeId(base + 2), node(Role::Button, "Approve once")));
            if self.access.handle.is_focused(window) {
                focus = NodeId(base + 1 + u64::from(self.access.approve));
            }
        }
        let update = tree(children, focus);
        let mut latest = self.access.tree.lock().unwrap();
        if *latest != update {
            *latest = update.clone();
            drop(latest);
            self.access.adapter.update_if_active(|| update);
        }
        self.access.adapter.update_window_focus_state(window.is_window_active());
    }

    pub(super) fn review_panel(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        self.access.previous.as_ref()?;
        let a = self.approvals.first()?;
        let choice = |label: &'static str, approve: bool| {
            let selected = self.access.approve == approve;
            div()
                .id(label)
                .px_3()
                .py_1()
                .rounded_md()
                .border_2()
                .border_color(rgb(0xffffff))
                .bg(rgb(if selected { 0xffffff } else { 0 }))
                .text_color(rgb(if selected { 0 } else { 0xffffff }))
                .cursor_pointer()
                .child(label)
                .on_click(cx.listener(move |s, _, window, cx| {
                    s.access.approve = approve;
                    window.focus(&s.access.handle);
                    s.review_choose(window, cx)
                }))
        };
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .bg(rgb(0))
                .text_color(rgb(0xffffff))
                .text_size(px(if self.access.large { 32. } else { 16. }))
                .track_focus(&self.access.handle)
                .key_context("ApprovalReview")
                .on_action(cx.listener(|s, _: &ReviewNext, _, cx| {
                    s.access.approve = !s.access.approve;
                    cx.notify();
                }))
                .on_action(cx.listener(|s, _: &ReviewChoose, w, cx| s.review_choose(w, cx)))
                .child(
                    div()
                        .id("review-evidence")
                        .max_h(px(220.))
                        .overflow_y_scroll()
                        .child(format!("{}\n{}", a.reason, a.description)),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(choice("Deny", false))
                        .child(choice("Approve once", true))
                        .child(
                            div()
                                .text_sm()
                                .child("Tab to switch · Enter to choose · F6 to return · F8 for 200%"),
                        ),
                ),
        )
    }
}
