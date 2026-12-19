use super::rules::*;
use super::store::{Change::*, Mode, Store};
use chrono::{Duration, NaiveDate};
use std::os::unix::fs::PermissionsExt;

fn day() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 12, 17).unwrap()
}

#[test]
fn demo_shows_why_and_when_each_match_changes() {
    let today = day();
    let rows = sample(today);
    let mut p = Preview::default();
    let r = p.report(&rows, today);
    let matches: Vec<_> = r.audiences.iter().filter_map(|a| a.expires).collect();
    assert_eq!(matches, [4, 25, 11].map(|days| today + Duration::days(days)));
    p.ignore_cart = true;
    let r = p.report(&rows, today);
    assert_eq!(r.audiences.iter().filter(|a| a.expires.is_some()).count(), 2);
    assert!(r.rows.iter().all(|r| r.kind != Kind::Cart));
    p.ignore_product = true;
    assert!(p.report(&rows, today).audiences.iter().all(|a| a.expires.is_none()));
    assert_eq!(rows.len(), 6);
    let p = Preview {
        site: Some("pedals.example"),
        ..Default::default()
    };
    assert_eq!(p.report(&rows, today).days.len(), 1);
    assert!(p.report(&rows, today).audiences.iter().all(|a| a.expires.is_none()));
    assert_eq!(
        Preview::default()
            .report(&rows, today + Duration::days(4))
            .audiences
            .iter()
            .filter(|a| a.expires.is_some())
            .count(),
        2
    );
}

#[test]
fn only_known_routes_and_no_raw_fields_reach_storage() {
    for bad in [
        "http://reverb.com/cart",
        "https://reverb.com.evil.test/cart",
        "https://login.reverb.com/cart",
        "https://reverb.com/orders",
        "https://reverb.com/account",
        "https://reverb.com/checkout",
        "https://name@reverb.com/cart",
        "https://reverb.com/search?q=private",
        "file:///cart",
        "https://reverb.com/item/../checkout",
        "https://reverb.com:8080/cart",
    ] {
        assert_eq!(classify(bad), None, "{bad}");
    }
    let (site, kind) = classify("https://WWW.reverb.com/item/markerXYZ?secret=markerXYZ#markerXYZ").unwrap();
    assert_eq!((site, kind), ("reverb.com", Kind::Product));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profile.sqlite3");
    let mut store = Store::new(path.clone(), day());
    assert_eq!(store.mode(), Mode::Off);
    assert!(!store.apply(Visit(site, kind), day()));
    assert!(!path.exists());
    assert!(store.apply(Start, day()));
    assert!(store.apply(Visit(site, kind), day()));
    assert!(!store.apply(Visit(site, kind), day()));
    assert_eq!(store.rows().len(), 1);
    assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    for f in dir.path().read_dir().unwrap() {
        let bytes = std::fs::read(f.unwrap().path()).unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains("markerXYZ"));
    }
}

#[test]
fn controls_expiry_and_restart_are_isolated() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("daily");
    let open = |n| Store::new(path.clone(), day() + Duration::days(n));
    let mut a = open(0);
    let visit = Visit("reverb.com", Kind::Cart);
    for cmd in [Start, visit, Pause] {
        assert!(a.apply(cmd, day()));
    }
    assert!(!a.apply(Visit("rei.com", Kind::Store), day()));
    let b = Store::new(dir.path().join("experiment"), day());
    assert_eq!(b.mode(), Mode::Off);
    assert!(b.rows().is_empty());
    assert_eq!(open(29).rows().len(), 1);
    assert_eq!(open(29).mode(), Mode::Paused);
    assert!(open(30).rows().is_empty());
    let mut a = open(31);
    let date = a.today;
    for cmd in [Start, visit, Exclude("reverb.com")] {
        assert!(a.apply(cmd, date));
    }
    assert!(open(31).rows().is_empty());
    assert!(!a.apply(visit, date));
    for cmd in [Include("reverb.com"), visit, Forget("reverb.com")] {
        assert!(a.apply(cmd, date));
    }
    assert!(a.rows().is_empty());
    for cmd in [visit, Clear] {
        assert!(a.apply(cmd, date));
    }
    assert!(open(31).rows().is_empty());
    assert!(open(31).collecting());
    for cmd in [Exclude("rei.com"), visit, Delete] {
        assert!(a.apply(cmd, date));
    }
    let a = open(31);
    assert_eq!(a.mode(), Mode::Off);
    assert!(a.rows().is_empty() && !a.excluded("rei.com"));
}

#[test]
fn database_error_stops_collection_and_allows_retry() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("broken");
    std::fs::create_dir(&path).unwrap();
    let mut db = Store::new(path.clone(), day());
    assert!(db.failed && !db.collecting());
    assert!(!db.apply(Clear, day()));
    std::fs::remove_dir(path).unwrap();
    assert!(db.apply(Refresh, day()));
    assert!(!db.failed && !db.collecting());
}
