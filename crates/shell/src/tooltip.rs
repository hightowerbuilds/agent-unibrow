//! Names for icon-only buttons. Pointing at one shows what it does, and so
//! does reaching it with Tab; the name goes when the pointer or the focus
//! leaves. Names are built when the button is drawn, so they say what the
//! button would do now ("Reload" while idle, "Stop loading" while loading).

use std::{cell::RefCell, collections::HashMap};

use gpui::{
    AnyElement, App, AppContext, Bounds, Context, Div, Element, ElementId, FocusHandle, GlobalElementId,
    InspectorElementId, InteractiveElement, IntoElement, LayoutId, MouseButton, ParentElement, Pixels, Render,
    SharedString, Stateful, StatefulInteractiveElement, Styled, Window, actions, anchored, deferred, div, px, rgb,
};

use crate::theme;

actions!(tooltip, [FocusNext, FocusPrev]);

/// Where Tab moves between buttons: the app's own controls, never the web
/// page, which keeps Tab for itself.
pub(crate) const CONTEXT: &str = "Controls";

/// What the tests look for: the name under the pointer, and the name of the
/// focused button.
pub(crate) const HOVER_NAME: &str = "icon-name-hover";
pub(crate) const FOCUS_NAME: &str = "icon-name-focus";

pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        gpui::KeyBinding::new("tab", FocusNext, Some(CONTEXT)),
        gpui::KeyBinding::new("shift-tab", FocusPrev, Some(CONTEXT)),
    ]);
}

// How many times a name has been drawn under the pointer, and under a
// focused button. GPUI's test window keeps the bounds of elements that
// are gone, so tests tell "shown" from "hidden" by whether a redraw draws
// the name again.
#[cfg(test)]
thread_local! {
    static DRAWN: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}

#[cfg(test)]
pub(crate) fn drawn() -> (usize, usize) {
    DRAWN.get()
}

/// The icon-only buttons of one view, each with its place in the Tab order.
#[derive(Default)]
pub(crate) struct IconButtons {
    focus: RefCell<HashMap<ElementId, FocusHandle>>,
}

impl IconButtons {
    /// A button named `name`. The caller adds its icon, style and click.
    pub(crate) fn button(&self, id: impl Into<ElementId>, name: impl Into<SharedString>, cx: &mut App) -> Stateful<Div> {
        let (id, name) = (id.into(), name.into());
        let focus = {
            let mut known = self.focus.borrow_mut();
            // Closed tabs and chats leave theirs behind.
            if known.len() >= 512 && !known.contains_key(&id) {
                known.clear();
            }
            known.entry(id.clone()).or_insert_with(|| cx.focus_handle().tab_index(0).tab_stop(true)).clone()
        };
        div()
            .id(id)
            .debug_selector(|| format!("icon:{name}"))
            .track_focus(&focus)
            .focus(|s| s.bg(rgb(theme::RULE)))
            // A click acts without taking the keyboard from the page or the
            // chat box; Tab is how focus gets here.
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .tooltip({
                let name = name.clone();
                move |_, cx| cx.new(|_| HoverName(name.clone())).into()
            })
            .child(FocusName { focus, name, shown: None })
    }

    #[cfg(test)]
    pub(crate) fn focus_handle(&self, id: impl Into<ElementId>) -> Option<FocusHandle> {
        self.focus.borrow().get(&id.into()).cloned()
    }
}

fn name_box(name: SharedString, selector: &'static str) -> Div {
    div()
        .debug_selector(|| selector.to_string())
        .px_2()
        .py_1()
        .rounded_md()
        .bg(rgb(theme::RAISED))
        .border_1()
        .border_color(rgb(theme::RULE))
        .shadow_md()
        .text_xs()
        .text_color(rgb(theme::FG))
        .whitespace_nowrap()
        .child(name)
}

/// The name under the pointer (GPUI shows and hides it).
struct HoverName(SharedString);

impl Render for HoverName {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        DRAWN.set((DRAWN.get().0 + 1, DRAWN.get().1));
        // GPUI puts the view's corner at the pointer: stand clear of the cursor.
        div().pl_2().pt_4().child(name_box(self.0.clone(), HOVER_NAME))
    }
}

/// The name under a button while the keyboard focus is on it. An element
/// of its own, so only the focused button pays for a label.
struct FocusName {
    focus: FocusHandle,
    name: SharedString,
    shown: Option<AnyElement>,
}

impl IntoElement for FocusName {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for FocusName {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        // Out of the button's own layout either way.
        let holder = div().absolute().top_full().left_0();
        let mut shown = if self.focus.is_focused(window) {
            #[cfg(test)]
            DRAWN.set((DRAWN.get().0, DRAWN.get().1 + 1));
            let name = name_box(self.name.clone(), FOCUS_NAME);
            holder
                .pt_1()
                .child(deferred(anchored().snap_to_window_with_margin(px(4.)).child(name)).with_priority(1))
                .into_any_element()
        } else {
            holder.into_any_element()
        };
        let layout = shown.request_layout(window, cx);
        self.shown = Some(shown);
        (layout, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(shown) = self.shown.as_mut() {
            shown.prepaint(window, cx);
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(shown) = self.shown.as_mut() {
            shown.paint(window, cx);
        }
    }
}
