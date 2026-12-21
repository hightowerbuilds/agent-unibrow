//! `unibrow-mcp`: the app's Gmail, Calendar and shopping tools as an MCP
//! server on stdin and stdout, for any agent that speaks MCP.
//!
//! It is the app's own tool host (`agent_core::stdio`), so the policy file,
//! "always allow" choices, spending limit and per-turn caps are the ones
//! the app uses, and anything with an outside effect asks first. No window,
//! no browser: tools that need a page are not offered.

use std::fs::{DirBuilder, OpenOptions};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

const HELP: &str = "\
unibrow-mcp: agent-unibrow's tools as an MCP server (stdio)

Gmail, Google Calendar and shopping, with the app's policy and approvals.
Sending, emailing guests and deleting events use the app's approval rules.
A client without elicitation gets a refusal when approval is needed.
Shopping ends at a checkout link for the user to open.

Add it to an agent:
  Claude Code   claude mcp add unibrow -- unibrow-mcp
  Codex         codex mcp add unibrow -- unibrow-mcp

Options:
  --tools   List the tools on offer and exit.
  --help    Show this.

Gmail and Calendar need the same Google OAuth client file as the app.
Calls, results and approval decisions are appended to an audit file; its
path is printed on stderr at start.";

/// What this instance offers. An isolated instance never reaches the
/// user's accounts or real stores: it gets a calendar kept in a file.
fn registry(policy: &policy::Policy) -> (router::Registry, Vec<String>) {
    let mut registry = router::Registry::new();
    if policy.strict_reads() {
        return (registry, vec!["Strict reads require an open focus page. No headless tools are available.".into()]);
    }
    if let Some(dir) = router::instance::data_dir() {
        registry.add_rail(&rail_api::ApiRail::test_calendar(dir.join("calendar.json")));
        return (registry, vec!["Isolated instance: a calendar file only, no Gmail or stores".into()]);
    }
    let (api, notes) = rail_api::ApiRail::from_config();
    registry.add_rail(&api);
    registry.add_rail(&rail_commerce::CommerceRail::new());
    (registry, notes)
}

/// The audit file, private to the user, appended to across runs.
fn audit_file() -> Option<(PathBuf, std::fs::File)> {
    let dir = router::instance::data_dir().or_else(|| dirs::data_local_dir().map(|d| d.join("agent-unibrow")))?;
    DirBuilder::new().recursive(true).mode(0o700).create(&dir).ok()?;
    let path = dir.join("unibrow-mcp-audit.jsonl");
    let file = OpenOptions::new().create(true).append(true).mode(0o600).open(&path).ok()?;
    Some((path, file))
}

fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None => {}
        Some("--help" | "-h") => {
            println!("{HELP}");
            return 0.into();
        }
        Some("--tools") => {
            let (registry, notes) = registry(&policy::Policy::load());
            for d in registry.definitions(false) {
                let about = d["description"].as_str().unwrap_or("");
                println!("{:<28} {}", d["name"].as_str().unwrap_or(""), about.split(". ").next().unwrap_or(about));
            }
            for n in notes {
                eprintln!("unibrow-mcp: {n}");
            }
            return 0.into();
        }
        Some(other) => {
            eprintln!("unibrow-mcp: unknown option {other}\n\n{HELP}");
            return 2.into();
        }
    }
    // stdout carries the protocol and nothing else; notes go to stderr.
    let policy = policy::Policy::load();
    let (registry, notes) = registry(&policy);
    for n in notes {
        eprintln!("unibrow-mcp: {n}");
    }
    let audit = audit_file().map(|(path, file)| {
        eprintln!("unibrow-mcp: audit file {}", path.display());
        Box::new(file) as agent_core::stdio::Audit
    });
    if audit.is_none() {
        eprintln!("unibrow-mcp: no audit file (no data folder)");
    }
    let policy = Arc::new(Mutex::new(policy));
    let runtime = match tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("unibrow-mcp: {e}");
            return 1.into();
        }
    };
    let served = runtime.block_on(async {
        let input = tokio::io::BufReader::new(tokio::io::stdin());
        agent_core::stdio::serve(input, tokio::io::stdout(), registry, policy, audit).await
    });
    // A tool may still be blocked on something; the client has gone.
    runtime.shutdown_background();
    match served {
        Ok(()) => 0.into(),
        Err(e) => {
            eprintln!("unibrow-mcp: {e}");
            1.into()
        }
    }
}

#[test]
fn strict_reads_offer_no_tools_without_a_focus_page() {
    let mut policy = policy::Policy::in_memory();
    policy.set_strict_reads(true).unwrap();
    assert!(registry(&policy).0.is_empty());
}
