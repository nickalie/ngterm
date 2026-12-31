//! Whose load a page built from text shows ([`super::HtmlOverlay::text_loaded`]), on an engine that keeps such a page at
//! `about:blank`. That address holds nothing, so when the page loads itself again (`location.reload()`, a link or a form
//! to itself, a refresh, a history step), the app must load the source again instead, at the address that the page asked
//! for: a browser keeps it, and a page can read there that it already loaded itself.

/// A load that the page started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnLoad {
    /// The blank address, with the query and the fragment that the page gave it.
    pub address: String,
    pub reload: bool,
}

impl Default for OwnLoad {
    fn default() -> Self {
        Self {
            address: "about:blank".to_owned(),
            reload: false,
        }
    }
}

/// Tells the loads that the app hands to a page's web view from the loads that the page starts. An engine names no
/// owner of a load. It asks its policy one time about each load, and a new load stops one that did not start. Thus the
/// load that starts is the app's only if the engine asked about no other one after it. In doubt it is the page's: the
/// source then loads one more time, where the other answer can leave the page empty.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SourceLoad {
    handed_over: bool,
    /// The loads handed over that the engine did not ask about yet.
    unasked: usize,
    asked: Option<OwnLoad>,
    replaced: bool,
    /// The page's load that the source takes the place of.
    own: Option<OwnLoad>,
}

impl SourceLoad {
    /// The app loads the page's source on its own account: no load of the page gives the address.
    pub fn begin(&mut self) {
        self.own = None;
    }

    /// The page's load that the source now takes the place of, `None` for a load on the app's own account.
    #[must_use]
    pub fn own(&self) -> Option<&OwnLoad> {
        self.own.as_ref()
    }

    /// The app hands the page's document to the web view.
    pub fn hand_over(&mut self) {
        self.handed_over = true;
        self.unasked += 1;
    }

    /// The engine asks about `load`. One to an anchor of the shown document (`moves`) only scrolls, so it stops no other
    /// one, except that the app's own load for such an address looks the same.
    pub fn asks(&mut self, load: OwnLoad, moves: bool) {
        if moves {
            if self.own.as_ref().is_some_and(|own| own.address == load.address) {
                self.unasked = self.unasked.saturating_sub(1);
            }
            return;
        }
        if self.unasked == 0 {
            self.handed_over = false;
        }
        self.unasked = self.unasked.saturating_sub(1);
        self.asked = Some(load);
    }

    /// A load of the main frame starts: true when the page started it, and the source must load again.
    #[must_use]
    pub fn starts(&mut self) -> bool {
        self.unasked = 0;
        let asked = self.asked.take();
        self.replaced = !std::mem::take(&mut self.handed_over);
        if self.replaced {
            self.own = Some(asked.unwrap_or_default());
        }
        self.replaced
    }

    /// Whether the load under way is the page's own, which the source replaces: its end is no end of the page's load.
    #[must_use]
    pub fn replaces(&self) -> bool {
        self.replaced
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn own(address: &str, reload: bool) -> OwnLoad {
        OwnLoad {
            address: address.to_owned(),
            reload,
        }
    }

    /// A page whose first load, the app's, started.
    fn shown() -> SourceLoad {
        let mut load = SourceLoad::default();
        load.begin();
        load.hand_over();
        load.asks(OwnLoad::default(), false);
        assert!(!load.starts());
        load
    }

    #[test]
    fn a_load_the_app_handed_over_is_not_replaced() {
        let load = shown();
        assert!(!load.replaces());
        assert_eq!(load.own(), None);
    }

    #[test]
    fn each_load_the_page_starts_is_replaced_until_the_apps_next_one_starts() {
        let mut load = shown();
        for _ in 0..2 {
            load.asks(OwnLoad::default(), false);
            assert!(load.starts());
            assert!(load.replaces());
            load.hand_over();
            assert!(load.replaces(), "the page's load can still end");
            load.asks(OwnLoad::default(), false);
            assert!(!load.starts());
            assert!(!load.replaces());
        }
    }

    #[test]
    fn the_source_takes_the_address_and_the_type_of_the_pages_load() {
        let mut load = shown();
        load.asks(own("about:blank?a#part", true), false);
        assert!(load.starts());
        assert_eq!(load.own(), Some(&own("about:blank?a#part", true)));
        load.hand_over();
        load.asks(own("about:blank?a#part", false), true);
        assert!(!load.starts());
        load.begin();
        assert_eq!(
            load.own(),
            None,
            "a reload by the app starts from the source's own address"
        );
    }

    #[test]
    fn a_load_of_the_page_that_stops_the_apps_waiting_one_is_the_pages() {
        let mut load = shown();
        load.hand_over();
        load.asks(OwnLoad::default(), false);
        load.asks(own("about:blank", true), false);
        assert!(load.starts(), "the engine starts the later one alone");
        assert_eq!(load.own(), Some(&own("about:blank", true)));
    }

    #[test]
    fn a_load_of_the_page_that_the_apps_one_stops_costs_one_more_load_at_most() {
        let mut load = shown();
        load.hand_over();
        load.asks(own("about:blank", true), false);
        load.asks(OwnLoad::default(), false);
        assert!(load.starts());
        load.hand_over();
        load.asks(OwnLoad::default(), false);
        assert!(!load.starts());
    }

    #[test]
    fn a_move_in_the_shown_document_stops_no_load() {
        let mut load = shown();
        load.asks(own("about:blank#part", true), false);
        assert!(load.starts());
        load.hand_over();
        for _ in 0..3 {
            load.asks(own("about:blank#part", false), true);
        }
        load.asks(own("about:blank#other", false), true);
        assert!(!load.starts());
    }

    #[test]
    fn a_load_of_the_page_that_stops_the_apps_one_at_an_anchor_is_the_pages() {
        let mut load = shown();
        load.asks(own("about:blank#part", true), false);
        assert!(load.starts());
        load.hand_over();
        load.asks(own("about:blank#part", false), true);
        load.asks(own("about:blank#part", true), false);
        assert!(load.starts());
    }

    #[test]
    fn a_load_handed_over_before_the_last_one_started_takes_its_place() {
        let mut load = SourceLoad::default();
        load.hand_over();
        load.hand_over();
        load.asks(OwnLoad::default(), false);
        load.asks(OwnLoad::default(), false);
        assert!(!load.starts(), "the engine starts the later one alone");
        load.asks(OwnLoad::default(), false);
        assert!(load.starts());
    }
}
