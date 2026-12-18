//! Site keys. Focus sites, saved logins, site scope, playbooks and Jev's
//! records all name a site the same way: its host in lowercase, without a
//! leading `www.` and without a port. One place builds that key, so a site
//! saved by one part of the app is found by the others.

/// A host as sites are keyed: lowercase, without a leading `www.`.
pub fn bare_host(host: &str) -> String {
    let host = host.trim().to_ascii_lowercase();
    host.strip_prefix("www.").unwrap_or(&host).to_string()
}

/// The site key for what a person typed or a page reported: a URL, a host,
/// or a host with a port or path. `https://www.Example.com:8443/login`
/// and `example.com` both give `example.com`.
pub fn normalize(input: &str) -> String {
    let s = input.trim();
    let s = s.split_once("://").map_or(s, |(_, rest)| rest);
    // The host ends at the path, and browsers read `\` as `/`.
    let s = s.split(['/', '\\', '?', '#']).next().unwrap_or("");
    // `user:password@host` names the host.
    let s = s.rsplit_once('@').map_or(s, |(_, host)| host);
    let host = match s.rsplit_once(':') {
        Some((host, port)) if port.chars().all(|c| c.is_ascii_digit()) => host,
        _ => s,
    };
    bare_host(host)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bare_host_drops_case_and_one_www() {
        assert_eq!(bare_host("WWW.Example.com"), "example.com");
        assert_eq!(bare_host(" shop.example.com "), "shop.example.com");
        // Only a leading label, and only once.
        assert_eq!(bare_host("wwwexample.com"), "wwwexample.com");
        assert_eq!(bare_host("www.www.example.com"), "www.example.com");
        assert_eq!(bare_host(""), "");
    }

    #[test]
    fn normalize_takes_urls_hosts_and_paths() {
        assert_eq!(normalize("https://www.Sweetwater.com/login?x=1"), "sweetwater.com");
        assert_eq!(normalize("accounts.example.com/signin"), "accounts.example.com");
        assert_eq!(normalize("  example.com "), "example.com");
        assert_eq!(normalize("example.com?next=/a"), "example.com");
        assert_eq!(normalize("example.com#top"), "example.com");
        assert_eq!(normalize(""), "");
    }

    #[test]
    fn normalize_drops_ports_however_the_site_is_written() {
        // A site typed with its port and the same site read from a page's
        // address must give one key.
        assert_eq!(normalize("localhost:8080"), "localhost");
        assert_eq!(normalize("http://localhost:8080/shop.html"), "localhost");
        assert_eq!(normalize("www.example.com:443"), "example.com");
        assert_eq!(normalize("https://user:secret@www.example.com:8443/a"), "example.com");
        // Not ports: an IPv6 address, and a colon with no number after it.
        assert_eq!(normalize("[::1]"), "[::1]");
        assert_eq!(normalize("http://[::1]:8080/"), "[::1]");
        assert_eq!(normalize("example.com:abc"), "example.com:abc");
    }

    #[test]
    fn normalize_names_the_host_a_browser_would_open() {
        // An address inside the query or the sign-in part is not the site.
        assert_eq!(normalize("https://evil.test/?next=https://shop.test/"), "evil.test");
        assert_eq!(normalize("https://shop.test@evil.test/"), "evil.test");
        assert_eq!(normalize("https://shop.test:443@evil.test/"), "evil.test");
        assert_eq!(normalize("https://evil.test\\@shop.test/"), "evil.test");
        assert_eq!(normalize("https://evil.test?@shop.test"), "evil.test");
        assert_eq!(normalize("https://shop.test#@evil.test"), "shop.test");
    }
}
