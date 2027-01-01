//! An agent can propose pages. Only Play starts a playlist. Keep advancing
//! the same tab while its URL and primary HTML media element match the queue.
use super::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use url::Url;

impl Track {
    fn site(&self) -> String {
        let host = site_of(&self.url).unwrap_or_default();
        match host.as_str() {
            "youtube.com" | "music.youtube.com" | "m.youtube.com" => "YouTube".into(),
            "open.spotify.com" => "Spotify".into(),
            "bandcamp.com" => "Bandcamp".into(),
            _ if host.ends_with(".bandcamp.com") => format!("Bandcamp · {host}"),
            _ => host,
        }
    }

    // Allow the player's locale prefix and tracking parameters to change,
    // but never follow the site's auto-queue to a different song.
    fn matches(&self, current: &str) -> bool {
        if self.url == current { return true; }
        let (Ok(a), Ok(b)) = (Url::parse(&self.url), Url::parse(current)) else { return false; };
        if a.origin() != b.origin() || !b.username().is_empty() || b.password().is_some() { return false; }
        match a.domain() {
            Some("open.spotify.com") => {
                fn item(url: &Url) -> Option<(&str, &str)> {
                    let mut path = url.path().trim_matches('/').split('/');
                    let first = path.next()?;
                    let kind = if first.starts_with("intl-") { path.next()? } else { first };
                    let id = path.next()?;
                    (matches!(kind, "track" | "episode") && !id.is_empty() && path.next().is_none()).then_some((kind, id))
                }
                item(&a).is_some() && item(&a) == item(&b)
            }
            Some("www.youtube.com" | "youtube.com" | "music.youtube.com" | "m.youtube.com") => {
                let video = |u: &Url| {
                    let mut ids = u.query_pairs().filter(|(k, _)| k == "v");
                    let id = ids.next()?.1.into_owned();
                    (u.path() == "/watch" && !id.is_empty() && ids.next().is_none()).then_some(id)
                };
                video(&a).is_some() && video(&a) == video(&b)
            }
            _ => false,
        }
    }
}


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
        let mut url = Url::parse(&track.url).map_err(|_| "Invalid track URL.")?;
        let host = url.domain().unwrap_or_default().trim_end_matches('.');
        let fixture = router::instance::test() && url.scheme() == "http" && host == "localhost";
        let local = host.split('.').any(|s| matches!(s, "localhost" | "local" | "internal" | "lan" | "home"));
        if !url.username().is_empty()
            || url.password().is_some()
            || (!fixture
                && (url.scheme() != "https"
                    || !host.contains('.')
                    || url.port().is_some()
                    || local))
        {
            return Err("Choose direct, public HTTPS media pages.".into());
        }
        if matches!(host, "spotify.link" | "spoti.fi" | "youtu.be") {
            return Err("Resolve short links to the final media page before queuing.".into());
        }
        // The bare YouTube host redirects before the first media poll.
        // Normalize it while staging, keeping playback checks same-origin.
        if host == "youtube.com" && url.path() == "/watch" {
            url.set_host(Some("www.youtube.com")).map_err(|_| "Invalid YouTube URL.")?;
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
        "Stage one ordered queue of up to 30 media titles and direct page URLs across sites including YouTube, Bandcamp and Spotify. The user reviews titles and sites, then presses Play. Some players need sign-in or a manual start. For playlists, use web_playlist once for the whole ordered queue of songs, videos or other media. Mix sources such as YouTube, Bandcamp and Spotify as requested. Use the browser to verify titles and final HTTPS item pages, not search results, short links, albums or sign-in pages. Prefer www.youtube.com/watch?v=…, artist.bandcamp.com/track/… and open.spotify.com/track/… or /episode/…. Include the artist in each title when available. List the items and source sites in order. Tell the user to review the queue and press Play. Some players need sign-in or manual playback. Never sign up, pay, or claim playback has started just because the queue is ready."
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
    external: bool,
    status: &'static str,
}

impl BrowserPane {
    pub(crate) fn stage_playlist(&mut self, content: &str, cx: &mut Context<Self>) {
        let Ok(input) = serde_json::from_str(content) else {
            return;
        };
        let Ok(tracks) = tracks(&input) else { return };
        // Replacing a queue never starts the new one or closes a user's page.
        if self.playlist.tab.is_some() {
            self.stop_playlist(cx);
        }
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
        match self.open_live_tab(&url, cx) {
            Ok(tab) => {
                self.playlist.tab = Some(tab);
                self.playlist.expanded = true;
                self.playlist.attempted = false;
                self.playlist.external = false;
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
        if !q.tracks[q.index].matches(&tab.view.state().url) {
            q.tab = None;
            q.status = "Page changed";
        } else if let Some(next) = q.tracks.get(q.index + 1) {
            q.index += 1;
            q.external = false;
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
        if !q.tracks[q.index].matches(url) {
            if url != "about:blank" {
                q.tab = None;
                q.status = "Page changed";
                cx.notify();
            }
            return;
        }
        if q.external { return; }
        if v["ended"] == true && q.attempted {
            self.next_track(cx);
            return;
        }
        let site = q.tracks[q.index].site();
        let spotify = site == "Spotify";
        let status = if v["available"] != true || v["error"] == true {
            if spotify { "Check sign-in or protected playback · use Next to skip" }
            else { "Use the site player, sign in or skip" }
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
                    if q.external || q.tab != Some(id) || !q.tracks[q.index].matches(&url) || tab.view.state().url != url {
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
            if spotify { "Use Spotify’s player or sign in" }
            else if site.starts_with("Bandcamp · ") { "Press play on the Bandcamp page or skip" }
            else { "Paused · use page player" }
        };
        if status != q.status {
            q.status = status;
            cx.notify();
        }
    }

    fn pause_playlist_page(&self) {
        let q = &self.playlist;
        if let Some(tab) = self.tabs.iter().find(|t| Some(t.id) == q.tab) {
            let current = tab.view.state().url.clone();
            if !q.tracks[q.index].matches(&current) { return; }
            let expected = json!(current);
            let _rx = tab.view.evaluate(&format!(
                "if(location.href==={expected}) ({})('pause')",
                MEDIA_JS
            ));
        }
    }

    pub(super) fn stop_playlist(&mut self, cx: &mut Context<Self>) {
        self.pause_playlist_page();
        self.playlist = Playlist::default();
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
                t.site()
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
            .child(div().flex_1().min_w(px(0.)).child(theme::one_line(format!(
                "{} · {}",
                q.status,
                label(q.index, track)
            ))));
        if q.tab.is_none() {
            row = row.child(
                button("playlist-play", "Play")
                    .on_click(cx.listener(|b, _, _, cx| b.play_playlist(cx))),
            );
        }
        if q.index + 1 < q.tracks.len() {
            row = row.child(button("playlist-next", "Next").on_click(cx.listener(|b, _, _, cx| {
                if b.playlist.tab.is_some() {
                    b.next_track(cx);
                } else if b.playlist.index + 1 < b.playlist.tracks.len() {
                    // Following a sign-in redirect or other navigation, leave
                    // the new page alone. Only Play may open a fresh tab.
                    b.playlist.index += 1;
                    b.playlist.status = "Ready";
                    cx.notify();
                }
            })));
        }
        if track.site() == "Spotify" && (q.tab.is_some() || q.status == "Page changed") {
            let url = track.url.clone();
            row = row.child(button("playlist-external", "Open in browser")
                .on_click(cx.listener(move |pane, _, _, cx| {
                    if !pane.playlist.tracks.get(pane.playlist.index).is_some_and(|t| t.url == url) {
                        return;
                    }
                    cx.open_url(&url);
                    pane.playlist.external = true;
                    pane.playlist.status = "External player · advance manually";
                    pane.pause_playlist_page();
                    cx.notify();
                })));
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
                            .max_h(px(156.))
                            .overflow_y_scroll()
                            .children(
                                q.tracks
                                    .iter()
                                    .enumerate()
                                    .map(|(i, t)| {
                                        let current = q.tab.is_some() && i == q.index;
                                        div().flex().gap_2().px_2().py_1().rounded_sm()
                                            .when(current, |d| d.bg(rgb(theme::RAISED)).text_color(rgb(theme::ACCENT)))
                                            .child(div().w(px(28.)).child(if current { "▶".to_owned() } else { (i + 1).to_string() }))
                                            .child(div().flex_1().min_w(px(0.)).child(theme::one_line(t.title.clone())))
                                            .child(div().max_w(px(235.)).truncate().text_xs().text_color(rgb(theme::MUTED)).child(t.site()))
                                    }),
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
    fn cross_site_queue_uses_the_reviewed_item() {
        let queue = tracks(&json!({"tracks":[
            {"title":"One","url":"https://youtube.com/watch?v=abc"},
            {"title":"Two","url":"https://artist.bandcamp.com/track/two"},
            {"title":"Three","url":"https://open.spotify.com/track/xyz?si=123"}
        ]})).unwrap();
        assert_eq!(queue.iter().map(Track::site).collect::<Vec<_>>(), ["YouTube", "Bandcamp · artist.bandcamp.com", "Spotify"]);
        assert!(queue[0].matches("https://www.youtube.com/watch?v=abc&feature=share"));
        assert!(!queue[0].matches("https://www.youtube.com/watch?v=different"));
        assert!(queue[2].matches("https://open.spotify.com/intl-es/track/xyz"));
        for bad in ["https://open.spotify.com/track/other", "https://open.spotify.com/episode/xyz",
                    "https://open.spotify.com.example.org/track/xyz", "https://accounts.spotify.com/login"] {
            assert!(!queue[2].matches(bad));
        }
    }

    #[test]
    fn validates_sources_and_preserves_order() {
        let queue = |url: &str| json!({"tracks":[{"title":"One","url":"https://music.example/one"},{"title":"Two","url":url}]});
        for bad in [
            "http://music.example/two",
            "https://youtu.be/x",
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
