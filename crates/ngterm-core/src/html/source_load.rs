//! Whose load a page built from text shows ([`super::HtmlOverlay::text_loaded`]). Such a page sits at an address that
//! holds nothing (`about:blank`) or an old copy of its text, so when the page loads itself again (`location.reload()`,
//! a link or a form to itself, a refresh, a history step), the app must load the source again instead.

/// Tells the loads that the app hands to a page's web view from the loads that the page starts. An engine names no
/// owner of a load: the first load to start after the app handed one over is the app's, and any other is the page's.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SourceLoad {
    handed_over: bool,
    replaces: bool,
}

impl SourceLoad {
    /// The app hands the page's document to the web view.
    pub fn hand_over(&mut self) {
        self.handed_over = true;
    }

    /// A load of the main frame starts: true when the page started it, and the source must load again.
    #[must_use]
    pub fn starts(&mut self) -> bool {
        self.replaces = !std::mem::take(&mut self.handed_over);
        self.replaces
    }

    /// Whether the load under way is the page's own, which the source replaces: its end is no end of the page's load.
    #[must_use]
    pub fn replaces(&self) -> bool {
        self.replaces
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_load_the_app_handed_over_is_not_replaced() {
        let mut load = SourceLoad::default();
        load.hand_over();
        assert!(!load.starts());
        assert!(!load.replaces());
    }

    #[test]
    fn each_load_the_page_starts_is_replaced_until_the_apps_next_one_starts() {
        let mut load = SourceLoad::default();
        load.hand_over();
        assert!(!load.starts());
        for _ in 0..2 {
            assert!(load.starts());
            assert!(load.replaces());
            load.hand_over();
            assert!(load.replaces(), "the page's load can still end");
            assert!(!load.starts());
            assert!(!load.replaces());
        }
    }

    #[test]
    fn a_load_handed_over_before_the_last_one_started_takes_its_place() {
        let mut load = SourceLoad::default();
        load.hand_over();
        load.hand_over();
        assert!(!load.starts(), "the engine starts the later one alone");
        assert!(load.starts());
    }
}
