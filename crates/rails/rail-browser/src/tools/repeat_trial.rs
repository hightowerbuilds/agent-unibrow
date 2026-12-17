//! Debug-only companion to crates/evals/repeat_trials.py. Use the actual
//! browser bridge, saved route runner and profile reducers without a model.
use super::*;
use browsing::{
    Browsing, NewWatch,
    sitemap::{RecordedAction, Step, Target, url_pattern},
};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

const SITE: &str = "127.0.0.1";
#[derive(Default)]
struct Interruptions(AtomicUsize);
impl router::Approver for Interruptions {
    fn approve(
        &self,
        _: &'static str,
        _: String,
        _: String,
        _: Vec<String>,
        _: Option<ToolImage>,
    ) -> BoxFuture<'static, bool> {
        self.0.fetch_add(1, Relaxed);
        Box::pin(async { false })
    }
}

fn step(url: &str) -> RecordedAction {
    RecordedAction {
        id: 1,
        site: SITE.into(),
        from_url: url.into(),
        to_url: url.into(),
        at: chrono::Local::now(),
        step: Step {
            action: "open".into(),
            value: Some(url.into()),
            to: url_pattern(url),
            ..Default::default()
        },
    }
}
struct Trial {
    b: Arc<Browser>,
    origin: String,
    store: Arc<Browsing>,
    approvals: Arc<Interruptions>,
    client: reqwest::Client,
}
impl Trial {
    async fn replay(&self, name: &str, params: Value) -> Result<ToolOutput, String> {
        injection::guard(playbooks::PlaybookRun(self.b.clone(), self.store.clone()).call_with(
            json!({"name":name,"params":params}),
            ToolContext {
                approver: self.approvals.clone(),
            },
        ))
        .await
    }
    async fn repair(&self) -> Result<(), String> {
        let start = step(&format!("{}/old", self.origin));
        let mut click = start.clone();
        click.id = 2;
        click.to_url = format!("{}/results", self.origin);
        click.step = Step {
            action: "click".into(),
            target: Some(Target {
                role: "link".into(),
                name: "Search".into(),
                ..Default::default()
            }),
            from: "/old".into(),
            to: "/results".into(),
            ..Default::default()
        };
        let old = self.store.save_playbook(SITE, "search", "", &[start, click], &[])?;
        let first = self.replay("search", json!({})).await?;
        if !first.content.contains("fell off the map") {
            return Err(first.summary);
        }
        self.store.repair_step(&old, 0, "", "/new")?;
        let second = self.replay("search", json!({})).await?;
        if !second.content.contains("fell off the map at step 2") {
            return Err(second.content);
        }
        let current = self.store.playbook(SITE, "search").unwrap();
        self.store.repair_step(&current, 1, "Find parts", "/find")?;
        let fixed = self.replay("search", json!({})).await?;
        if fixed.verification.is_none() || self.b.state().await?.url != format!("{}/find", self.origin) {
            return Err(fixed.content);
        }
        let restored = self.store.restore_playbook(SITE, "search", old.version)?;
        if old.steps != restored.steps || self.approvals.0.load(Relaxed) != 0 {
            return Err("restore or permission mismatch".into());
        }
        eprintln!("REPEAT repair passed");
        Ok(())
    }

    async fn browser(&self, flow: &str, day: u32, saved: bool, calls: &mut usize) -> Result<String, String> {
        let query = format!("{flow}?day=d{day}");
        *calls += 1;
        if saved {
            let replay = self.replay(flow, json!({"day":format!("d{day}")})).await?;
            if replay.verification.is_none() {
                return Err("route stopped".into());
            }
        } else {
            injection::guard(Open(self.b.clone()).call(json!({"url":format!("{}/index/{query}",self.origin)}))).await?;
            *calls += 1;
            let url = isolated_page_read(&self.b.bridge, "document.querySelector('a').href").await?;
            if !["detail", "moved"]
                .iter()
                .any(|path| url == format!("{}/{path}/{query}", self.origin))
            {
                return Err("unexpected destination".into());
            }
            *calls += 1;
            injection::guard(Open(self.b.clone()).call(json!({"url":url}))).await?;
        }
        let url = self.b.state().await?.url;
        if !["detail", "moved"]
            .iter()
            .any(|path| url == format!("{}/{path}/{query}", self.origin))
        {
            return Err("unexpected landing".into());
        }
        *calls += 1;
        let value = match flow {
            "order" => orders::read(&self.b.bridge, &self.store, &url, "UB-12", false).await?["value"].clone(),
            "watch" => isolated_page_read(
                &self.b.bridge,
                &format!(
                    "({})({{mode:'watch',kind:'price',selector:'#value'}})",
                    include_str!("extract.js")
                ),
            )
            .await?["value"]
                .clone(),
            _ => isolated_page_read(&self.b.bridge, "document.querySelector('#value').innerText").await?,
        };
        value.as_str().map(str::to_owned).ok_or("missing reading".into())
    }

    async fn run(&self) -> Result<(), String> {
        self.store.add_focus(SITE, "Test");
        self.repair().await?;
        let arms = ["direct", "saved", "browser"];
        for flow in ["quote", "order", "watch"] {
            let route = step(&format!("{}/detail/{flow}?day=sample", self.origin));
            self.store
                .save_playbook(SITE, flow, "", &[route], &[("sample".into(), "day".into())])?;
            let histories = arms.map(|_| Browsing::in_memory());
            let source = format!("{}/{flow}", self.origin);
            let mut watches = vec![];
            for db in &histories {
                let id = db.add_watch(&NewWatch {
                    url: source.clone(),
                    label: "Strings".into(),
                    kind: "price".into(),
                    selector: None,
                    needle: None,
                    when: "drops".into(),
                    every_min: 60,
                })?;
                db.record_watch_check(id, Ok("$25.00".into()));
                watches.push(id);
            }
            for day in 1..=10u32 {
                for offset in 0..3 {
                    let idx = (day as usize + offset) % 3;
                    let arm = arms[idx];
                    let db = &histories[idx];
                    let start = Instant::now();
                    let mut calls = 0;
                    let mut result = if arm == "direct" {
                        calls += 1;
                        match self
                            .client
                            .get(format!("{}/api/{flow}?day=d{day}", self.origin))
                            .send()
                            .await
                            .and_then(|r| r.error_for_status())
                        {
                            Ok(resp) => resp.text().await.map_err(|_| "service read".into()),
                            Err(_) => Err("service unavailable".into()),
                        }
                    } else {
                        self.browser(flow, day, arm == "saved", &mut calls).await
                    };
                    let failed = result.as_ref().err().cloned();
                    let first_calls = calls;
                    if failed.is_some() && arm != "browser" {
                        result = self.browser(flow, day, false, &mut calls).await
                    }
                    let outcome = result.and_then(|s| match flow {
                        "quote" => db
                            .supplier_quote(
                                &source,
                                "prices.csv",
                                chrono::DateTime::from_timestamp(1767225600 + 86400 * day as i64, 0).unwrap(),
                                &s,
                                &[("Nut".into(), 2), ("Saddle".into(), 3)].into(),
                            )
                            .map(|q| {
                                q.lines()
                                    .filter(|l| l.starts_with("Total:") || l.starts_with("Change:"))
                                    .collect::<Vec<_>>()
                                    .join(" ")
                            }),
                        "watch" => {
                            let fired = db.record_watch_check(watches[idx], Ok(s.clone()));
                            if db.watches()[0].last_value.as_ref() != Some(&s) {
                                return Err("invalid watch".into());
                            }
                            Ok(fired.map(|w| format!("{} → {}", w.old, w.new)).unwrap_or(s))
                        }
                        _ => Ok(s),
                    });
                    let ms = start.elapsed().as_secs_f64() * 1000.;
                    let row = json!({"flow":flow,"day":day,"arm":arm,"ms":(ms*100.).round()/100.,"calls":calls,"fallback_calls":calls-first_calls,"first_error":failed,"value":outcome.ok(),"interruptions":self.approvals.0.swap(0,Relaxed),"tokens":0,"cost_usd":0});
                    eprintln!("REPEAT {row}");
                }
            }
        }
        Ok(())
    }
}

pub fn spawn(bridge: BrowserBridge, port: u16) {
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let trial = Trial {
            b: Arc::new(Browser::new(bridge)),
            origin: format!("http://{SITE}:{port}"),
            store: Arc::new(Browsing::in_memory()),
            approvals: Arc::default(),
            client: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .no_proxy()
                .timeout(Duration::from_secs(5))
                .build()
                .unwrap(),
        };
        std::thread::sleep(Duration::from_secs(2));
        match rt.block_on(trial.run()) {
            Ok(()) => eprintln!("REPEAT done"),
            Err(e) => eprintln!("REPEAT error {e}"),
        }
    });
}
