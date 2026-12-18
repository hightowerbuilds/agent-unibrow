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

/// Whether this is an eval or a test: isolated, and not the experiment
/// profile. Test hooks work only here, and nothing here may reach the
/// user's desktop, clipboard or paid services unasked.
pub fn test() -> bool {
    isolated() && !experiment()
}
