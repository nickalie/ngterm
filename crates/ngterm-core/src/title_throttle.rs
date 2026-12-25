//! The OS window title's writes, coalesced (upstream's `WindowAccessor.setTitle`, #817). Each write runs the
//! platform's title machinery, so an animated OSC title lands at most once per interval: the first change after a
//! quiet interval writes at once, later ones within it collapse into one trailing write that carries the latest
//! title, and a title equal to the one the window shows writes nothing. A write that found nothing to change does
//! not start an interval. The clock is the caller's, so the interval is testable without real time.

use std::time::{Duration, Instant};

use unicode_segmentation::UnicodeSegmentation as _;

/// The longest title a write carries, in UTF-8 bytes. A Wayland message holds 4096 bytes and a longer one ends the
/// connection; the limit is lower because a compositor sends the title on, with text of its own, to taskbars.
pub const MAX_TITLE_BYTES: usize = 1024;

/// The shortest time between two OS title writes (upstream's `titleWriteInterval`).
pub const TITLE_WRITE_INTERVAL: Duration = Duration::from_millis(500);

/// What the caller does with a title it offered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TitleStep {
    /// Write this title to the window now.
    Write(String),
    /// Call [`TitleThrottle::due`] at this instant: it carries the latest title then.
    Wait(Instant),
    /// Nothing to do: the window shows the title, or a trailing write already waits.
    Idle,
}

/// One window's title writes.
#[derive(Debug, Clone)]
pub struct TitleThrottle {
    interval: Duration,
    /// What the window shows.
    written: String,
    /// The title offered last.
    latest: String,
    /// When the last write that changed the title happened.
    last_write: Option<Instant>,
    /// A trailing write waits.
    pending: bool,
}

impl TitleThrottle {
    /// A window showing `shown`, writing at most once per `interval`.
    #[must_use]
    pub fn new(interval: Duration, shown: &str) -> Self {
        Self {
            interval,
            written: shown.to_owned(),
            latest: shown.to_owned(),
            last_write: None,
            pending: false,
        }
    }

    /// The title the window shows.
    #[must_use]
    pub fn written(&self) -> &str {
        &self.written
    }

    /// `title` is the window's title as of `now`, cut to [`MAX_TITLE_BYTES`].
    pub fn offer(&mut self, title: &str, now: Instant) -> TitleStep {
        let title = cut(title);
        if self.latest != title {
            title.clone_into(&mut self.latest);
        }
        if self.pending || self.written == self.latest {
            return TitleStep::Idle;
        }
        match self.last_write {
            Some(last) if now.saturating_duration_since(last) < self.interval => {
                self.pending = true;
                TitleStep::Wait(last + self.interval)
            }
            _ => self.write(now).map_or(TitleStep::Idle, TitleStep::Write),
        }
    }

    /// The trailing write fell due at `now`: the latest title to write, `None` when the window already shows it.
    pub fn due(&mut self, now: Instant) -> Option<String> {
        self.pending = false;
        self.write(now)
    }

    fn write(&mut self, now: Instant) -> Option<String> {
        if self.written == self.latest {
            return None;
        }
        self.last_write = Some(now);
        self.written.clone_from(&self.latest);
        Some(self.written.clone())
    }
}

/// The start of `title` that fits [`MAX_TITLE_BYTES`], cut before the grapheme cluster that does not fit.
fn cut(title: &str) -> &str {
    if title.len() <= MAX_TITLE_BYTES {
        return title;
    }
    let end = title
        .grapheme_indices(true)
        .map(|(start, _)| start)
        .take_while(|&start| start <= MAX_TITLE_BYTES)
        .last()
        .filter(|&end| end > 0)
        // the first cluster alone is too long
        .unwrap_or_else(|| title.floor_char_boundary(MAX_TITLE_BYTES));
    &title[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    fn write(title: &str) -> TitleStep {
        TitleStep::Write(title.to_owned())
    }

    /// What the window is given for `title`, at once and as a trailing write.
    fn written_for(title: &str) -> String {
        let t0 = Instant::now();
        let mut throttle = TitleThrottle::new(ms(500), "");
        let TitleStep::Write(at_once) = throttle.offer(title, t0) else {
            panic!("the first title is written at once");
        };
        let mut throttle = TitleThrottle::new(ms(500), "");
        assert_eq!(throttle.offer("first", t0), write("first"));
        assert_eq!(throttle.offer(title, t0 + ms(1)), TitleStep::Wait(t0 + ms(500)));
        assert_eq!(throttle.due(t0 + ms(500)).as_deref(), Some(at_once.as_str()));
        at_once
    }

    #[test]
    fn a_title_within_the_limit_is_written_whole() {
        for title in ["n".repeat(MAX_TITLE_BYTES), "\u{e9}".repeat(MAX_TITLE_BYTES / 2)] {
            assert_eq!(written_for(&title), title);
        }
    }

    #[test]
    fn a_long_title_is_cut_by_its_bytes_and_never_inside_a_character() {
        assert_eq!(written_for(&"n".repeat(5000)), "n".repeat(1024));
        assert_eq!(
            written_for(&"\u{6f22}".repeat(1500)),
            "\u{6f22}".repeat(341),
            "the limit is in the middle of a character of three bytes"
        );
        assert_eq!(written_for(&"\u{1f600}".repeat(1500)), "\u{1f600}".repeat(256));
    }

    #[test]
    fn a_long_title_is_cut_between_grapheme_clusters() {
        let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
        assert_eq!(written_for(&family.repeat(100)), family.repeat(1024 / family.len()));
        let accented = format!("{}e\u{301}", "n".repeat(MAX_TITLE_BYTES - 1));
        assert_eq!(written_for(&accented), "n".repeat(MAX_TITLE_BYTES - 1));
    }

    #[test]
    fn a_grapheme_cluster_longer_than_the_limit_is_cut_between_characters() {
        let stacked = format!("n{}", "\u{301}".repeat(1000));
        assert_eq!(written_for(&stacked), format!("n{}", "\u{301}".repeat(511)));
    }

    #[test]
    fn a_change_past_the_limit_writes_nothing() {
        let mut throttle = TitleThrottle::new(ms(500), "");
        let t0 = Instant::now();
        let long = "n".repeat(MAX_TITLE_BYTES);
        assert_eq!(throttle.offer(&format!("{long}a"), t0), write(&long));
        assert_eq!(throttle.offer(&format!("{long}b"), t0 + ms(600)), TitleStep::Idle);
    }

    /// Upstream's `testRapidTitleChangesAreCoalescedIntoOneTrailingWrite`.
    #[test]
    fn rapid_title_changes_are_coalesced_into_one_trailing_write() {
        let mut throttle = TitleThrottle::new(ms(500), "");
        let t0 = Instant::now();
        assert_eq!(
            throttle.offer("a", t0),
            write("a"),
            "the first change after a quiet interval lands at once"
        );
        assert_eq!(throttle.offer("b", t0 + ms(10)), TitleStep::Wait(t0 + ms(500)));
        assert_eq!(throttle.offer("c", t0 + ms(20)), TitleStep::Idle, "one trailing write");
        assert_eq!(throttle.written(), "a", "changes within the interval wait");
        assert_eq!(
            throttle.due(t0 + ms(500)).as_deref(),
            Some("c"),
            "the trailing write carries the latest title"
        );
        assert_eq!(throttle.written(), "c");
    }

    #[test]
    fn an_unchanged_title_writes_nothing() {
        let mut throttle = TitleThrottle::new(ms(500), "shown");
        let t0 = Instant::now();
        assert_eq!(throttle.offer("shown", t0), TitleStep::Idle);
        assert_eq!(throttle.offer("next", t0 + ms(1)), write("next"));
        assert_eq!(throttle.offer("next", t0 + ms(2)), TitleStep::Idle);
        assert_eq!(throttle.offer("next", t0 + ms(900)), TitleStep::Idle);
    }

    #[test]
    fn a_trailing_write_back_to_the_shown_title_writes_nothing_and_does_not_settle_the_window() {
        let mut throttle = TitleThrottle::new(ms(500), "");
        let t0 = Instant::now();
        assert_eq!(throttle.offer("a", t0), write("a"));
        assert_eq!(throttle.offer("b", t0 + ms(100)), TitleStep::Wait(t0 + ms(500)));
        assert_eq!(throttle.offer("a", t0 + ms(200)), TitleStep::Idle);
        assert_eq!(throttle.due(t0 + ms(500)), None, "the window already shows it");
        // the interval still runs from the write at t0, so the next change lands at once
        assert_eq!(throttle.offer("d", t0 + ms(600)), write("d"));
    }

    #[test]
    fn a_change_after_a_quiet_interval_writes_at_once_again() {
        let mut throttle = TitleThrottle::new(ms(500), "");
        let t0 = Instant::now();
        assert_eq!(throttle.offer("a", t0), write("a"));
        assert_eq!(throttle.offer("b", t0 + ms(499)), TitleStep::Wait(t0 + ms(500)));
        assert_eq!(throttle.due(t0 + ms(500)).as_deref(), Some("b"));
        assert_eq!(
            throttle.offer("c", t0 + ms(700)),
            TitleStep::Wait(t0 + ms(1000)),
            "the interval runs from the trailing write"
        );
        assert_eq!(throttle.due(t0 + ms(1000)).as_deref(), Some("c"));
        assert_eq!(throttle.offer("d", t0 + ms(1500)), write("d"), "at the boundary");
    }
}
