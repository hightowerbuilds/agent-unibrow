//! The debug launcher's private stdin pipe. No network listener or eval hooks.
use super::*;
use std::io::BufRead;

pub(super) fn enabled() -> bool {
    experiment() && std::env::var("UNIBROW_DEV").as_deref() == Ok("1")
}

pub(super) fn listen(window: &mut Window, cx: &mut Context<Shell>) {
    if !enabled() {
        return;
    }
    window.set_window_title("Agent-Unibrow · Development");
    let handle = window.window_handle();
    let (tx, rx) = async_channel::bounded(1);
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if line == "reload" {
                let _ = tx.try_send(());
            }
        }
    });
    cx.spawn(async move |this, cx| {
        while rx.recv().await.is_ok() {
            let _ = this.update(cx, |shell, cx| {
                for pane in std::iter::once(&shell.chat.browser).chain(shell.background.values().map(|c| &c.browser)) {
                    pane.read(cx).reload_dev_pages();
                }
            });
        }
        // The launcher closes the pipe only after a successful build or on exit.
        let _ = this.update(cx, |s, cx| s.prepare_exit(cx));
        let _ = cx.update_window(handle, |_, window, _| window.remove_window());
    })
    .detach();
}
