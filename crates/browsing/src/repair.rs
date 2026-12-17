//! Human edits change a locator or expected route, never the action, supplied
//! values, permission level or parameter list.
use crate::{
    Browsing,
    sitemap::{Playbook, url_pattern},
};
use rusqlite::params;
use url::Url;

impl Browsing {
    pub fn repair_step(&self, pb: &Playbook, index: usize, label: &str, destination: &str) -> Result<i64, String> {
        let mut steps = pb.steps.clone();
        let step = steps.get_mut(index).ok_or("Unknown step")?;
        let label = label.trim();
        if !label.is_empty() {
            let target = step
                .target
                .as_mut()
                .filter(|t| !t.matches_params)
                .ok_or("Choose a fixed control")?;
            if label.len() > 256 || label.chars().any(char::is_control) {
                return Err("Invalid control name".into());
            }
            if target.name != label {
                target.name = label.into();
                target.nth = 0;
            }
        }
        let destination = destination.trim();
        if !destination.is_empty() {
            let origin = pb
                .steps
                .iter()
                .find(|s| s.action == "open")
                .and_then(|s| Url::parse(s.value.as_ref()?).ok())
                .ok_or("Record the starting address again")?;
            let url = origin.join(destination).map_err(|_| "Enter a page URL")?;
            if !matches!(url.scheme(), "http" | "https")
                || url.origin() != origin.origin()
                || crate::site_of(url.as_str()).as_deref() != Some(&pb.site)
                || !url.username().is_empty()
                || url.password().is_some()
                || url.fragment().is_some()
            {
                return Err("Use a page on the original origin, without credentials or a fragment".into());
            }
            if step.action == "open" {
                if step.value.as_ref().is_some_and(|v| v.contains('{')) || url.query().is_some() {
                    return Err("Re-record parameterized or query-bearing start addresses".into());
                }
                step.value = Some(url.to_string());
            }
            let old = step.to.clone();
            step.to = url_pattern(url.as_str());
            let new = step.to.clone();
            if let Some(next) = steps.get_mut(index + 1)
                && next.from == old
                && !old.is_empty()
            {
                next.from = new;
            }
        }
        if steps == pb.steps {
            return Err("Change a control name or destination first".into());
        }
        let data = serde_json::to_string(&steps).map_err(|e| e.to_string())?;
        let mut db = self.conn();
        let tx = db.transaction().map_err(|e| e.to_string())?;
        let at = chrono::Local::now().timestamp();
        let changed = tx
            .execute(
                "UPDATE playbooks SET steps=?1, version=version+1, created=?2, runs=0, successes=0,
                last_run=NULL, last_error=NULL WHERE id=?3 AND site=?4 AND name=?5 AND version=?6",
                params![data, at, pb.id, pb.site, pb.name, pb.version],
            )
            .map_err(|e| e.to_string())?;
        if changed != 1 {
            return Err("This playbook changed. Inspect the newest version first.".into());
        }
        tx.execute(
            "INSERT INTO playbook_versions(site,name,version,kind,from_version,description,params,steps,at)
            SELECT site,name,version,'saved',version-1,description,params,steps,created FROM playbooks WHERE id=?1",
            [pb.id],
        )
        .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        Ok(pb.version + 1)
    }
}

#[test]
fn repair_versions_are_isolated() {
    use crate::sitemap::{RecordedAction, Step, Target};
    let db = Browsing::in_memory();
    let save = |site: &str| {
        let step = Step {
            action: "type".into(),
            from: "/shop".into(),
            to: "/search?q".into(),
            target: Some(Target {
                role: "searchbox".into(),
                name: "Search".into(),
                ..Default::default()
            }),
            value: Some("nut".into()),
            submit: true,
            ..Default::default()
        };
        let action = RecordedAction {
            id: 1,
            site: site.into(),
            from_url: format!("https://{site}/shop"),
            to_url: format!("https://{site}/search?q=nut"),
            step,
            at: chrono::Local::now(),
        };
        db.save_playbook(site, "parts", "Search", &[action], &[("nut".into(), "query".into())])
            .unwrap()
    };
    let a = save("parts.test");
    let b = save("other.test");
    for url in [
        "//other.test/search",
        "http://parts.test/search",
        "https://parts.test:8181/",
        "javascript:alert(1)",
    ] {
        assert!(db.repair_step(&a, 1, "Find", url).is_err());
    }
    assert_eq!(db.repair_step(&a, 1, "Find", "/find?q=nut").unwrap(), 2);
    assert!(db.repair_step(&a, 1, "Stale", "").is_err());
    db.record_playbook_run(&a, Err("Late failure".into()));
    let fixed = db.playbook(&a.site, &a.name).unwrap();
    assert_eq!(fixed.runs, 0);
    assert_eq!(db.playbook_runs(&a.site, &a.name, 1)[0].0, 1);
    assert_eq!(fixed.steps[1].to, "/find?q");
    assert_eq!(fixed.steps[1].target.as_ref().unwrap().name, "Find");
    assert_eq!(fixed.params, a.params);
    assert_eq!(db.restore_playbook(&a.site, &a.name, 1).unwrap().steps, a.steps);
    assert_eq!(db.playbook(&b.site, &b.name).unwrap().version, 1);
}
