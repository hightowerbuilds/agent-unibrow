//! One foreground navigation. Only native input in the shell can arm it.
//! CEF's user_gesture on its own also includes synthetic input from tools.
use super::WebView;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(crate) enum Manual {
    #[default]
    Idle,
    Input(Instant, Option<url::Url>),
    Loading,
    Finished,
}
impl Manual {
    pub fn begin(&mut self, address: &str, gesture: bool, redirect: bool) {
        if redirect && matches!(self, Self::Loading) {
            return;
        }
        if let Self::Input(when, target) = std::mem::take(self)
            && !redirect
            && when.elapsed() < Duration::from_secs(2)
            && match target {
                Some(expected) => url::Url::parse(address).is_ok_and(|u| u == expected),
                None => gesture,
            }
        {
            *self = Self::Loading;
        }
    }

    pub fn end(&mut self, status: i32) {
        if matches!(std::mem::take(self), Self::Loading) && (200..300).contains(&status) && status != 204 {
            *self = Self::Finished;
        }
    }
}

impl WebView {
    pub fn manual_input(&self, address: Option<&str>) {
        let target = match address.map(url::Url::parse).transpose() {
            Ok(target) => target,
            Err(_) => return self.cancel_manual(),
        };
        self.state.borrow_mut().manual = Manual::Input(Instant::now(), target);
    }

    pub fn cancel_manual(&self) {
        self.state.borrow_mut().manual = Manual::Idle;
    }

    pub fn take_manual_load(&self) -> bool {
        let mut s = self.state.borrow_mut();
        match &s.manual {
            Manual::Finished => {
                s.manual = Manual::Idle;
                s.crashed.is_none() && s.load_error.is_none()
            }
            Manual::Input(at, _) if at.elapsed() >= Duration::from_secs(2) => {
                s.manual = Manual::Idle;
                false
            }
            _ => false,
        }
    }
}

#[test]
fn only_successful_loads_after_native_input_count() {
    let site = "https://rei.com/";
    let typed = || Manual::Input(Instant::now(), Some(url::Url::parse(site).unwrap()));
    for (mut state, gesture, status, expected) in [
        (Manual::Idle, true, 200, false),
        (Manual::Input(Instant::now(), None), false, 200, false),
        (Manual::Input(Instant::now(), None), true, 200, true),
        (typed(), false, 200, true),
        (typed(), false, 404, false),
        (
            Manual::Input(Instant::now() - Duration::from_secs(3), None),
            true,
            200,
            false,
        ),
    ] {
        state.begin(site, gesture, false);
        state.begin("https://www.rei.com/", false, true);
        state.end(status);
        assert_eq!(matches!(state, Manual::Finished), expected);
    }
    let mut nav = typed();
    nav.begin(site, false, false);
    nav.begin("https://other.example/", true, false);
    nav.end(200);
    assert!(matches!(nav, Manual::Idle));
}
