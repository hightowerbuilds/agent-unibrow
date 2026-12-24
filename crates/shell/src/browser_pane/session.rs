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

#[cfg(debug_assertions)]
impl Session {
    pub(super) fn valid_desktop(&self) -> bool {
        let valid = |indices: &[usize]| indices.iter().enumerate().all(|(i, n)| {
            *n < self.urls.len() && !indices[..i].contains(n)
        });
        self.active < self.urls.len() && self.urls.len() <= TAB_LIMIT
            && matches!(self.split.len(), 0 | 2..=MAX_SPLIT)
            && valid(&self.split) && valid(&self.muted)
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
        let split: Vec<_> = self.split.iter().filter_map(|id| self.index_of(*id)).collect();
        let indices = saved_indices(self.tabs.len(), self.active, &split);
        Some(Session {
            urls: indices.iter().map(|&i| url(&self.tabs[i])).collect::<Option<_>>()?,
            muted: indices.iter().enumerate().filter_map(|(pos, &i)| self.tabs[i].view.is_audio_muted().then_some(pos)).collect(),
            active: indices.binary_search(&self.active).unwrap_or(0),
            split: split.iter().filter_map(|i| indices.binary_search(i).ok()).collect(),
            layouts: Some(self.layouts),
            clean: false,
        })
    }

    pub(crate) fn restore(&mut self, state: &Session, cx: &mut Context<Self>) -> Result<(), String> {
        if state.urls.is_empty() || state.urls.len() > TAB_LIMIT || state.active >= state.urls.len() {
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
        let mut panes = Vec::new();
        for i in &state.split {
            if let Some(id) = ids.get(*i).filter(|id| !panes.contains(*id)) {
                panes.push(*id);
            }
        }
        if router::instance::beam_desktop() && panes.is_empty() {
            self.layouts = state.layouts.unwrap_or(split::DEFAULT_LAYOUTS);
        }
        if (2..=MAX_SPLIT).contains(&panes.len()) {
            self.layouts = state.layouts.unwrap_or(split::DEFAULT_LAYOUTS);
            self.set_split(panes, cx)?;
        }
        if let Some(i) = self.index_of(ids[state.active]) {
            self.activate(i, cx);
        }
        Ok(())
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
