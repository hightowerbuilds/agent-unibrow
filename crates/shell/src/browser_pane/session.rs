use super::*;
use serde::{Deserialize, Serialize};
use rail_browser::bridge::{Layouts, MAX_SPLIT};

// Older sessions have preferences for two, three and four panes only.
fn read_layouts<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Layouts>, D::Error> {
    let Some(mut saved) = Option::<Vec<split::Layout>>::deserialize(d)? else { return Ok(None) };
    if saved.len() == 3 {
        saved.push(split::DEFAULT_LAYOUTS[3]);
    }
    saved.try_into().map(Some).map_err(|_| serde::de::Error::custom("invalid pane layout count"))
}

#[derive(Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct Session {
    pub urls: Vec<String>,
    active: usize,
    muted: Vec<usize>,
    split: Vec<usize>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    frames: Vec<frames::Frame<usize>>,
    #[serde(deserialize_with = "read_layouts")]
    layouts: Option<Layouts>,
    pub clean: bool,
}

// A restore only opens URLs. Never replay form bodies, renderer state,
// auth callbacks, passwords or an agent operation.
pub(super) fn restorable(raw: &str) -> String {
    let Ok(mut url) = url::Url::parse(raw) else {
        return HOME.into();
    };
    if raw.len() > 8192
        || !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query_pairs().any(|(key, _)| {
            let key = key.to_lowercase();
            ["token", "password", "secret", "signature", "session", "code", "api_key"]
                .iter()
                .any(|word| key.contains(word))
        })
    {
        return HOME.into();
    }
    url.set_fragment(None);
    url.to_string()
}

const TAB_LIMIT: usize = 100;

impl Session {
    fn valid_frames(&self) -> bool {
        // Legacy sessions have only the selected split.
        if self.frames.is_empty() { return true; }
        let mut seen = std::collections::HashSet::new();
        self.frames.iter().any(|f| f.tabs == self.split) && self.frames.iter().all(|f| {
            split::Layout::choices(f.tabs.len()).iter().any(|&(l, _)| l == f.layout)
                && f.tabs.contains(&f.focused)
                && (!f.tabs.contains(&self.active) || (f.tabs == self.split && f.focused == self.active))
                && f.tabs.iter().all(|&i| i < self.urls.len() && seen.insert(i))
                && f.widths.valid() && f.valid_name() && f.valid_color()
        })
    }

    #[cfg(debug_assertions)]
    pub(super) fn valid_desktop(&self) -> bool {
        let valid = |indices: &[usize]| indices.iter().enumerate().all(|(i, n)| {
            *n < self.urls.len() && !indices[..i].contains(n)
        });
        self.active < self.urls.len() && self.urls.len() <= TAB_LIMIT
            && matches!(self.split.len(), 0 | 2..=MAX_SPLIT)
            && valid(&self.split) && valid(&self.muted) && self.valid_frames()
            && self.urls.iter().all(|url| restorable(url) == *url)
            && self.layouts.is_none_or(|layouts| layouts.iter().enumerate().all(|(i, l)| {
                split::Layout::choices(i + 2).iter().any(|(kind, _)| kind == l)
            }))
    }
}

fn saved_indices(count: usize, active: usize, split: &[usize]) -> Vec<usize> {
    if count <= TAB_LIMIT {
        return (0..count).collect();
    }
    // Keep the active page and all visible panes even for very large sessions.
    let mut indices = vec![active];
    indices.extend_from_slice(split);
    indices.sort_unstable();
    indices.dedup();
    for i in 0..count {
        if indices.len() >= TAB_LIMIT {
            break;
        }
        if i != active && !split.contains(&i) {
            indices.push(i);
        }
    }
    indices.retain(|&i| i < count);
    indices.sort_unstable();
    indices
}

impl BrowserPane {
    pub(crate) fn session(&self) -> Session {
        self.session_with_url(|tab| Some(restorable(&tab.chrome.url)))
            .expect("chrome addresses always have a restore fallback")
    }

    pub(super) fn session_with_url(&self, mut url: impl FnMut(&Tab) -> Option<String>) -> Option<Session> {
        let split: Vec<_> = self.split().iter().filter_map(|id| self.index_of(*id)).collect();
        let indices = saved_indices(self.tabs.len(), self.active, &split);
        Some(Session {
            urls: indices.iter().map(|&i| url(&self.tabs[i])).collect::<Option<_>>()?,
            muted: indices.iter().enumerate().filter_map(|(pos, &i)| self.tabs[i].view.is_audio_muted().then_some(pos)).collect(),
            active: indices.binary_search(&self.active).unwrap_or(0),
            split: split.iter().filter_map(|i| indices.binary_search(i).ok()).collect(),
            // Only keep complete frames if the session hits the tab cap.
            frames: self.frames.iter().filter_map(|frame| {
                frame.remap(|id| indices.binary_search(&self.index_of(id)?).ok())
            }).collect(),
            layouts: Some(self.layouts),
            clean: false,
        })
    }

    pub(crate) fn restore(&mut self, state: &Session, cx: &mut Context<Self>) -> Result<(), String> {
        if state.urls.is_empty() || state.urls.len() > TAB_LIMIT || state.active >= state.urls.len() || !state.valid_frames() {
            return Err("Invalid saved tab list.".into());
        }
        let replace = self.tabs.len() == 1 && (self.chrome.url == HOME || self.chrome.url == crate::preferences::homepage());
        let mut ids = Vec::new();
        for (i, url) in state.urls.iter().enumerate() {
            let url = restorable(url);
            match self.user_tab_view(&url, state.muted.contains(&i)) {
                Ok(view) => ids.push(self.add_tab(view, &url, false, None, cx)),
                Err(e) => {
                    for id in ids.into_iter().rev() {
                        if let Some(i) = self.index_of(id) {
                            self.close_tab(i, cx);
                        }
                    }
                    return Err(e);
                }
            }
        }
        self.show_page(cx);
        if replace {
            self.close_tab(0, cx);
        }
        if router::instance::beam_desktop() || !state.split.is_empty() {
            self.layouts = state.layouts.unwrap_or(split::DEFAULT_LAYOUTS);
        }
        if !state.frames.is_empty() {
            for frame in &state.frames {
                if frame.tabs == state.split {
                    self.selected_frame = self.frames.len();
                }
                self.push_frame(frame.remap(|i| ids.get(i).copied()).ok_or("Invalid saved frame.")?);
            }
        } else if (2..=MAX_SPLIT).contains(&state.split.len()) {
            let panes = state.split.iter().map(|&i| ids.get(i).copied()).collect::<Option<Vec<_>>>();
            self.set_split(panes.ok_or("Invalid saved split.")?, cx)?;
        }
        if let Some(i) = self.index_of(ids[state.active]) {
            self.activate(i, cx);
        }
        Ok(())
    }
}

#[test]
fn saved_frames_validate_membership_focus_and_widths() {
    let state = serde_json::json!({
        "urls": [HOME, HOME, HOME, HOME],
        "active": 1, "split": [0, 1],
        "frames": [
            {"tabs": [0, 1], "focused": 1, "name": "Research 📚", "layout": "Columns", "widths": {"2": [0.35]}},
            {"tabs": [3, 2], "focused": 2, "layout": "Rows", "widths": {}, "collapsed": true, "color": 2}
        ]
    });
    let decode = |value: &serde_json::Value| serde_json::from_value::<Session>(value.clone()).unwrap();
    let saved = decode(&state);
    assert!(saved.valid_frames());
    assert_eq!(saved.frames[0].name, "Research 📚");
    assert!(saved.frames[1].name.is_empty());
    assert!(!saved.frames[0].collapsed && saved.frames[1].collapsed);
    assert_eq!((saved.frames[0].color, saved.frames[1].color), (None, Some(2)));
    let encoded = serde_json::to_string(&saved).unwrap();
    assert_eq!(encoded.matches("collapsed").count(), 1);
    assert_eq!(serde_json::from_str::<Session>(&encoded).unwrap().frames, saved.frames);
    for (path, invalid) in [
        ("/frames/0/name", serde_json::json!("x".repeat(49))),
        ("/frames/0/name", serde_json::json!("two\nlines")),
        ("/frames/1/color", serde_json::json!(4)),
        ("/frames/1/tabs/0", serde_json::json!(0)),
        ("/frames/0/focused", serde_json::json!(0)),
        ("/frames/1/layout", serde_json::json!("Grid")),
        ("/frames/0/widths/2", serde_json::json!([])),
        ("/frames/0/widths/2", serde_json::json!([1.1])),
    ] {
        let mut broken = state.clone();
        *broken.pointer_mut(path).unwrap() = invalid;
        assert!(!decode(&broken).valid_frames());
    }
}

#[test]
fn old_sessions_keep_their_preferences_and_gain_a_five_pane_grid() {
    use split::Layout::*;
    let old: Session = serde_json::from_str(r#"{"layouts":["Rows","Left","Right"]}"#).unwrap();
    assert_eq!(old.layouts, Some([Rows, Left, Right, Grid]));
    let missing: Session = serde_json::from_str("{}").unwrap();
    assert_eq!(missing.layouts, None);
    assert!(serde_json::from_str::<Session>(r#"{"layouts":["Rows"]}"#).is_err());
}

#[test]
fn restore_filters_local_urls_and_sign_in_material() {
    for url in [
        "file:///tmp/x",
        "javascript:alert(1)",
        "https://user:pass@example.com",
        "https://example.com/?access_token=xyz",
        "https://example.com/?code=123",
    ] {
        assert_eq!(restorable(url), HOME);
    }
    assert_eq!(
        restorable("https://a.test/search?q=nut#token"),
        "https://a.test/search?q=nut"
    );
}

#[test]
fn large_workspace_keeps_visible_tabs_in_strip_order() {
    let indices = saved_indices(130, 129, &[129, 120, 2]);
    assert_eq!(indices.len(), TAB_LIMIT);
    assert_eq!(&indices[97..], &[97, 120, 129]);
    assert!(saved_indices(0, 0, &[]).is_empty());
}
