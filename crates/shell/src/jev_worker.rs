//! Runs Jev work (roadmap Phase 12) on its own thread: learning focus sites,
//! and answering the questions asked in Models › Jev.
//!
//! Like the watch checker, it has its own Tokio runtime, so it works
//! whether or not an agent is running.

use browsing::Browsing;
use browsing::jev_sites::{JevSite, JevSkills};
use rail_browser::BrowserBridge;
use rail_browser::jev::{Counts, Jev};
use rail_browser::tools::{Handled, JevTask, Pick, jev_ask, jev_handle, jev_learn};
use std::sync::Arc;
use std::time::Instant;

pub enum Job {
    /// A question about the user's activity charts (`crate::activity`).
    Activity { id: u64, question: String, charts: String, facts: Vec<String> },
    /// Learn a site, starting from its home page or the given address.
    Learn {
        bridge: BrowserBridge,
        site: String,
        start: Option<String>,
    },
    /// A job from Models › Jev, or a question about a learned `site`.
    Ask {
        bridge: BrowserBridge,
        id: u64,
        text: String,
        task: JevTask,
        site: Option<JevSite>,
    },
}

pub enum Event {
    /// The facts that answer a question about activity, best first, each
    /// with how sure Jev is in percent.
    Activity { id: u64, picks: Result<Vec<(String, u8)>, String> },
    /// A line of learning progress for Models › Jev.
    Progress { site: String, line: String },
    /// Learning finished: what the site can do now, or why it failed.
    Learned { site: String, result: Result<Vec<&'static str>, String> },
    /// A request handled by Jev.
    Answer {
        id: u64,
        text: String,
        calls: u64,
        secs: f32,
        counts: Counts,
    },
    /// Links on the page that fit what was asked for, best first.
    Picks { id: u64, picks: Vec<Pick>, secs: f32, counts: Counts },
    Page {
        id: u64,
        answer: rail_browser::tools::PageAnswer,
        secs: f32,
        counts: Counts,
    },
    /// A question Jev couldn't answer, and why.
    CannotAnswer {
        id: u64,
        reason: String,
        counts: Counts,
    },
}

const NO_KEY: &str = "No Jev key saved. Save one with: secret-tool store --label=\"agent-unibrow Jev key\" \
                      service agent-unibrow-models account jev";

pub fn spawn(store: Arc<Browsing>) -> (async_channel::Sender<Job>, async_channel::Receiver<Event>) {
    let (job_tx, jobs) = async_channel::unbounded::<Job>();
    let (tx, events) = async_channel::unbounded::<Event>();
    // Learning that was cut off (the app closed) didn't finish.
    for s in store.jev_sites().into_iter().filter(|s| s.status == "learning") {
        let mut log = s.log.clone();
        log.push("Interrupted: the app closed while learning".into());
        store.save_jev_site(&s.site, "failed", &s.skills, &log);
    }
    std::thread::Builder::new()
        .name("jev".into())
        .spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build() else { return };
            rt.block_on(async move {
                while let Ok(job) = jobs.recv().await {
                    let (store, tx) = (store.clone(), tx.clone());
                    tokio::spawn(async move {
                        match job {
                            Job::Activity { id, question, charts, facts } => {
                                let client = crate::test_hooks::decision_port().map(Jev::local_fixture).or_else(Jev::from_saved_key);
                                let picks = match client {
                                    Some(jev) => pick_facts(&jev, &question, &charts, facts).await,
                                    None => Err(NO_KEY.into()),
                                };
                                let _ = tx.send(Event::Activity { id, picks }).await;
                            }
                            Job::Learn { bridge, site, start } => learn(&store, &bridge, &tx, site, start).await,
                            Job::Ask { bridge, id, text, task, site } => {
                                let started = Instant::now();
                                let client = crate::test_hooks::decision_port().map(Jev::local_fixture).or_else(Jev::from_saved_key);
                                let ev = match client {
                                    None => Event::CannotAnswer {
                                        id,
                                        counts: Counts::default(),
                                        reason: NO_KEY.into(),
                                    },
                                    Some(jev) => {
                                        let mut handled = match &site {
                                            Some(site) => jev_handle(&bridge, &jev, site, &text, task.page().unwrap_or_default()).await,
                                            None => Ok(jev_ask(&bridge, &jev, &text, &task).await),
                                        };
                                        // Not something it learned to do on the site: ask about the page itself.
                                        if site.is_some() && task.page().is_some() && matches!(handled, Ok(Handled::NotForJev(_))) {
                                            handled = Ok(jev_ask(&bridge, &jev, &text, &task).await);
                                        }
                                        let (counts, secs) = (jev.counts(), started.elapsed().as_secs_f32());
                                        match handled {
                                            Ok(Handled::Answer { text }) => Event::Answer { id, text, calls: jev.calls(), counts, secs },
                                            Ok(Handled::Picks(picks)) => Event::Picks { id, picks, counts, secs },
                                            Ok(Handled::Page(answer)) => Event::Page { id, answer, counts, secs },
                                            Ok(Handled::NotForJev(reason)) => Event::CannotAnswer { id, counts, reason },
                                            Err(e) => Event::CannotAnswer { id, counts, reason: format!("Jev ran into a problem ({e})") },
                                        }
                                    }
                                };
                                let _ = tx.send(ev).await;
                            }
                        }
                    });
                }
            });
        })
        .expect("jev thread");
    (job_tx, events)
}

/// Has Jev choose which facts about the charts answer `question`. It
/// can't write a sentence of its own, so it can't make up a number.
async fn pick_facts(jev: &Jev, question: &str, charts: &str, facts: Vec<String>) -> Result<Vec<(String, u8)>, String> {
    let mut criteria: serde_json::Map<String, serde_json::Value> =
        facts.iter().enumerate().map(|(i, f)| (i.to_string(), f.clone().into())).collect();
    criteria.insert("none".into(), "None of these facts answers the question".into());
    let instructions = format!(
        "The user is looking at charts of their own web browsing and asks: {question:?}. Choose the fact that answers it best. \
         If they ask what stands out, choose the fact most worth knowing about their habits."
    );
    let asked = serde_json::json!({"fact": {"type": "choice", "instructions": instructions, "criteria": criteria}});
    let answers = jev.ask(charts.into(), asked).await?;
    Ok(best_facts(&answers["fact"], &facts))
}

/// Jev's choice, then up to two more it found likely.
fn best_facts(answer: &serde_json::Value, facts: &[String]) -> Vec<(String, u8)> {
    let Some(choice) = answer["choice"].as_str().and_then(|c| c.parse::<usize>().ok()) else { return Vec::new() };
    let sure = |i: usize| answer["probabilities"][i.to_string()].as_f64().unwrap_or(0.);
    let mut others: Vec<usize> = (0..facts.len()).filter(|i| *i != choice && sure(*i) >= 0.05).collect();
    others.sort_by(|a, b| sure(*b).total_cmp(&sure(*a)));
    std::iter::once(choice)
        .chain(others)
        .take(3)
        .filter_map(|i| Some((facts.get(i)?.clone(), (sure(i) * 100.).round() as u8)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn answers_are_only_ever_facts_given() {
        let facts: Vec<String> = ["a", "b", "c", "d"].map(String::from).into();
        let answer = json!({"choice": "2", "probabilities": {"2": 0.6, "0": 0.2, "3": 0.1, "1": 0.01, "none": 0.09}});
        assert_eq!(best_facts(&answer, &facts), [("c".into(), 60), ("a".into(), 20), ("d".into(), 10)]);
        for none in [json!({"choice": "none"}), json!({"choice": "9"}), json!({}), json!(null)] {
            assert!(best_facts(&none, &facts).is_empty(), "{none}");
        }
    }
}

async fn learn(store: &Browsing, bridge: &BrowserBridge, tx: &async_channel::Sender<Event>, site: String, start: Option<String>) {
    let Some(jev) = Jev::from_saved_key() else {
        let _ = tx.send(Event::Learned { site, result: Err(NO_KEY.into()) }).await;
        return;
    };
    store.save_jev_site(&site, "learning", &JevSkills::default(), &[]);
    let progress = {
        let (tx, site) = (tx.clone(), site.clone());
        move |line: String| {
            let _ = tx.try_send(Event::Progress { site: site.clone(), line });
        }
    };
    let result = match jev_learn(bridge, &jev, &site, start.as_deref(), &progress).await {
        Ok((skills, log)) => {
            store.save_jev_site(&site, "ready", &skills, &log);
            Ok(skills.abilities())
        }
        Err(e) => {
            let log: Vec<String> = e.lines().map(str::to_string).collect();
            store.save_jev_site(&site, "failed", &JevSkills::default(), &log);
            Err(log.last().cloned().unwrap_or(e))
        }
    };
    let _ = tx.send(Event::Learned { site, result }).await;
}
