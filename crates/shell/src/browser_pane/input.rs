//! The user's mouse, wheel and keyboard, passed on to the page.

use super::*;

impl BrowserPane {
    pub(super) fn on_mouse_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.meter.last_input = Some(Instant::now());
        window.focus(&self.page_focus);
        // In split view, a click in another pane focuses it first.
        let Some((i, x, y)) = self.hit(ev.position) else { return };
        self.user_took_over(Some(i), cx);
        if i != self.active {
            self.activate(i, cx);
        }
        let Some(v) = self.view() else { return };
        v.set_focus(true);
        let Some(button) = map_button(ev.button) else { return };
        self.pressed = self.tabs.get(self.active).map(|t| t.id);
        if button == rail_browser::MouseButton::Left {
            self.user_may_sign_in(Some((x, y)), cx);
        }
        let v = &self.tabs[self.active].view;
        if self.can_observe() && button == rail_browser::MouseButton::Left { v.manual_input(None); }
        v.mouse_button(x, y, button, false, ev.click_count, mods(&ev.modifiers));
        if button == rail_browser::MouseButton::Right {
            self.user_right_click = Some((Instant::now(), x, y));
        }
    }

    pub(super) fn on_mouse_up(&mut self, ev: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        // The release goes to the tab the button went down in.
        // GPUI also calls this for releases outside the page (including
        // clicks in the sidebar). Only finish presses that started here.
        let Some(i) = self.pressed.take().and_then(|id| self.index_of(id)) else { return };
        let Some(button) = map_button(ev.button) else { return };
        let (x, y) = self.local_in(i, ev.position);
        self.tabs[i].view.mouse_button(x, y, button, true, ev.click_count, mods(&ev.modifiers));
    }

    pub(super) fn on_mouse_move(&mut self, ev: &MouseMoveEvent, _: &mut Window, _: &mut Context<Self>) {
        self.meter.last_input = Some(Instant::now());
        // A drag stays with its tab; otherwise the tab under the pointer.
        let dragging = self.pressed.filter(|_| ev.pressed_button.is_some()).and_then(|id| self.index_of(id));
        let (i, x, y) = match dragging {
            Some(i) => {
                let (x, y) = self.local_in(i, ev.position);
                (i, x, y)
            }
            None => match self.hit(ev.position) {
                Some(hit) => hit,
                None => return,
            },
        };
        self.tabs[i].view.mouse_move(x, y, mods(&ev.modifiers));
    }

    pub(super) fn on_scroll(&mut self, ev: &ScrollWheelEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.meter.last_input = Some(Instant::now());
        self.close_menu(cx);
        let (dx, dy) = match ev.delta {
            ScrollDelta::Pixels(p) => (f32::from(p.x), f32::from(p.y)),
            ScrollDelta::Lines(l) => (l.x * PIXELS_PER_LINE, l.y * PIXELS_PER_LINE),
        };
        // Ctrl+wheel zooms, a step per notch (or per notch's worth of
        // touchpad travel), like Chrome.
        if ev.modifiers.control {
            self.zoom_wheel += dy;
            if self.zoom_wheel.abs() >= PIXELS_PER_LINE {
                let dir = if self.zoom_wheel > 0.0 { 1 } else { -1 };
                self.zoom_wheel = 0.0;
                self.zoom(dir, cx);
            }
            return;
        }
        let Some((i, x, y)) = self.hit(ev.position) else { return };
        self.tabs[i].view.wheel(x, y, dx, dy, mods(&ev.modifiers));
    }

    pub(super) fn on_key_down(&mut self, ev: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.meter.last_input = Some(Instant::now());
        if self.tab_menu.take().is_some() {
            cx.notify();
            if ev.keystroke.key == "escape" {
                cx.stop_propagation();
                return;
            }
        }
        #[cfg(debug_assertions)]
        self.resize_guard.input();
        self.user_took_over(None, cx);
        if self.menu.is_some() {
            self.close_menu(cx);
            if ev.keystroke.key == "escape" {
                cx.stop_propagation();
                return;
            }
        }
        let Some(v) = self.view() else { return };
        let k = &ev.keystroke;
        // Off-screen pages don't leave fullscreen on Escape by themselves
        // (in Chrome the browser window does it), so the pane does.
        if k.key == "escape" && v.is_fullscreen() {
            v.exit_fullscreen();
            cx.stop_propagation();
            return;
        }
        if std::env::var_os("UNIBROW_DEBUG_KEYS").is_some() {
            eprintln!("page key down: key={:?} char={:?} mods={:?}", k.key, k.key_char, k.modifiers);
        }
        if self.preedit != 0 && k.key_char.is_some() {
            return; // GPUI commits through EntityInputHandler after key dispatch.
        }
        if k.key == "enter" {
            if self.can_observe() {
                v.manual_input(None);
            }
            self.user_may_sign_in(None, cx);
        }
        let Some(v) = self.view() else { return };
        let handled = v.key(&KeyInput {
            layout: cx.keyboard_layout().name(),
            key: &k.key,
            text: k.key_char.as_deref(),
            modifiers: mods(&k.modifiers),
            down: true,
        });
        if handled {
            cx.stop_propagation();
        }
    }

    pub(super) fn on_key_up(&mut self, ev: &KeyUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(v) = self.view() else { return };
        let k = &ev.keystroke;
        if v.key(&KeyInput { layout: cx.keyboard_layout().name(), key: &k.key, text: None, modifiers: mods(&k.modifiers), down: false }) {
            cx.stop_propagation();
        }
    }
}
