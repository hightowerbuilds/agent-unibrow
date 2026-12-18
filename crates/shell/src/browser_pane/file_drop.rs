//! A desktop drop must select files in the exact upload control under the
//! pointer. Chromium's default drag behavior can instead navigate to a file.
//! Never pass paths into page JavaScript, and never click the submit button.
use super::*;
use serde_json::{Value, json};
use std::path::PathBuf;

fn accepts(node: &Value, count: usize) -> bool {
    let Some(attrs) = node["attributes"].as_array() else {
        return false;
    };
    let attr = |name: &str| {
        attrs
            .as_chunks::<2>().0.iter()
            .find(|pair| pair[0] == name)
            .and_then(|pair| pair[1].as_str())
    };
    node["localName"] == "input"
        && attr("type").is_some_and(|s| s.eq_ignore_ascii_case("file"))
        && attr("disabled").is_none()
        && (count == 1 || attr("multiple").is_some())
}

impl BrowserPane {
    pub(super) fn drop_files(&mut self, index: usize, x: f32, y: f32, files: &[PathBuf], cx: &mut Context<Self>) {
        self.user_took_over(Some(index), cx);
        if files.is_empty()
            || files.len() > 100
            || files
                .iter()
                .any(|p| !p.is_absolute() || p.to_str().is_none() || !p.symlink_metadata().is_ok_and(|m| m.is_file()))
        {
            self.notice = Some((
                "Drop regular files only, without links or folders.".into(),
                Instant::now(),
            ));
            cx.notify();
            return;
        }
        let tab = &self.tabs[index];
        let id = tab.id;
        let url = tab.chrome.url.clone();
        let zoom = zoom_factor(tab.zoom);
        let point = json!({"x":(x as f64 / zoom).round() as i32,"y":(y as f64 / zoom).round() as i32});
        let hit = tab.view.cdp_call("DOM.getNodeForLocation", point);
        let files = files.to_vec();
        cx.spawn(async move |this, cx| {
            let apply = async {
                let target = hit.await.ok()?.ok()?["backendNodeId"].as_i64()?;
                let call = |pane: &BrowserPane, method: &str, args| {
                    let t = pane.tabs.get(pane.index_of(id)?)?;
                    (t.chrome.url == url).then(|| t.view.cdp_call(method, args))
                };
                let desc = this
                    .update(cx, |pane, _| {
                        call(pane, "DOM.describeNode", json!({"backendNodeId":target}))
                    })
                    .ok()??;
                let node = desc.await.ok()?.ok()?;
                if !accepts(&node["node"], files.len()) {
                    return None;
                }
                let set = this
                    .update(cx, |pane, _| {
                        call(
                            pane,
                            "DOM.setFileInputFiles",
                            json!({"backendNodeId":target,"files":files}),
                        )
                    })
                    .ok()??;
                set.await.ok()?.ok()?;
                Some(())
            };
            let ok = apply.await.is_some();
            let _ = this.update(cx, |pane, cx| {
                let msg = if ok {
                    "Files selected."
                } else {
                    "Drop directly on a file input that accepts these files."
                };
                pane.notice = Some((msg.into(), Instant::now()));
                cx.notify();
            });
        })
        .detach();
    }
}

#[test]
fn accepts_only_compatible_file_inputs() {
    let mut node = json!({"localName":"input","attributes":["type","file"]});
    assert!(accepts(&node, 1));
    assert!(!accepts(&node, 2));
    node["attributes"] = json!(["multiple", "", "type", "file"]);
    assert!(accepts(&node, 2));
    node["attributes"] = json!(["type", "file", "disabled", ""]);
    assert!(!accepts(&node, 1));
    node["attributes"] = json!(["type", "password"]);
    assert!(!accepts(&node, 1));
}
