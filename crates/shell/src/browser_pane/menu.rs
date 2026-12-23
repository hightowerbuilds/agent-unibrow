//! The page's right-click menu: showing it and doing what was chosen.

use super::*;

impl BrowserPane {
    pub(super) fn close_menu(&mut self, cx: &mut Context<Self>) {
        if let Some(m) = self.menu.take() {
            if let Some(t) = self.tabs.iter().find(|t| t.id == m.tab_id) {
                t.view.close_context_menu();
            }
            cx.notify();
        }
    }

    pub(super) fn run_menu(&mut self, cmd: MenuCmd, cx: &mut Context<Self>) {
        let Some(m) = self.menu.take() else { return };
        let Some(i) = self.index_of(m.tab_id) else { return };
        let (view, chrome) = (&self.tabs[i].view, self.tabs[i].chrome.clone());
        view.close_context_menu();
        debug(|| format!("menu command {cmd:?}"));
        let info = m.info;
        match cmd {
            MenuCmd::Back => view.go_back(),
            MenuCmd::Forward => view.go_forward(),
            MenuCmd::Reload => view.reload(),
            MenuCmd::PinToHome => {
                let msg = if self.store.pin(&chrome.url, &chrome.title) {
                    self.refresh_home();
                    cx.emit(BrowsingChanged);
                    "Pinned to home".to_string()
                } else {
                    format!("Already pinned or the {} home pins are full", browsing::home_pins::MAX_PINS)
                };
                self.notice = Some((msg, Instant::now()));
            }
            MenuCmd::CopyLink => cx.write_to_clipboard(ClipboardItem::new_string(info.link_url)),
            MenuCmd::CopyImage => cx.write_to_clipboard(ClipboardItem::new_string(info.image_url)),
            MenuCmd::Cut | MenuCmd::Copy => {
                // The desktop clipboard gets the text directly; Chromium's
                // own clipboard may not reach it.
                if !info.selection.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(info.selection));
                }
                view.edit(if cmd == MenuCmd::Cut { EditCommand::Cut } else { EditCommand::Copy });
            }
            MenuCmd::Paste => match cx.read_from_clipboard().and_then(|c| c.text()) {
                Some(text) => view.insert_text(&text),
                None => view.edit(EditCommand::Paste),
            },
            MenuCmd::SelectAll => view.edit(EditCommand::SelectAll),
            MenuCmd::Replace(i) => {
                if let Some(word) = info.suggestions.get(i as usize) {
                    debug(|| format!("replace {:?} with {word:?}", info.misspelled_word));
                    view.replace_misspelling(word);
                }
            }
            MenuCmd::AddToDictionary => view.add_to_dictionary(&info.misspelled_word),
            MenuCmd::OpenLink => {
                let _ = self.open_tab(&info.link_url, false, cx);
            }
            MenuCmd::OpenImage => {
                let _ = self.open_tab(&info.image_url, false, cx);
            }
            MenuCmd::ViewSource => {
                let _ = self.open_tab(&format!("view-source:{}", chrome.url), true, cx);
            }
            MenuCmd::SaveScreenshot => {
                #[cfg(unibrow_gpu)]
                if self.tabs[i].image.as_ref().is_some_and(|img| img.as_bytes(0).is_none()) && i == self.active {
                    self.take_screenshot(cx);
                    return;
                }
                let title = if chrome.title.is_empty() { site_of(&chrome.url).unwrap_or_default() } else { chrome.title };
                let stem = pdf_path(std::path::Path::new(""), &title);
                let stem = stem.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                let dir = rail_browser::workspace::Folder::Screenshots.dir();
                self.save_shot = Some(chats::free_path(&dir, &format!("Screenshot of {stem}.png")));
                view.invalidate();
            }
            MenuCmd::Print => self.print_page(Some(i), cx),
            MenuCmd::SavePdf => {
                let title = if chrome.title.is_empty() { site_of(&chrome.url).unwrap_or_default() } else { chrome.title };
                let path = pdf_path(&rail_browser::workspace::Folder::Pages.dir(), &title);
                let rx = view.save_pdf(&path.to_string_lossy());
                cx.spawn(async move |this, cx| {
                    let ok = rx.await.unwrap_or(false);
                    let _ = this.update(cx, |pane, cx| {
                        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        let text = if ok { format!("Saved {name} to Pages") } else { "Couldn't save the page as a PDF".into() };
                        debug(|| format!("pdf {ok} {}", path.display()));
                        pane.notice = Some((text, Instant::now()));
                        cx.notify();
                    });
                })
                .detach();
            }
        }
        cx.notify();
    }

    pub(super) fn context_menu_view(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let m = self.menu.as_ref()?;
        let chrome = &self.tabs.iter().find(|t| t.id == m.tab_id)?.chrome;
        let entries = menu_entries(&m.info, chrome);
        let bounds = self.geometry.get().bounds?;
        let (pw, ph) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
        let height: f32 =
            entries.iter().map(|e| if e.is_some() { MENU_ITEM_HEIGHT } else { MENU_SEPARATOR_HEIGHT }).sum::<f32>() + 8.0;
        // Open right and down from the pointer, flipped where it would run off.
        let x = if m.x + MENU_WIDTH > pw { (m.x - MENU_WIDTH).max(0.0) } else { m.x };
        let y = if m.y + height > ph { (m.y - height).max(0.0) } else { m.y };
        Some(
            div()
                .id("context-menu")
                .absolute()
                .left(px(x))
                .top(px(y))
                .w(px(MENU_WIDTH))
                .py_1()
                .rounded_md()
                .bg(rgb(theme::PANE))
                .border_1()
                .border_color(rgb(theme::RULE))
                .shadow_lg()
                .occlude()
                .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close_menu(cx)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                .children(entries.into_iter().enumerate().map(|(i, e)| match e {
                    None => div()
                        .h(px(MENU_SEPARATOR_HEIGHT))
                        .flex()
                        .items_center()
                        .child(div().w_full().h(px(1.)).bg(rgb(theme::RULE)))
                        .into_any_element(),
                    Some((label, enabled, cmd)) => div()
                        .id(("menu-item", i))
                        .h(px(MENU_ITEM_HEIGHT))
                        .mx_1()
                        .px_2()
                        .flex()
                        .items_center()
                        .rounded_sm()
                        .text_sm()
                        .text_color(rgb(if enabled { theme::FG } else { theme::RULE }))
                        .when(enabled, |d| {
                            d.cursor_pointer()
                                .hover(|s| s.bg(rgb(theme::RAISED)))
                                .on_click(cx.listener(move |this, _, _, cx| this.run_menu(cmd, cx)))
                        })
                        .child(label)
                        .into_any_element(),
                })),
        )
    }
}
