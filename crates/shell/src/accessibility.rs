//! The native shell is drawn by GPUI. Publish a parallel AT-SPI tree for
//! its primary controls, without exposing chat drafts, passwords or page text.
use super::*;

use accesskit::{Action, ActionRequest, Live, Node, NodeId, Role, Tree, TreeId, TreeUpdate};

mod approval;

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
    pub(super) details: ScrollHandle,
    image_handle: FocusHandle,
    image_prior: Option<FocusHandle>,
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
    let mut root = node(Role::Window, "Agent-Unibrow");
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
            details: ScrollHandle::new(),
            image_handle: cx.focus_handle(),
            image_prior: None,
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
            if self.sidebar.popped_out {
                self.chat.browser.update(cx, |b, cx| b.show_sidebar_tab(cx));
            }
            self.show_tab(SidebarTab::Chat, window, cx);
        } else {
            self.chat.browser.update(cx, |b, cx| {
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
        if self.access.image_prior.is_some() {
            if id == NodeId(self.access.generation + 3) && request.action == Action::Click {
                self.close_evidence(window, cx);
            }
            return;
        }
        match id {
            ADDRESS | CHAT | PAGE => self.focus_part(id, window, cx),
            STOP if request.action == Action::Click => self.stop_agent("Stopped.", cx),
            TAKE if request.action == Action::Click => self.chat.browser.update(cx, |b, cx| b.take_over(window, cx)),
            _ if id == NodeId(self.access.generation + 1) || id == NodeId(self.access.generation + 2) => {
                // A stale button can never answer a later prompt.
                if self.chat.approvals.first().map(|a| &a.id) != self.access.current.as_ref() {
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
        if let Some(prior) = self.access.previous.take() && self.access.handle.is_focused(window) {
            window.focus(&prior);
        }
        self.access.approve = false;
        cx.notify();
    }

    pub(super) fn review_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.access.previous.is_some() {
            self.end_review(window, cx);
        } else if !self.chat.approvals.is_empty() {
            self.access.previous = Some(window.focused(cx).unwrap_or_else(|| self.focus_handle.clone()));
            self.access.approve = false;
            self.focus_part(CHAT, window, cx);
            window.focus(&self.access.handle);
            cx.notify();
        } else {
            let next = if self.chat.browser.read(cx).address_focused(window, cx) {
                PAGE
            } else if self.chat.browser.focus_handle(cx).is_focused(window) {
                CHAT
            } else {
                ADDRESS
            };
            self.focus_part(next, window, cx);
        }
    }

    pub(super) fn review_choose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.access.handle.is_focused(window)
            || self.chat.approvals.first().map(|a| &a.id) != self.access.current.as_ref()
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
        let id = self.chat.approvals.first().map(|a| a.id.clone());
        if id != self.access.current {
            self.close_evidence(window, cx);
            self.end_review(window, cx);
            self.access.current = id;
            self.access.details = ScrollHandle::new();
            self.access.generation += 4;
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
        } else if self.chat.browser.read(cx).address_focused(window, cx) {
            ADDRESS
        } else if self.chat.browser.focus_handle(cx).is_focused(window) {
            PAGE
        } else {
            ROOT
        };
        if self.chat.busy {
            children.push((STATUS, node(Role::Status, &self.chat.status)));
            children.push((STOP, node(Role::Button, "Stop, Escape")));
            children.push((TAKE, node(Role::Button, "Take over, Alt T")));
        }
        if let Some(a) = self.chat.approvals.first() {
            let (asks, no, yes) = if a.is_jev() {
                ("Jev, private page. Send it to Jev?", "Keep private", "Send to Jev once")
            } else {
                ("Approval required.", "Deny", "Approve once")
            };
            let announcement =
                router::privacy::redact(&format!("{asks} {}. {}. F6 to review. {no} or {}.", a.reason, a.description, yes.to_lowercase()));
            let mut alert = node(Role::Alert, &announcement);
            alert.set_live(Live::Assertive);
            let base = self.access.generation;
            children.push((NodeId(base), alert));
            children.push((NodeId(base + 1), node(Role::Button, &format!("{no}. {announcement}"))));
            children.push((NodeId(base + 2), node(Role::Button, yes)));
            if self.access.handle.is_focused(window) {
                focus = NodeId(base + 1 + u64::from(self.access.approve));
            }
        }
        if self.access.image_prior.is_some() {
            focus = NodeId(self.access.generation + 3);
            children = vec![(focus, node(Role::Button, "Close permission preview, Escape"))];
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
}
