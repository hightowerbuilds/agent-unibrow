//! What the UI shows from the stores, read once per change.
//!
//! The sidebar and the toolbar are redrawn many times a second while an
//! agent works or a page loads. They used to ask SQLite for their lists on
//! every one of those frames. Each store now has a revision that moves
//! when anything in it changes ([`Browsing::revision`], [`Chats::revision`],
//! [`vault::revision`]), and a [`Kept`] value is read again only when the
//! revision (or what is asked for) is different. Nothing shown is ever
//! older than the store.

use browsing::jev_sites::JevSite;
use browsing::sitemap::{RecordedAction, SiteMap};
use browsing::{Bookmark, Browsing, FocusSite, HistoryQuery, Visit, Watch};
use chats::{Chat, Chats};
use rail_browser::vault::{self, Login};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// One value read from a store, with the revision and the question it
/// answers.
pub(crate) struct Kept<T> {
    slot: RefCell<Option<(u64, String, Rc<T>)>>,
}

impl<T> Default for Kept<T> {
    fn default() -> Self {
        Self { slot: RefCell::new(None) }
    }
}

impl<T> Kept<T> {
    /// The kept value if it was read at `revision` for `key`; otherwise
    /// what `read` returns, which is kept from now on.
    pub(crate) fn get(&self, revision: u64, key: &str, read: impl FnOnce() -> T) -> Rc<T> {
        let kept = match &*self.slot.borrow() {
            Some((r, k, value)) if *r == revision && k == key => Some(value.clone()),
            _ => None,
        };
        kept.unwrap_or_else(|| {
            // The revision was taken before reading: a change made while
            // reading is read again on the next frame.
            let value = Rc::new(read());
            *self.slot.borrow_mut() = Some((revision, key.to_string(), value.clone()));
            value
        })
    }
}

/// Everything the focus-site page shows about one site.
pub(crate) struct SitePage {
    pub map: SiteMap,
    pub actions: Vec<RecordedAction>,
    pub visits: Vec<Visit>,
}

type WatchedSites = std::collections::BTreeMap<Option<String>, Vec<Watch>>;

/// The sidebar's lists.
#[derive(Default)]
pub(crate) struct Lists {
    focus: Kept<Vec<FocusSite>>,
    bookmarks: Kept<Vec<Bookmark>>,
    pinned: Kept<HashSet<String>>,
    history: Kept<Vec<Visit>>,
    jev: Kept<HashMap<String, JevSite>>,
    watches: Kept<WatchedSites>,
    site: Kept<SitePage>,
    logins: Kept<Vec<Login>>,
    site_pages: Kept<Vec<(String, String)>>,
    open_chats: Kept<Vec<Chat>>,
}

impl Lists {
    /// The pages of `site` visited most: (address, title).
    pub(crate) fn site_pages(&self, store: &Browsing, site: &str, days: u32) -> Rc<Vec<(String, String)>> {
        self.site_pages.get(store.revision(), &format!("{days} {site}"), || store.top_pages(site, days, 5))
    }

    pub(crate) fn focus_sites(&self, store: &Browsing) -> Rc<Vec<FocusSite>> {
        self.focus.get(store.revision(), "", || store.focus_sites())
    }

    pub(crate) fn bookmarks(&self, store: &Browsing) -> Rc<Vec<Bookmark>> {
        self.bookmarks.get(store.revision(), "", || store.bookmarks())
    }

    /// The addresses pinned to the home page.
    pub(crate) fn pinned(&self, store: &Browsing) -> Rc<HashSet<String>> {
        self.pinned.get(store.revision(), "", || store.pins().into_iter().map(|p| p.url).collect())
    }

    /// The History tab's rows for what is typed in its search box.
    pub(crate) fn history(&self, store: &Browsing, filter: &str) -> Rc<Vec<Visit>> {
        self.history.get(store.revision(), filter, || {
            store.history(&HistoryQuery {
                text: (!filter.trim().is_empty()).then(|| filter.to_string()),
                limit: 300,
                ..Default::default()
            })
        })
    }

    /// What Jev has learned, by site key.
    pub(crate) fn jev_sites(&self, store: &Browsing) -> Rc<HashMap<String, JevSite>> {
        self.jev.get(store.revision(), "", || store.jev_sites().into_iter().map(|j| (j.site.clone(), j)).collect())
    }

    pub(crate) fn watched_sites(&self, store: &Browsing) -> Rc<WatchedSites> {
        self.watches.get(store.revision(), "", || {
            let mut sites = WatchedSites::new();
            for watch in store.watches() {
                sites.entry(crate::alerts_tab::watch_origin(&watch.url)).or_default().push(watch);
            }
            sites
        })
    }

    pub(crate) fn site(&self, store: &Browsing, site: &str) -> Rc<SitePage> {
        self.site.get(store.revision(), site, || {
            SitePage {
                actions: store.site_actions(site, 25),
                visits: store.history(&HistoryQuery { site: Some(site.to_string()), limit: 40, ..Default::default() }),
                map: store.site_map(site),
            }
        })
    }

    /// Saved logins (no passwords).
    pub(crate) fn logins(&self) -> Rc<Vec<Login>> {
        self.logins.get(vault::revision(), "", vault::list)
    }

    pub(crate) fn open_chats(&self, chats: &Chats) -> Rc<Vec<Chat>> {
        self.open_chats.get(chats.revision(), "", || chats.open_chats())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn a_value_is_read_again_only_when_the_revision_or_the_question_changes() {
        let reads = Cell::new(0);
        let kept: Kept<u32> = Kept::default();
        let read = || {
            reads.set(reads.get() + 1);
            reads.get()
        };
        assert_eq!(*kept.get(1, "a", read), 1);
        assert_eq!(*kept.get(1, "a", read), 1);
        assert_eq!(reads.get(), 1);
        assert_eq!(*kept.get(2, "a", read), 2);
        assert_eq!(*kept.get(2, "b", read), 3);
        assert_eq!(*kept.get(2, "b", read), 3);
        assert_eq!(reads.get(), 3);
    }

    #[test]
    fn lists_follow_the_store() {
        let store = Browsing::in_memory();
        let lists = Lists::default();
        assert!(lists.focus_sites(&store).is_empty());
        let before = store.revision();
        // Reading doesn't move the revision; the same list comes back.
        assert!(Rc::ptr_eq(&lists.focus_sites(&store), &lists.focus_sites(&store)));
        assert_eq!(store.revision(), before);

        store.toggle_focus("shop.test", "Shop");
        assert_ne!(store.revision(), before);
        assert_eq!(lists.focus_sites(&store).len(), 1);

        store.toggle_bookmark("https://shop.test/a", "A");
        assert_eq!(lists.bookmarks(&store).len(), 1);
        assert_eq!(lists.focus_sites(&store).len(), 1);

        store.record_visit(1, "https://shop.test/a", "Page A", false);
        store.record_visit(1, "https://other.test/b", "Page B", false);
        assert_eq!(lists.history(&store, "").len(), 2);
        assert_eq!(lists.history(&store, "page a").len(), 1);
        assert_eq!(lists.site(&store, "shop.test").visits.len(), 1);
        assert_eq!(lists.site(&store, "other.test").visits.len(), 1);
    }
}
