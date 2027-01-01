//! Which pages are the user's private ones: mail, messages, files, money,
//! health, and accounts. An agent can't hand those to Jev, which another
//! company runs, unless the user says so each time (ask_jev.rs), and the
//! checks around a click leave Jev out there (`Browser::assess`).
//!
//! Decided here, without a model, from the address, the page's words and
//! whether it offers to sign out. It can't know every private site, so it
//! leans towards asking.

use url::Url;

/// Run in an isolated world: whether the page shows a way to sign out.
pub(super) const SIGNED_IN_JS: &str = r#"(() => {
  const out = /^(sign|log)[\s-]?(out|off)$/i;
  const says = e => [e.innerText, e.value, e.getAttribute('aria-label'), e.title].some(t => out.test(String(t || '').trim()));
  const shown = e => { const r = e.getBoundingClientRect(); return r.width > 0 && r.height > 0; };
  return Array.from(document.querySelectorAll('a, button, input[type=submit], input[type=button], [role=button], [role=menuitem]'))
    .some(e => says(e) && shown(e));
})()"#;

const MAIL: &str = "your mail";
const MESSAGES: &str = "your messages";
const FILES: &str = "your files or calendar";
const MONEY: &str = "banking or money";
const HEALTH: &str = "health";
const ACCOUNT: &str = "an account page";
const SIGNED_IN: &str = "a page you're signed in to";

/// Sites that are private throughout, with their subdomains.
const SITES: &[(&str, &[&str])] = &[
    (MAIL, &["gmail.com", "outlook.com", "outlook.live.com", "outlook.office.com", "outlook.office365.com", "hotmail.com",
        "mail.ru", "app.fastmail.com", "app.hey.com", "app.tuta.com", "mail.proton.me"]),
    (MESSAGES, &["web.whatsapp.com", "messenger.com", "web.telegram.org", "app.slack.com", "teams.microsoft.com",
        "teams.live.com", "messages.google.com", "chat.google.com", "voice.google.com"]),
    (FILES, &["docs.google.com", "drive.google.com", "calendar.google.com", "photos.google.com", "keep.google.com",
        "contacts.google.com", "onedrive.live.com", "icloud.com", "sharepoint.com"]),
    (MONEY, &["chase.com", "bankofamerica.com", "wellsfargo.com", "citi.com", "capitalone.com", "pnc.com", "truist.com",
        "ally.com", "discover.com", "americanexpress.com", "schwab.com", "fidelity.com", "vanguard.com", "etrade.com",
        "robinhood.com", "paypal.com", "venmo.com", "cash.app", "wise.com", "revolut.com", "dashboard.stripe.com",
        "coinbase.com", "kraken.com", "binance.com", "navyfederal.org", "usaa.com", "sofi.com", "chime.com",
        "creditkarma.com", "experian.com", "equifax.com", "transunion.com", "turbotax.intuit.com", "irs.gov", "ssa.gov",
        "id.me", "app.ynab.com", "app.monarchmoney.com", "hsbc.com", "hsbc.co.uk", "barclays.co.uk", "natwest.com",
        "santander.com", "santander.co.uk", "monzo.com"]),
    (HEALTH, &["mychart.com", "mychart.org", "followmyhealth.com", "healthcare.gov", "medicare.gov", "mymedicare.gov",
        "kaiserpermanente.org", "myquest.questdiagnostics.com", "myuhc.com", "patient.labcorp.com"]),
];

/// Names ending in "bank" that aren't banks.
const NOT_BANKS: &[&str] = &["worldbank", "foodbank", "databank", "powerbank", "burbank", "bloodbank"];

/// Words that are a whole part of an address's path on private pages.
const PATHS: &[(&str, &[&str])] = &[
    (MAIL, &["webmail", "owa", "roundcube"]),
    (MESSAGES, &["inbox", "messages", "dms", "direct"]),
    (MONEY, &["billing", "banking", "wallet", "payment", "payments", "payment-methods", "checkout", "statements",
        "transactions", "invoices", "payroll"]),
    (HEALTH, &["mychart", "patient", "patient-portal", "patientportal", "prescriptions", "medical-records", "test-results"]),
    (ACCOUNT, &["account", "accounts", "my-account", "myaccount", "my_account", "settings", "preferences", "orders",
        "my-orders", "order-history", "order-details", "your-orders", "your-account", "addresses"]),
];

/// Parts of an address that mean it's writing *about* accounts and billing.
const PUBLIC: &[&str] = &["help", "docs", "doc", "documentation", "support", "blog", "wiki", "faq", "articles", "article", "news", "kb"];

/// Phrases a page of someone's own records has. Two are needed, or one
/// where the user is signed in, so an article that uses one isn't caught.
const RECORDS: &[(&str, &[&str])] = &[
    (MONEY, &["available balance", "current balance", "account ending in", "account number", "routing number",
        "recent transactions", "statement balance", "minimum payment due", "credit score"]),
    (HEALTH, &["your test results", "your medications", "your appointments", "upcoming appointments", "medical record number",
        "date of birth", "your care team", "your prescriptions", "member id"]),
];

/// Folder names that only a mailbox lists together.
const FOLDERS: &[&str] = &["inbox", "sent", "sent mail", "sent items", "drafts", "spam", "junk", "junk email", "trash", "deleted items", "archive"];

fn on_site(host: &str, site: &str) -> bool {
    host.strip_suffix(site).is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
}

fn bank_name(label: &str) -> bool {
    label == "bank"
        || label.contains("banking")
        || label.contains("creditunion")
        || (label.ends_with("bank") && !NOT_BANKS.iter().any(|n| label.ends_with(n)))
}

fn from_address(url: &str) -> Option<&'static str> {
    let Some(url) = Url::parse(url).ok() else { return Some(ACCOUNT) };
    let host = url.host_str().unwrap_or_default().trim_end_matches('.').to_ascii_lowercase();
    if let Some((kind, _)) = SITES.iter().find(|(_, sites)| sites.iter().any(|s| on_site(&host, s))) {
        return Some(kind);
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.iter().any(|l| matches!(*l, "mail" | "webmail" | "owa" | "roundcube")) {
        return Some(MAIL);
    }
    if labels.iter().any(|l| bank_name(l)) {
        return Some(MONEY);
    }
    if labels.iter().any(|l| l.contains("mychart") || l.contains("patientportal") || *l == "patient" || *l == "myhealth") {
        return Some(HEALTH);
    }
    let path = url.path().to_ascii_lowercase();
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).map(|p| p.split('.').next().unwrap_or(p)).collect();
    if labels.iter().chain(&parts).any(|p| PUBLIC.contains(p)) {
        return None;
    }
    if labels.iter().any(|l| matches!(*l, "account" | "accounts" | "myaccount" | "billing")) {
        return Some(ACCOUNT);
    }
    PATHS.iter().find(|(_, words)| parts.iter().any(|p| words.contains(p))).map(|(kind, _)| *kind)
}

fn from_text(text: &str, signed_in: bool) -> Option<&'static str> {
    let text = text.to_lowercase();
    let folders: std::collections::HashSet<&str> = text
        .lines()
        .flat_map(|l| l.split('\t'))
        // "Inbox (3)", "Drafts 12"
        .map(|l| l.trim_end_matches(|c: char| c.is_ascii_digit() || " (),+".contains(c)).trim())
        .filter(|l| FOLDERS.contains(l))
        .collect();
    if folders.contains("inbox") && folders.len() >= 3 {
        return Some(MAIL);
    }
    let needed = if signed_in { 1 } else { 2 };
    RECORDS.iter().find(|(_, phrases)| phrases.iter().filter(|p| text.contains(**p)).count() >= needed).map(|(kind, _)| *kind)
}

/// Whether an address alone says so.
pub(super) fn private_address(url: &str) -> bool {
    from_address(url).is_some()
}

/// What makes this page private, or `None` for one anybody could read.
/// `signed_in` is `None` when the page couldn't be checked, which counts
/// as private.
pub(super) fn why_private(url: &str, text: &str, signed_in: Option<bool>) -> Option<&'static str> {
    from_address(url)
        .or_else(|| from_text(text, signed_in != Some(false)))
        .or_else(|| (signed_in != Some(false)).then_some(SIGNED_IN))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_addresses_are_recognized() {
        for (url, kind) in [
            ("https://mail.google.com/mail/u/0/#inbox", MAIL),
            ("https://webmail.example.org/", MAIL),
            ("https://example.org/roundcube/?_task=mail", MAIL),
            ("https://secure.chase.com/web/auth", MONEY),
            ("https://WWW.CHASE.COM./", MONEY),
            ("https://www.firstnationalbank.com/", MONEY),
            ("https://onlinebanking.example.com/", MONEY),
            ("https://some.bank/", MONEY),
            ("https://mychart.stlukes.example/", HEALTH),
            ("https://clinic.example/MyChart/Home", HEALTH),
            ("https://shop.example/account/addresses", ACCOUNT),
            ("https://shop.example/gp/your-account/order-details?id=1", ACCOUNT),
            ("https://social.example/messages/42", MESSAGES),
            ("https://docs.google.com/document/d/1", FILES),
            ("not an address", ACCOUNT),
        ] {
            assert_eq!(why_private(url, "", Some(false)), Some(kind), "{url}");
        }
    }

    #[test]
    fn public_pages_are_left_alone() {
        for url in [
            "https://en.wikipedia.org/wiki/Bank",
            "https://data.worldbank.org/indicator",
            "https://www.burbank.com/",
            "https://notchase.com/",
            "https://chase.com.example.org/",
            "https://docs.stripe.com/billing/quickstart",
            "https://shop.example/help/account",
            "https://shop.example/products/wallet-brown",
            "https://news.example/2026/accounting",
        ] {
            assert_eq!(why_private(url, "Our guide explains what an account number is.", Some(false)), None, "{url}");
        }
    }

    #[test]
    fn private_words_count_on_sites_nobody_listed() {
        let at = "https://golden.example/home";
        assert_eq!(why_private(at, "Available balance\t$812.20\nRecent transactions", Some(false)), Some(MONEY));
        assert_eq!(why_private(at, "Available balance $812.20", Some(true)), Some(MONEY));
        assert_eq!(why_private(at, "Compose\nInbox (3)\nSent\nDrafts 2\nHello", Some(false)), Some(MAIL));
        assert_eq!(why_private(at, "Hello", Some(true)), Some(SIGNED_IN));
    }

    #[test]
    fn a_page_that_could_not_be_checked_is_private() {
        assert_eq!(why_private("https://shop.example/", "Hello", None), Some(SIGNED_IN));
    }
}
