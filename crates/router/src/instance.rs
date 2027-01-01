//! Which instance of the app this is. An isolated instance keeps everything
//! it saves in a data folder of its own (`$UNIBROW_DATA_DIR`): evals, tests
//! and the experiment profile run that way, and never touch the daily
//! profile. Every crate asks here rather than reading the variables itself.

use std::path::PathBuf;

/// Names the data folder of an isolated instance.
pub const DATA_DIR: &str = "UNIBROW_DATA_DIR";
/// Set for the experiment profile: an isolated instance the user works in.
pub const EXPERIMENT: &str = "UNIBROW_EXPERIMENT_PROFILE";

/// The data folder this instance was given, if it is isolated.
pub fn data_dir() -> Option<PathBuf> {
    std::env::var_os(DATA_DIR).map(PathBuf::from)
}

/// Whether this instance has a data folder of its own: an eval, a test or
/// the experiment profile.
pub fn isolated() -> bool {
    std::env::var_os(DATA_DIR).is_some()
}

/// Whether this is the experiment profile.
pub fn experiment() -> bool {
    std::env::var_os(EXPERIMENT).is_some()
}

/// The persistent OTP workspace has its own profile and keyring services.
pub fn beam_desktop() -> bool {
    isolated() && experiment() && std::env::var("UNIBROW_BEAM_DESKTOP").as_deref() == Ok("1")
}

/// Additional user integrations are opt-in on each launch. The experiment
/// and disposable trials cannot acquire these capabilities from a lone flag.
pub fn beam_connected() -> bool {
    cfg!(debug_assertions)
        && beam_desktop()
        && std::env::var("UNIBROW_BEAM_CONNECTED").as_deref() == Ok("1")
}

/// Configuration for external services is independent of daily credentials.
pub fn integration_folder() -> &'static str {
    if beam_desktop() { "agent-unibrow-beam" } else { "agent-unibrow" }
}

/// Whether this is an eval or a test: isolated, and not the experiment
/// profile. Test hooks work only here, and nothing here may reach the
/// user's desktop, clipboard or paid services unasked.
pub fn test() -> bool {
    isolated() && !experiment()
}

/// Private profile database and SQLite side files, including in isolated
/// instances outside the usual hidden data folder.
pub const AD_PROFILE_DB: &str = "ad-profile.sqlite3";
pub const ACTIVITY_DB: &str = "activity.sqlite3";

pub fn private_database(path: &std::path::Path) -> bool {
    let Some(name) = path.file_name().and_then(|f| f.to_str()) else {
        return false;
    };
    let Some(dir) = path.parent() else { return false };
    [AD_PROFILE_DB, ACTIVITY_DB, "browsing.sqlite3", "workspace.sqlite3"].iter().any(|db| {
        name.strip_prefix(db)
            .is_some_and(|suffix| matches!(suffix, "" | "-wal" | "-shm" | "-journal"))
    }) && (matches!(
        dir.file_name().and_then(|n| n.to_str()),
        Some("agent-unibrow" | "agent-unibrow-experiment" | "agent-unibrow-beam")
    ) || data_dir().is_some_and(|root| root == dir || root.canonicalize().is_ok_and(|p| p == dir)))
}
