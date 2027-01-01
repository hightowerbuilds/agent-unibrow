//! The counts added up for a period, the charts' numbers, and the plain
//! facts they show. Jev answers by choosing among the facts, so what it
//! says about the user's activity is always something counted here.

use super::store::{Row, Tally, Who};
use chrono::{Datelike, Duration, NaiveDate as Day};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Range {
    Today,
    #[default]
    Week,
    Month,
    Quarter,
}

impl Range {
    pub const ALL: [Self; 4] = [Self::Today, Self::Week, Self::Month, Self::Quarter];

    pub fn days(self) -> i64 {
        match self {
            Self::Today => 1,
            Self::Week => 7,
            Self::Month => 30,
            Self::Quarter => 90,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Today => "Today",
            Self::Week => "7 days",
            Self::Month => "30 days",
            Self::Quarter => "90 days",
        }
    }

    fn before(self) -> &'static str {
        match self {
            Self::Today => "yesterday",
            Self::Week => "the 7 days before",
            Self::Month => "the 30 days before",
            Self::Quarter => "the 90 days before",
        }
    }
}

/// What the charts measure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Measure {
    Time,
    Pages,
}

impl Measure {
    pub fn of(self, t: &Tally) -> u64 {
        match self {
            Self::Time => t.millis,
            Self::Pages => t.pages,
        }
    }

    pub fn show(self, n: u64) -> String {
        match self {
            Self::Time => duration(n),
            Self::Pages => count(n, "page"),
        }
    }
}

pub fn duration(millis: u64) -> String {
    let minutes = (millis + 30_000) / 60_000;
    match (minutes / 60, minutes % 60) {
        (0, 0) if millis > 0 => "under 1 min".into(),
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

pub fn count(n: u64, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

pub fn hour(h: u32) -> String {
    match h % 24 {
        0 => "12 AM".into(),
        h @ 1..=11 => format!("{h} AM"),
        12 => "12 PM".into(),
        h => format!("{} PM", h - 12),
    }
}

/// Amounts by who did the browsing.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Split {
    pub you: Tally,
    pub agent: Tally,
    pub before: Tally,
}

impl Split {
    fn add(&mut self, who: Who, t: Tally) {
        match who {
            Who::You => self.you.add(t),
            Who::Agent => self.agent.add(t),
            Who::Before => self.before.add(t),
        }
    }

    /// Everything but the agent's.
    pub fn yours(&self) -> Tally {
        let mut t = self.you;
        t.add(self.before);
        t
    }

    pub fn all(&self) -> Tally {
        let mut t = self.yours();
        t.add(self.agent);
        t
    }
}

pub struct Site {
    pub site: String,
    pub split: Split,
    /// Days it was visited on.
    pub days: BTreeSet<Day>,
}

pub struct Report {
    pub range: Range,
    pub today: Day,
    pub first: Day,
    /// By day, or by hour for one day.
    pub bars: Vec<(String, Split)>,
    pub total: Split,
    /// The same length of time just before, if all of it was counted.
    pub previous: Option<Split>,
    /// Time can be compared with the period before.
    time_comparable: bool,
    /// Counting started inside the period: time is missing before it.
    pub since: Option<Day>,
    pub sites: Vec<Site>,
    previous_sites: HashMap<String, Split>,
    /// Monday first, by hour: the user's own browsing.
    pub week: [[Tally; 24]; 7],
}

impl Report {
    /// `rows` reach back at least twice the range. `since` is the day time
    /// started being counted.
    pub fn new(rows: &[Row], range: Range, today: Day, since: Day) -> Self {
        let days = range.days();
        let first = today - Duration::days(days - 1);
        let previous_first = first - Duration::days(days);
        let mut bars = vec![Split::default(); if days == 1 { 24 } else { days as usize }];
        let (mut total, mut previous) = (Split::default(), Split::default());
        let mut sites: BTreeMap<&str, Site> = BTreeMap::new();
        let mut previous_sites: HashMap<String, Split> = HashMap::new();
        let mut week = [[Tally::default(); 24]; 7];
        for r in rows.iter().filter(|r| r.day <= today) {
            if r.day >= first {
                let bar = if days == 1 { r.hour as usize } else { (r.day - first).num_days() as usize };
                bars[bar].add(r.who, r.tally);
                total.add(r.who, r.tally);
                let site = sites
                    .entry(&r.site)
                    .or_insert_with(|| Site { site: r.site.clone(), split: Split::default(), days: BTreeSet::new() });
                site.split.add(r.who, r.tally);
                if r.who != Who::Agent {
                    site.days.insert(r.day);
                    week[r.day.weekday().num_days_from_monday() as usize][r.hour as usize].add(r.tally);
                }
            } else if r.day >= previous_first {
                previous.add(r.who, r.tally);
                previous_sites.entry(r.site.clone()).or_default().add(r.who, r.tally);
            }
        }
        let bars = bars
            .into_iter()
            .enumerate()
            .map(|(i, split)| {
                let label = if days == 1 {
                    hour(i as u32)
                } else {
                    (first + Duration::days(i as i64)).format("%a, %b %-d").to_string()
                };
                (label, split)
            })
            .collect();
        let known_from = rows.iter().map(|r| r.day).min().unwrap_or(today);
        Self {
            range,
            today,
            first,
            bars,
            total,
            previous: (known_from <= previous_first).then_some(previous),
            time_comparable: since <= previous_first,
            since: (since > first).then_some(since),
            sites: sites.into_values().collect(),
            previous_sites,
            week,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.total == Split::default()
    }

    /// Time once there is enough of it to chart, pages until then.
    pub fn natural_measure(&self) -> Measure {
        if self.total.yours().millis >= 10 * 60_000 { Measure::Time } else { Measure::Pages }
    }

    /// Sites with something to show, most first.
    pub fn top(&self, amount: impl Fn(&Split) -> u64) -> Vec<(&Site, u64)> {
        let mut top: Vec<_> = self.sites.iter().map(|s| (s, amount(&s.split))).filter(|(_, n)| *n > 0).collect();
        top.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.site.cmp(&b.0.site)));
        top
    }

    /// Percent change in the user's own browsing from the period before.
    pub fn change(&self, m: Measure) -> Option<i64> {
        if m == Measure::Time && !self.time_comparable {
            return None;
        }
        let (now, then) = (m.of(&self.total.yours()), m.of(&self.previous?.yours()));
        (then > 0).then(|| ((now as f64 / then as f64 - 1.) * 100.).round() as i64)
    }

    pub fn change_line(&self, m: Measure) -> Option<String> {
        let before = self.range.before();
        Some(match self.change(m)? {
            0 => format!("Same as {before}"),
            n if n > 0 => format!("{n}% more than {before}"),
            n => format!("{}% less than {before}", -n),
        })
    }

    pub fn busiest(&self, m: Measure) -> Option<(&str, u64)> {
        let best = self.bars.iter().map(|(label, s)| (label.as_str(), m.of(&s.yours()))).rev().max_by_key(|(_, n)| *n)?;
        (best.1 > 0).then_some(best)
    }

    /// The hour of the day with the most browsing.
    fn peak_hour(&self, m: Measure) -> Option<(u32, u64)> {
        let at = |h: usize| self.week.iter().map(|d| m.of(&d[h])).sum::<u64>();
        let best = (0..24).map(|h| (h as u32, at(h))).rev().max_by_key(|(_, n)| *n)?;
        (best.1 > 0).then_some(best)
    }

    fn period(&self) -> String {
        match self.range {
            Range::Today => "today".into(),
            r => format!("in the last {}", r.label()),
        }
    }

    /// True sentences about the period, for showing and for Jev to choose
    /// among. Time is left out until it has been counted.
    pub fn facts(&self) -> Vec<String> {
        let mut out = Vec::new();
        let yours = self.total.yours();
        let period = self.period();
        let percent = |part: u64, whole: u64| (part * 100 + whole / 2) / whole.max(1);
        let sites_visited = self.sites.iter().filter(|s| s.split.yours().pages + s.split.yours().millis > 0).count() as u64;
        if yours.pages > 0 {
            out.push(format!("You opened {} on {} {period}.", count(yours.pages, "page"), count(sites_visited, "site")));
        }
        if yours.millis > 0 {
            let partial = self.since.map(|d| format!(" Time has been counted since {}.", d.format("%b %-d"))).unwrap_or_default();
            out.push(format!("You spent {} browsing {period}.{partial}", duration(yours.millis)));
        }
        for m in [Measure::Time, Measure::Pages] {
            let (what, verb) = match m {
                Measure::Time => ("time browsing", "spent"),
                Measure::Pages => ("pages", "opened"),
            };
            let all = m.of(&yours);
            if let Some(n) = self.change(m).filter(|n| *n != 0) {
                let (size, more) = (n.abs(), if n > 0 { "more" } else if m == Measure::Time { "less" } else { "fewer" });
                out.push(format!("You {verb} {size}% {more} {what} than {}.", self.range.before()));
            }
            if let Some((label, n)) = self.busiest(m).filter(|(_, n)| *n < all) {
                let unit = if self.range == Range::Today { "hour" } else { "day" };
                out.push(format!("Your busiest {unit} was {label}, with {}.", m.show(n)));
            }
            if self.range != Range::Today
                && let Some((h, n)) = self.peak_hour(m)
            {
                out.push(format!("You browse most between {} and {}: {} {period}.", hour(h), hour(h + 1), m.show(n)));
            }
            let top = self.top(|s| m.of(&s.yours()));
            if top.len() > 3 {
                let three: u64 = top[..3].iter().map(|(_, n)| n).sum();
                let names = format!("{}, {} and {}", top[0].0.site, top[1].0.site, top[2].0.site);
                let of = if m == Measure::Time { "your time" } else { "the pages you opened" };
                out.push(format!("{names} made up {}% of {of}.", percent(three, all)));
            }
            for (i, (s, n)) in top.iter().take(8).enumerate() {
                let rank = match (i, m) {
                    (0, Measure::Time) => "the site you spent the most time on",
                    (0, Measure::Pages) => "the site you opened the most pages on",
                    _ => "",
                };
                let days = count(s.days.len() as u64, "day");
                let of = if m == Measure::Time { "your time" } else { "your pages" };
                let amount = format!("{} ({}% of {of}) on {days}", m.show(*n), percent(*n, all));
                out.push(match rank {
                    "" => format!("{}: {amount}.", s.site),
                    rank => format!("{} was {rank}: {amount}.", s.site),
                });
            }
            let late: u64 = self.week.iter().flat_map(|d| d[23..].iter().chain(&d[..5])).map(|t| m.of(t)).sum();
            if late > 0 {
                let of = if m == Measure::Time { "your time" } else { "the pages you opened" };
                out.push(format!("{}% of {of} was late at night, between 11 PM and 5 AM.", percent(late, all)));
            }
            if matches!(self.range, Range::Month | Range::Quarter) && self.previous.is_some() {
                let days = |weekend: bool| (0..self.range.days()).filter(|i| ((self.first + Duration::days(*i)).weekday().num_days_from_monday() > 4) == weekend).count() as u64;
                let sum = |d: &[[Tally; 24]]| d.iter().flatten().map(|t| m.of(t)).sum::<u64>();
                let (work, weekend) = (sum(&self.week[..5]) / days(false).max(1), sum(&self.week[5..]) / days(true).max(1));
                out.push(format!("A weekday averages {} and a weekend day {}.", m.show(work), m.show(weekend)));
            }
            if self.change(m).is_some() {
                let moved = |up: bool| {
                    let names: BTreeSet<&str> =
                        self.sites.iter().map(|s| s.site.as_str()).chain(self.previous_sites.keys().map(String::as_str)).collect();
                    names
                        .into_iter()
                        .map(|name| {
                            let now = self.sites.iter().find(|s| s.site == name).map_or(0, |s| m.of(&s.split.yours()));
                            let then = self.previous_sites.get(name).map_or(0, |s| m.of(&s.yours()));
                            (name, now, then)
                        })
                        .filter(|(_, now, then)| *then > 0 && if up { now > then } else { now < then })
                        .max_by_key(|(_, now, then)| now.abs_diff(*then))
                };
                for (up, word) in [(true, "grew"), (false, "dropped")] {
                    if let Some((name, now, then)) = moved(up) {
                        out.push(format!("{name} {word} the most: {}, from {} {}.", m.show(now), m.show(then), self.range.before()));
                    }
                }
            }
        }
        if self.previous.is_some() {
            let new: Vec<_> = self
                .top(|s| s.yours().pages)
                .into_iter()
                .filter(|(s, _)| !self.previous_sites.contains_key(&s.site))
                .map(|(s, _)| s.site.as_str())
                .collect();
            if !new.is_empty() {
                let some = new[..new.len().min(3)].join(", ");
                out.push(format!("{} you hadn't visited in {}, such as {some}.", count(new.len() as u64, "site"), self.range.before()));
            }
        }
        if self.range != Range::Today && self.previous.is_some() {
            let quiet = self.bars.iter().filter(|(_, s)| s.yours() == Tally::default()).count() as u64;
            if quiet > 0 {
                out.push(format!("You didn't browse at all on {} {period}.", count(quiet, "day")));
            }
        }
        let agent = self.total.agent;
        if agent.pages > 0 {
            out.push(format!("Your agent opened {} {period} and worked in the browser for {}.", count(agent.pages, "page"), duration(agent.millis)));
            if let Some((s, n)) = self.top(|s| s.agent.pages).first() {
                out.push(format!("The agent used {} the most: {}.", s.site, count(*n, "page")));
            }
        }
        let blocked = self.total.all().blocked;
        if blocked > 0 {
            out.push(format!("Unibrow blocked {} {period}.", count(blocked, "ad or tracker request")));
            if let Some((s, n)) = self.top(|s| s.all().blocked).first() {
                out.push(format!("{} had the most blocked: {n}.", s.site));
            }
        }
        out
    }

    /// The charts as text, for Jev: totals by day, hour and site.
    pub fn chart_text(&self) -> String {
        let both = |t: &Tally| format!("{}, {}", count(t.pages, "page"), duration(t.millis));
        let mut out = format!("The user's browser activity, {} to {}.\n", self.first, self.today);
        if let Some(since) = self.since {
            out += &format!("Time was only counted from {since}.\n");
        }
        out += if self.range == Range::Today { "\nBy hour:\n" } else { "\nBy day:\n" };
        for (label, s) in self.bars.iter().filter(|(_, s)| *s != Split::default()) {
            out += &format!("{label}: {}", both(&s.yours()));
            if s.agent != Tally::default() {
                out += &format!("; agent {}", both(&s.agent));
            }
            out.push('\n');
        }
        out += "\nBy site:\n";
        for (s, _) in self.top(|s| s.yours().pages * 60_000 + s.yours().millis).into_iter().take(25) {
            out += &format!("{}: {} on {}\n", s.site, both(&s.split.yours()), count(s.days.len() as u64, "day"));
        }
        out += "\nBy hour of the day:\n";
        for h in 0..24 {
            let mut t = Tally::default();
            self.week.iter().for_each(|d| t.add(d[h]));
            if t != Tally::default() {
                out += &format!("{}: {}\n", hour(h as u32), both(&t));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(n: i64) -> Day {
        // A Wednesday.
        Day::from_ymd_opt(2026, 12, 30).unwrap() - Duration::days(n)
    }

    fn row(ago: i64, hour: u32, site: &str, who: Who, minutes: u64, pages: u64) -> Row {
        Row { day: day(ago), hour, site: site.into(), who, tally: Tally { millis: minutes * 60_000, pages, blocked: pages } }
    }

    fn sample() -> Vec<Row> {
        vec![
            row(0, 21, "video.test", Who::You, 90, 3),
            row(1, 21, "video.test", Who::You, 30, 2),
            row(1, 23, "news.test", Who::You, 30, 10),
            row(2, 9, "shop.test", Who::Agent, 5, 7),
            row(2, 9, "new.test", Who::You, 0, 1),
            row(8, 9, "news.test", Who::You, 60, 20),
            row(8, 9, "video.test", Who::You, 15, 1),
            row(13, 9, "news.test", Who::You, 0, 1),
        ]
    }

    #[test]
    fn adds_up_a_week_and_compares_it() {
        let r = Report::new(&sample(), Range::Week, day(0), day(13));
        assert_eq!(r.bars.len(), 7);
        assert_eq!(r.bars[6].1.you.pages, 3);
        assert_eq!((r.total.yours().millis / 60_000, r.total.yours().pages), (150, 16));
        assert_eq!(r.total.agent.pages, 7);
        assert_eq!((r.change(Measure::Time), r.change(Measure::Pages)), (Some(100), Some(-27)));
        assert_eq!(r.top(|s| s.yours().millis)[0].0.site, "video.test");
        assert_eq!(r.week[2][21].pages, 3, "Wednesday at 9 PM");
        let facts = r.facts().join("\n");
        for expected in [
            "You spent 2 h 30 min browsing in the last 7 days.",
            "You spent 100% more time browsing than the 7 days before.",
            "You opened 27% fewer pages than the 7 days before.",
            "video.test was the site you spent the most time on: 2 h (80% of your time) on 2 days.",
            "20% of your time was late at night",
            "You browse most between 9 PM and 10 PM",
            "video.test grew the most: 2 h, from 15 min the 7 days before.",
            "1 site you hadn't visited in the 7 days before, such as new.test.",
            "You didn't browse at all on 4 days",
            "Your agent opened 7 pages in the last 7 days and worked in the browser for 5 min.",
        ] {
            assert!(facts.contains(expected), "{expected}\nmissing from\n{facts}");
        }
    }

    #[test]
    fn says_nothing_it_cannot_know() {
        // Time started being counted yesterday; history reaches back a week.
        let mut rows = sample();
        rows.truncate(5);
        let r = Report::new(&rows, Range::Week, day(0), day(1));
        assert_eq!((r.change(Measure::Time), r.change(Measure::Pages)), (None, None));
        assert_eq!(r.since, Some(day(1)));
        let facts = r.facts().join("\n");
        assert!(facts.contains("Time has been counted since Dec 29."), "{facts}");
        assert!(!facts.contains("before") && !facts.contains("didn't browse"), "{facts}");
        let empty = Report::new(&[], Range::Month, day(0), day(0));
        assert!(empty.is_empty() && empty.facts().is_empty() && empty.busiest(Measure::Time).is_none());
    }

    #[test]
    fn today_goes_by_hour() {
        let r = Report::new(&sample(), Range::Today, day(0), day(13));
        assert_eq!(r.bars.len(), 24);
        assert_eq!(r.busiest(Measure::Time), Some(("9 PM", 90 * 60_000)));
        assert!(r.chart_text().contains("9 PM: 3 pages, 1 h 30 min"), "{}", r.chart_text());
    }

    #[test]
    fn amounts_read_naturally() {
        assert_eq!([0, 5_000, 60_000, 3_600_000, 5_400_000].map(duration), ["0 min", "under 1 min", "1 min", "1 h", "1 h 30 min"]);
        assert_eq!([0, 11, 12, 13, 24].map(hour), ["12 AM", "11 AM", "12 PM", "1 PM", "12 AM"]);
    }
}
