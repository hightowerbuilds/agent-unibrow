//! Human print requests only. Render once into a private folder. Run GTK
//! outside the GPUI event loop and never retry an ambiguous print job.
use super::*;
use std::process::Command;

impl BrowserPane {
    pub(crate) fn print_page(&mut self, index: Option<usize>, cx: &mut Context<Self>) {
        let index = index.unwrap_or(self.active);
        if self.printing || self.sidebar_tab_shown() || index >= self.tabs.len() {
            return;
        }
        let Ok(dir) = tempfile::Builder::new().prefix("unibrow-print-").tempdir() else {
            self.notice = Some(("Couldn't create a private print folder.".into(), Instant::now()));
            cx.notify();
            return;
        };
        self.printing = true;
        self.notice = Some(("Preparing page for printing…".into(), Instant::now()));
        cx.notify();
        let path = dir.path().join("page.pdf");
        let rx = self.tabs[index].view.save_pdf(&path.to_string_lossy());
        cx.spawn(async move |this, cx| {
            let text = if rx.await.unwrap_or(false) {
                cx.background_executor()
                    .spawn(async move {
                        let status = Command::new("python3")
                            .args(["-I", "-c", include_str!("print_dialog.py")])
                            .arg(path)
                            .status();
                        drop(dir);
                        match status.ok().and_then(|s| s.code()) {
                            Some(0) => "Print job submitted.".to_string(),
                            Some(2) => "Print cancelled.".into(),
                            _ => "Print failed. Check GTK 3, Python GI, Cairo and Poppler, or use Save page as PDF."
                                .into(),
                        }
                    })
                    .await
            } else {
                "Couldn't prepare a PDF. No print job submitted.".into()
            };
            let _ = this.update(cx, |pane, cx| {
                pane.printing = false;
                debug(|| text.clone());
                pane.notice = Some((text, Instant::now()));
                cx.notify();
            });
        })
        .detach();
    }
}
