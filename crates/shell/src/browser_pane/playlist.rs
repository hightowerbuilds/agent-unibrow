//! An agent can propose pages. Only Play starts a playlist. Keep advancing
//! the same tab while its URL and primary HTML media element match the queue.
use super::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use url::Url;

pub(crate) struct Compile;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Track {
    title: String,
    url: String,
}

fn tracks(input: &Value) -> Result<Vec<Track>, String> {
    router::args::check_keys(input, &["tracks"])?;
    let mut tracks: Vec<Track> = serde_json::from_value(input["tracks"].clone())
        .map_err(|_| "Provide tracks with a title and a page URL.")?;
    if !(1..=30).contains(&tracks.len()) {
        return Err("Choose between 1 and 30 tracks.".into());
    }
    let mut seen = std::collections::HashSet::new();
    for track in &mut tracks {
        track.title = track.title.trim().to_owned();
        if track.title.is_empty()
            || track.title.chars().count() > 150
            || track.title.chars().any(char::is_control)
            || track.url.len() > 2048
        {
            return Err("Use a short title and a direct page link.".into());
        }
        let url = Url::parse(&track.url).map_err(|_| "Invalid track URL.")?;
        let host = url.domain().unwrap_or_default().trim_end_matches('.');
        let fixture = router::instance::test() && url.scheme() == "http" && host == "localhost";
        if !url.username().is_empty()
            || url.password().is_some()
            || (!fixture
                && (url.scheme() != "https"
                    || !host.contains('.')
                    || url.port().is_some()
                    || host.contains("spotify")
                    || host.split('.').any(|s| {
                        matches!(
                            s,
                            "scdn" | "spoti" | "localhost" | "local" | "internal" | "lan" | "home"
                        )
                    })))
        {
            return Err("Choose public HTTPS music pages outside Spotify.".into());
        }
        track.url = url.to_string();
        if !seen.insert(track.url.clone()) {
            return Err("Use a different page for each track.".into());
        }
    }
    Ok(tracks)
}

impl router::Tool for Compile {
    fn name(&self) -> &'static str {
        "web_playlist"
    }
    fn description(&self) -> &'static str {
        "Stage an ordered playlist of verified non-Spotify music pages with HTML audio or video. The user reviews the queue and presses Play to start."
    }
    fn input_schema(&self) -> Value {
        json!({"type":"object","required":["tracks"],"additionalProperties":false,
            "properties":{"tracks":{"type":"array","minItems":1,"maxItems":30,"items":{
                "type":"object","required":["title","url"],"additionalProperties":false,
                "properties":{"title":{"type":"string"},"url":{"type":"string"}}}}}})
    }
    fn effect(&self) -> router::Effect {
        router::Effect::Stage
    }
    fn call(&self, input: Value) -> futures::future::BoxFuture<'static, router::ToolResult> {
        Box::pin(async move {
            let queue = tracks(&input)?;
            let summary = format!("{} tracks ready. Press Play to start.", queue.len());
            Ok(router::ToolOutput::text(
                json!({"tracks":queue}).to_string(),
                summary,
            ))
        })
    }
}

#[derive(Default)]
pub(super) struct Playlist {
    tracks: Vec<Track>,
    index: usize,
    pub(super) tab: Option<u32>,
    expanded: bool,
    attempted: bool,
    status: &'static str,
}

impl BrowserPane {
    pub(crate) fn stage_playlist(&mut self, content: &str, cx: &mut Context<Self>) {
        let Ok(input) = serde_json::from_str(content) else {
            return;
        };
        let Ok(tracks) = tracks(&input) else { return };
        // Replacing a queue never starts the new one or closes a user's page.
        self.playlist = Playlist {
            tracks,
            expanded: true,
            status: "Ready",
            ..Default::default()
        };
        cx.notify();
    }

    pub(super) fn play_playlist(&mut self, cx: &mut Context<Self>) {
        let Some(track) = self.playlist.tracks.get(self.playlist.index) else {
            return;
        };
        let url = track.url.clone();
        match self.open_tab(&url, true, cx) {
            Ok(tab) => {
                self.playlist.tab = Some(tab);
                self.playlist.expanded = false;
                self.playlist.attempted = false;
                self.playlist.status = "Loading";
            }
            Err(e) => self.notice = Some((e, Instant::now())),
        }
        cx.notify();
    }

    fn next_track(&mut self, cx: &mut Context<Self>) {
        let q = &mut self.playlist;
        let Some(tab) = self.tabs.iter().find(|t| Some(t.id) == q.tab) else {
            return;
        };
        if tab.view.state().url != q.tracks[q.index].url {
            q.tab = None;
            q.status = "Page changed";
        } else if let Some(next) = q.tracks.get(q.index + 1) {
            q.index += 1;
            q.attempted = false;
            q.status = "Loading";
            tab.view.navigate(&next.url);
        } else {
            q.tab = None;
            q.index = 0;
            q.status = "Finished";
        }
        cx.notify();
    }

    pub(super) fn playlist_media(&mut self, id: u32, url: &str, v: &Value, cx: &mut Context<Self>) {
        let q = &mut self.playlist;
        if q.tab != Some(id) {
            return;
        }
        let Some(tab) = self.tabs.iter().find(|t| t.id == id) else {
            return;
        };
        if crate::test_hooks::var("UNIBROW_TEST_PANE").is_some() {
            eprintln!("playlist check {} {} {:?}", q.index, q.status, v);
        }
        if tab.chrome.loading || tab.view.state().url != url || v["location"] != url {
            return;
        }
        if url != q.tracks[q.index].url {
            if url != "about:blank" {
                q.tab = None;
                q.status = "Page changed";
                cx.notify();
            }
            return;
        }
        if v["ended"] == true && q.attempted {
            self.next_track(cx);
            return;
        }
        let status = if v["available"] != true {
            "Use page player or Next"
        } else if v["primaryPlaying"] == true {
            q.attempted = true;
            "Playing"
        } else if !q.attempted {
            // Play authorizes one media start per reviewed page. Use an
            // isolated world so page scripts cannot override play() or
            // the selectors used under that gesture. Never click a link.
            q.attempted = true;
            let url = url.to_owned();
            let tree = tab.view.cdp_call("Page.getFrameTree", json!({}));
            cx.spawn(async move |this, cx| {
                let Ok(Ok(tree)) = tree.await else { return };
                let Some(frame) = tree["frameTree"]["frame"]["id"].as_str() else { return };
                let call = |pane: &BrowserPane, method: &str, params: Value| {
                    let tab = pane.tabs.iter().find(|t| t.id == id)?;
                    let q = &pane.playlist;
                    if q.tab != Some(id) || q.tracks[q.index].url != url || tab.view.state().url != url {
                        return None;
                    }
                    Some(tab.view.cdp_call(method, params))
                };
                let Ok(Some(world)) = this.update(cx, |pane, _| call(pane, "Page.createIsolatedWorld",
                    json!({"frameId":frame,"worldName":"unibrow-playlist"}))) else {return};
                let Ok(Ok(world)) = world.await else {return};
                let Some(context) = world["executionContextId"].as_i64() else {return};
                let script = format!("if(location.href==={}) ({MEDIA_JS})('play')", json!(url));
                let _ = this.update(cx, |pane, _| call(pane, "Runtime.evaluate",
                    json!({"contextId":context,"expression":script,"userGesture":true,"timeout":3000})));
            }).detach();
            "Starting"
        } else {
            "Paused · use page player"
        };
        if status != q.status {
            q.status = status;
            cx.notify();
        }
    }

    pub(super) fn stop_playlist(&mut self, cx: &mut Context<Self>) {
        let q = std::mem::take(&mut self.playlist);
        if let Some(tab) = self.tabs.iter().find(|t| Some(t.id) == q.tab) {
            let expected = json!(q.tracks[q.index].url);
            let _rx = tab.view.evaluate(&format!(
                "if(location.href==={expected}) ({})('pause')",
                MEDIA_JS
            ));
        }
        cx.notify();
    }

    pub(super) fn playlist_bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let q = &self.playlist;
        let track = q.tracks.get(q.index)?;
        let button = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .flex_none()
                .rounded_md()
                .px_2()
                .py_1()
                .cursor_pointer()
                .bg(rgb(theme::RAISED))
                .hover(|s| s.bg(rgb(theme::RULE)))
                .child(label)
        };
        let label = |i: usize, t: &Track| {
            format!(
                "{}. {} · {}",
                i + 1,
                t.title,
                site_of(&t.url).unwrap_or_default()
            )
        };
        let mut row = div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                button("playlist-queue", "Queue").on_click(cx.listener(|b, _, _, cx| {
                    b.playlist.expanded = !b.playlist.expanded;
                    cx.notify();
                })),
            )
            .child(div().flex_1().truncate().child(format!(
                "{} · {}",
                q.status,
                label(q.index, track)
            )));
        if q.tab.is_none() {
            row = row.child(
                button("playlist-play", "Play")
                    .on_click(cx.listener(|b, _, _, cx| b.play_playlist(cx))),
            );
        } else if q.index + 1 < q.tracks.len() {
            row = row.child(
                button("playlist-next", "Next")
                    .on_click(cx.listener(|b, _, _, cx| b.next_track(cx))),
            );
        }
        row = row.child(
            button(
                "playlist-stop",
                if q.tab.is_some() { "Stop" } else { "Clear" },
            )
            .on_click(cx.listener(|b, _, _, cx| b.stop_playlist(cx))),
        );
        Some(
            div()
                .flex_none()
                .px_2()
                .py_1()
                .text_sm()
                .text_color(rgb(theme::FG))
                .child(row)
                .when(q.expanded, |d| {
                    d.child(
                        div()
                            .id("playlist-tracks")
                            .max_h(px(145.))
                            .overflow_y_scroll()
                            .children(
                                q.tracks
                                    .iter()
                                    .enumerate()
                                    .map(|(i, t)| div().truncate().child(label(i, t))),
                            ),
                    )
                }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_sources_and_preserves_order() {
        let queue = |url: &str| json!({"tracks":[{"title":"One","url":"https://music.example/one"},{"title":"Two","url":url}]});
        for bad in [
            "http://music.example/two",
            "https://open.spotify.com/track/2",
            "https://spotify.link/x",
            "https://spoti.fi/x",
            "https://music.example/one",
            "https://127.0.0.1/x",
            "file:///etc/passwd",
            "https://name:pass@music.example/",
            "https://private.lan/",
        ] {
            assert!(tracks(&queue(bad)).is_err(), "{bad}");
        }
        let list = tracks(&queue("https://other.example/two")).unwrap();
        assert_eq!((&*list[0].title, &*list[1].title), ("One", "Two"));
        assert!(tracks(&json!({"tracks":[]})).is_err());
    }
}
