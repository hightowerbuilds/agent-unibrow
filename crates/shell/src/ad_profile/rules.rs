//! Deterministic, offline simulation. No page text, requests or model inputs.
use chrono::{Duration, NaiveDate as Day};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(super) enum Kind {
    Store,
    Product,
    Cart,
}
impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Store => "Store",
            Self::Product => "Product",
            Self::Cart => "Cart",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(super) struct Row {
    pub day: Day,
    pub site: &'static str,
    pub kind: Kind,
}

pub(super) type Rows = BTreeSet<Row>;

// Exact host, broad topic, known product and cart paths. Unrecognized routes
// (including search, account, orders and checkout) yield no observation.
pub(super) const SITES: &[(&str, &str, &str, &str)] = &[
    ("sweetwater.com", "Music gear", "/store/detail/", "/store/cart"),
    ("reverb.com", "Music gear", "/item/", "/cart"),
    ("guitarcenter.com", "Music gear", "/product/", "/cart"),
    ("bookshop.org", "Books", "/book/", "/cart"),
    ("barnesandnoble.com", "Books", "/w/", "/checkout/cart"),
    ("rei.com", "Outdoor gear", "/product/", "/shopping-cart"),
    ("backcountry.com", "Outdoor gear", "/product/", "/cart"),
];

pub(super) fn topic(site: &str) -> &'static str {
    SITES.iter().find(|s| s.0 == site).map_or("Music gear", |s| s.1)
}

pub(super) fn classify(input: &str) -> Option<(&'static str, Kind)> {
    let url = url::Url::parse(input).ok()?;
    if url.scheme() != "https" || url.port().is_some() || !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    let host = router::site::bare_host(url.domain()?);
    let &(site, _, product, cart) = SITES.iter().find(|s| s.0 == host)?;
    let path = url.path().trim_end_matches('/');
    let kind = if path.is_empty() {
        Kind::Store
    } else if path == cart {
        Kind::Cart
    } else if path.starts_with(product) && path.len() > product.len() {
        Kind::Product
    } else {
        return None;
    };
    Some((site, kind))
}

pub(super) fn sample(today: Day) -> Rows {
    use Kind::*;
    [
        (5, "strings.example", Product),
        (3, "strings.example", Product),
        (1, "strings.example", Product),
        (1, "strings.example", Cart),
        (9, "pedals.example", Product),
        (12, "keys.example", Store),
    ]
    .into_iter()
    .map(|(age, site, kind)| Row {
        day: today - Duration::days(age),
        site,
        kind,
    })
    .collect()
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Rule {
    Interest(&'static str),
    Returning(&'static str),
    Shopping(&'static str),
}

pub(super) struct Audience {
    pub rule: Rule,
    pub evidence: Vec<Row>,
    pub days: usize,
    pub cart: bool,
    pub expires: Option<Day>,
}

impl Rule {
    pub fn name(self) -> String {
        match self {
            Self::Interest(t) => format!("{t} interest"),
            Self::Returning(s) => format!("Returning to {s}"),
            Self::Shopping(s) => format!("Considering a purchase · {s}"),
        }
    }
    pub fn ad(self) -> String {
        match self {
            Self::Interest(t) => format!("Discover what's new in {} this week.", t.to_lowercase()),
            Self::Returning(s) => format!("Welcome back. See the latest arrivals at {s}."),
            Self::Shopping(s) => format!("Still looking? Explore this week's offers at {s}."),
        }
    }
    pub fn caveat(self) -> &'static str {
        match self {
            Self::Interest(_) => "You might be researching a gift for someone else.",
            Self::Returning(_) => "Returning to a store can mean checking an existing order.",
            Self::Shopping(_) => "A cart view doesn't tell us if you bought anything.",
        }
    }
    fn window(self) -> i64 {
        match self {
            Self::Interest(_) => 30,
            Self::Returning(_) => 14,
            Self::Shopping(_) => 7,
        }
    }
    fn minimum(self) -> usize {
        match self {
            Self::Interest(_) => 3,
            _ => 2,
        }
    }
    fn evaluate(self, rows: &[Row], today: Day) -> Audience {
        let period = Duration::days(self.window());
        let evidence: Vec<_> = rows
            .iter()
            .copied()
            .filter(|r| {
                r.day <= today
                    && r.day > today - period
                    && match self {
                        Self::Interest(t) => topic(r.site) == t,
                        Self::Returning(s) => r.site == s,
                        Self::Shopping(s) => r.site == s && r.kind != Kind::Store,
                    }
            })
            .collect();
        let days: BTreeSet<_> = evidence
            .iter()
            .filter(|r| !matches!(self, Self::Shopping(_)) || r.kind == Kind::Product)
            .map(|r| r.day)
            .collect();
        let cart = evidence.iter().filter(|r| r.kind == Kind::Cart).map(|r| r.day).max();
        // The oldest required day among the most recent qualifying days
        // determines expiry. A required cart can expire even earlier.
        let expires = days.iter().rev().nth(self.minimum() - 1).and_then(|&d| {
            let first = if matches!(self, Self::Shopping(_)) {
                d.min(cart?)
            } else {
                d
            };
            Some(first + period)
        });
        Audience {
            rule: self,
            evidence,
            days: days.len(),
            cart: cart.is_some(),
            expires,
        }
    }
}

impl Audience {
    pub fn progress(&self) -> String {
        let n = self.days;
        let days = if n == 1 { "day" } else { "days" };
        let min = self.rule.minimum();
        let window = self.rule.window();
        match self.rule {
            Rule::Shopping(_) => format!(
                "Product views on {n} {days} · minimum {min} · cart {} · last {window} days",
                if self.cart { "seen" } else { "needed" }
            ),
            Rule::Interest(_) => {
                format!("Visited this category on {n} {days} · minimum {min} in the last {window} days")
            }
            Rule::Returning(_) => format!("Visited on {n} {days} · minimum {min} in the last {window} days"),
        }
    }
}

#[derive(Default)]
pub(super) struct Preview {
    pub site: Option<&'static str>,
    pub ignore_cart: bool,
    pub ignore_product: bool,
}

pub(super) struct Report {
    pub rows: Vec<Row>,
    pub audiences: Vec<Audience>,
    pub sites: BTreeSet<&'static str>,
    pub days: BTreeSet<Day>,
}

impl Preview {
    pub fn report(&self, all: &Rows, today: Day) -> Report {
        let sites: BTreeSet<_> = all.iter().map(|r| r.site).collect();
        let rows: Vec<_> = all
            .iter()
            .copied()
            .filter(|r| {
                self.site.is_none_or(|s| s == r.site)
                    && !(self.ignore_cart && r.kind == Kind::Cart)
                    && !(self.ignore_product && r.kind == Kind::Product)
            })
            .collect();
        let days = rows.iter().map(|r| r.day).collect();
        let topics: BTreeSet<_> = sites.iter().map(|s| topic(s)).collect();
        let rules = sites
            .iter()
            .map(|&s| Rule::Shopping(s))
            .chain(topics.into_iter().map(Rule::Interest))
            .chain(sites.iter().map(|&s| Rule::Returning(s)));
        let mut audiences: Vec<_> = rules.map(|rule| rule.evaluate(&rows, today)).collect();
        audiences.sort_by_key(|a| a.expires.is_none());
        Report {
            rows,
            audiences,
            sites,
            days,
        }
    }
}
