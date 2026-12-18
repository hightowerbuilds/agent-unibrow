//! Site scope (roadmap 6.3): with "Only act on focus sites" on, the agent
//! may read and navigate anywhere, but clicking, typing, pressing keys,
//! choosing options, answering dialogs, uploading or signing in on a site
//! that isn't in focus waits for the user's approval.
//!
//! A focus site covers its subdomains: `amazon.com` covers
//! `smile.amazon.com`. Approving with "Always allow on this site" adds the
//! site to the scope for later calls.

/// Pseudo tool name under which sites allowed outside focus are kept in
/// the always-allow list.
pub(crate) const SCOPE_KEY: &str = "site_scope";

use router::site::normalize;

/// Whether `site` is one of `focus` or a subdomain of one.
pub(crate) fn in_focus(site: &str, focus: &[String]) -> bool {
    let site = normalize(site);
    if site.is_empty() {
        return false;
    }
    focus.iter().map(|f| normalize(f)).filter(|f| !f.is_empty()).any(|f| {
        site == f || site.ends_with(&format!(".{f}"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matching() {
        let focus = vec!["amazon.com".to_string(), "www.Sweetwater.com".to_string()];
        assert!(in_focus("amazon.com", &focus));
        assert!(in_focus("www.amazon.com", &focus));
        assert!(in_focus("smile.amazon.com", &focus));
        assert!(in_focus("sweetwater.com", &focus));
        assert!(!in_focus("notamazon.com", &focus));
        assert!(!in_focus("amazon.com.evil.net", &focus));
        assert!(!in_focus("", &focus));
        assert!(!in_focus("example.com", &[]));
        // Ports don't matter, the host does.
        assert!(in_focus("localhost:8080", &["localhost".into()]));
        assert!(!in_focus("127.0.0.1", &["localhost".into()]));
    }
}
