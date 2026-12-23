//! Fixed local smoke test. No URLs, selectors or scripts are accepted from the Port.
use super::*;
use base64::Engine;

#[derive(Deserialize, Debug)]
#[serde(rename_all = "snake_case")]
pub(super) enum Step {
    Solo,
    Capture,
    Open,
    Popup,
    Close,
    Restore,
}

impl BrowserPane {
    pub(super) fn check_fixture(
        &mut self,
        step: Step,
        bridge: rail_browser::BrowserBridge,
        send: mpsc::Sender<Value>,
        cx: &mut Context<Self>,
    ) {
        use Step::*;
        if crate::test_hooks::var("UNIBROW_VERIFY_TEXTURES").as_deref() != Some("1")
            || self.tabs.len() != 2
            || self.active != 0
            || self.tabs[0].view.state().url != fixture("video.html")
        {
            let _ = send.send(json!("disabled"));
            return;
        }
        // The capture uses the real agent bridge. Bind a disposable turn before it
        // starts so the following human click exercises the normal handoff signal.
        if matches!(step, Solo) {
            self.set_agent_busy(true, cx);
        } else if matches!(step, Open) {
            if !self.agent_driving || self.user_control {
                let _ = send.send(json!("missing_agent_binding"));
                return;
            }
            self.user_took_over(None, cx);
            self.set_agent_busy(false, cx);
        }
        let tab = &self.tabs[0];
        let scale = tab.applied.2 / 100;
        let ready = tab.image.as_ref().is_some_and(|img| {
            let size = img.size(0);
            (size.width.0, size.height.0)
                == (tab.applied.0 * scale as i32, tab.applied.1 * scale as i32)
        });
        let click = |x, y| {
            let view = &tab.view;
            view.set_focus(true);
            view.mouse_move(x, y, Modifiers::default());
            for up in [false, true] {
                view.mouse_button(
                    x,
                    y,
                    rail_browser::MouseButton::Left,
                    up,
                    1,
                    Modifiers::default(),
                );
            }
        };
        let result = match step {
            Solo => {
                self.unsplit(cx);
                json!({"solo":true})
            }
            Capture if !ready || !self.split_shown().is_empty() => json!("waiting"),
            Capture => {
                let id = tab.id;
                std::thread::spawn(move || {
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .unwrap();
                    let result = runtime.block_on(check_pixels(bridge, id, scale));
                    let _ = send.send(if result.is_ok() {
                        json!({"masked":true})
                    } else {
                        json!("capture_failed")
                    });
                });
                return;
            }
            Open => {
                click(56., 180.);
                json!({"opened":true})
            }
            Popup if self.popup.is_none() || !tab.view.popup_visible() => json!("waiting"),
            Popup if !self.user_control => json!("waiting"),
            Popup => json!({"visible":true,"takeover":true}),
            Close => {
                let Some((x, y, _)) = self.popup.as_ref() else {
                    let _ = send.send(json!("closed"));
                    return;
                };
                click(*x + 10., *y + 8.);
                json!({"clicked":true})
            }
            Restore if tab.view.popup_visible() => json!("waiting"),
            Restore => {
                cx.emit(AgentControl::KeepControl);
                let ok = self.set_split(vec![tab.id, self.tabs[1].id], cx).is_ok();
                json!({"split":ok})
            }
        };
        let _ = send.send(result);
    }
}

async fn check_pixels(
    bridge: rail_browser::BrowserBridge,
    id: u32,
    scale: u32,
) -> Result<(), String> {
    let selected = bridge
        .cdp(
            "Runtime.evaluate",
            json!({
                "expression":"draft.value.slice(draft.selectionStart,draft.selectionEnd)==='ocal'",
                "returnByValue":true
            }),
        )
        .await?;
    if selected["result"]["value"] != true {
        return Err("selection".into());
    }
    for masked in [false, true, false] {
        let encoded = rail_browser::tools::trial_capture(bridge.clone(), id, masked).await?;
        let png = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .map_err(|_| "image")?;
        let pixels = image::load_from_memory(&png)
            .map_err(|_| "capture")?
            .into_rgb8();
        let expected = if masked { [0, 255, 255] } else { [255, 0, 255] };
        if pixels
            .get_pixel_checked(60 * scale, 110 * scale)
            .map(|p| p.0)
            != Some(expected)
        {
            return Err("mask".into());
        }
    }
    Ok(())
}
