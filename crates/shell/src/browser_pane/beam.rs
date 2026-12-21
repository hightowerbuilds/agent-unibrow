//! Debug-only, isolated two-pane trial. The Port cannot supply URLs or scripts.
use super::*;
use crate::Shell;
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::{self, Read, Write};
use std::sync::mpsc;

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
struct Request {
    v: u8,
    id: u32,
    op: Op,
}

#[derive(Deserialize, Debug)]
#[serde(rename_all = "snake_case")]
enum Op {
    Split,
    Sample,
    Stop,
}

// Matches Erlang's {:packet, 2}. Reject bad framing before allocating a body.
fn read_request(mut input: impl Read, previous: u32) -> io::Result<Request> {
    let mut header = [0; 2];
    input.read_exact(&mut header)?;
    let size = u16::from_be_bytes(header) as usize;
    let mut buffer = [0; 256];
    let body = buffer.get_mut(..size).ok_or(io::ErrorKind::InvalidData)?;
    input.read_exact(body)?;
    let request: Request = serde_json::from_slice(body)?;
    if request.v != 1 || request.id <= previous {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(request)
}

fn reply(mut output: impl Write, id: u32, result: Value) -> io::Result<()> {
    let bytes = serde_json::to_vec(&json!({"v": 1, "id": id, "result": result}))?;
    let size = u16::try_from(bytes.len()).map_err(|_| io::ErrorKind::InvalidData)?;
    output.write_all(&size.to_be_bytes())?;
    output.write_all(&bytes)?;
    output.flush()
}

pub(crate) fn listen(window: &mut Window, cx: &mut Context<Shell>) {
    window.set_window_title("Agent Unibrow · Elixir trial");
    let handle = window.window_handle();
    let (tx, rx) = async_channel::bounded(1);
    // Blocking pipe I/O stays off the GPUI thread. At most one request in flight.
    std::thread::spawn(move || {
        let mut previous = 0;
        let mut input = io::stdin().lock();
        while let Ok(req) = read_request(&mut input, previous) {
            previous = req.id;
            if matches!(req.op, Op::Stop) {
                let _ = reply(io::stdout(), req.id, json!("stopping"));
                break;
            }
            let (send, recv) = mpsc::channel::<Value>();
            if tx.send_blocking((req.op, send)).is_err() {
                break;
            }
            let Ok(result) = recv.recv_timeout(Duration::from_secs(5)) else {
                break;
            };
            if reply(io::stdout(), req.id, result).is_err() {
                break;
            }
        }
        // Dropping tx on EOF also closes the trial when its Port owner dies.
    });
    cx.spawn(async move |this, cx| {
        while let Ok((op, send)) = rx.recv().await {
            let Ok(()) = this.update(cx, |s, cx| {
                s.chat.browser.update(cx, |pane, cx| match op {
                    Op::Split => {
                        let _ = send.send(pane.start_trial(cx));
                    }
                    Op::Sample => pane.sample_trial(send, cx),
                    Op::Stop => unreachable!(),
                });
            }) else {
                break;
            };
        }
        let _ = this.update(cx, |s, cx| s.prepare_exit(cx));
        let _ = cx.update_window(handle, |_, window, _| window.remove_window());
    })
    .detach();
}

fn fixture(name: &str) -> String {
    let root = router::instance::data_dir().expect("isolated trial");
    url::Url::from_file_path(root.join(name))
        .expect("absolute trial directory")
        .into()
}

impl BrowserPane {
    fn start_trial(&mut self, cx: &mut Context<Self>) -> Value {
        let [video] = self.tabs.as_slice() else {
            return if self.tabs.is_empty() {
                json!("waiting")
            } else {
                json!("unexpected_tabs")
            };
        };
        if video.view.state().url != "about:blank" {
            return json!("waiting");
        }
        let first = video.id;
        video.view.navigate(&fixture("video.html"));
        let Ok(second) = self.open_tab(&fixture("chart.html"), false, cx) else {
            return json!("open_failed");
        };
        if self.set_split(vec![first, second], cx).is_err() {
            return json!("split_failed");
        }
        json!({"video": first, "chart": second})
    }

    fn sample_trial(&self, send: mpsc::Sender<Value>, cx: &mut Context<Self>) {
        let [video, chart] = self.tabs.as_slice() else {
            let _ = send.send(json!("split_lost"));
            return;
        };
        if self.split_shown() != [video.id, chart.id] || self.split_cells().len() != 2 {
            let _ = send.send(json!("split_lost"));
            return;
        }
        let mut images = Vec::new();
        for (tab, name) in [(video, "video.html"), (chart, "chart.html")] {
            let state = tab.view.state();
            if state.crashed.is_some() || state.load_error.is_some() {
                let _ = send.send(json!("load_failed"));
                return;
            }
            let Some(image) = tab
                .image
                .as_ref()
                .filter(|_| tab.painted && !state.loading && state.url == fixture(name))
            else {
                let _ = send.send(json!("waiting"));
                return;
            };
            images.push(image.id.0);
        }
        let video_metrics = video.view.evaluate("window.videoMetrics()");
        let chart_metrics = chart.view.evaluate("window.chartFrames");
        let active = self.tabs[self.active].id;
        let ids = [video.id, chart.id];
        cx.spawn(async move |_, _| {
            let (Ok(Ok(v)), Ok(Ok(c))) = futures::join!(video_metrics, chart_metrics) else {
                let _ = send.send(json!("probe_failed"));
                return;
            };
            // Forward only counters, even if a document changed during the probe.
            let metrics = &v["result"]["value"];
            let result = match (
                metrics["total"].as_u64(),
                metrics["dropped"].as_u64(),
                c["result"]["value"].as_u64(),
            ) {
                (Some(total), Some(dropped), Some(frames)) => json!({
                    "tabs": ids, "active": active, "images": images,
                    "total": total, "dropped": dropped, "chart_frames": frames
                }),
                _ => json!("probe_failed"),
            };
            let _ = send.send(result);
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(body: &str) -> Vec<u8> {
        let mut data = (body.len() as u16).to_be_bytes().to_vec();
        data.extend_from_slice(body.as_bytes());
        data
    }

    #[test]
    fn framed_protocol_limits_commands() {
        let valid = packet(r#"{"v":1,"id":9,"op":"split"}"#);
        assert!(matches!(
            read_request(valid.as_slice(), 0).unwrap().op,
            Op::Split
        ));
        assert!(read_request(valid.as_slice(), 9).is_err());
        assert!(read_request(&valid[..valid.len() - 1], 0).is_err());
        assert!(read_request(&[1, 1][..], 0).is_err());
        for bad in [
            r#"{"v":2,"id":1,"op":"sample"}"#,
            r#"{"v":1,"id":1,"op":"eval"}"#,
            r#"{"v":1,"id":1,"op":"split","url":"file:///"}"#,
        ] {
            assert!(read_request(packet(bad).as_slice(), 0).is_err());
        }
    }

    #[test]
    fn reply_is_one_big_endian_packet() {
        let mut bytes = vec![];
        reply(&mut bytes, 7, json!("waiting")).unwrap();
        assert_eq!(
            u16::from_be_bytes([bytes[0], bytes[1]]) as usize,
            bytes.len() - 2
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes[2..]).unwrap(),
            json!({"v":1,"id":7,"result":"waiting"})
        );
    }
}
