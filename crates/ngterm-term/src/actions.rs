//! The terminal side of Ghostty's terminal-scoped binding actions that change or read the terminal itself
//! (`Surface.performBindingAction` and `Termio.clearScreen` at `LIBGHOSTTY_VT_REV`): `reset`, `clear_screen`,
//! `adjust_selection`, `scroll_to_selection`, and the text of `copy_to_clipboard` and `write_*_file`.
//!
//! `clear_screen` ([`vt::Terminal::clear_screen`]) is written into the terminal (not the program) at a point where the
//! parser is at ground: at once when it is, else by the IO thread at the next ground point of the program's output
//! (`vt_write_until` with the ground boundary), so a sequence the program is in the middle of is never cut.
//!
//! A pane of a live session, here or on an origin, does not clear or reset its own terminal: it asks the session server,
//! which puts the clear or the reset into the session's output. Thus the server's terminal and those of all viewers
//! change at the same offset, and a reattach brings no old row back. A server or an origin too old to do so leaves it to
//! the pane alone.

use std::sync::Arc;

use ngterm_core::attach_bridge::Clear;
use ngterm_ghostty_vt as vt;

use crate::pane::{Pane, Shared, Vt, lock};

/// Ghostty's `adjust_selection` directions.
pub use vt::SelectionAdjust;
/// Ghostty's `clipboard-codepoint-map`.
pub use vt::{CodepointMap, Replacement};

/// A text format of Ghostty's formatter (`copy_to_clipboard`, `write_*_file`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum TextFormat {
    #[default]
    Plain,
    /// With VT sequences for colors, styles and links, and the terminal's colors at the time: each palette color, and
    /// the foreground and background ahead of the text (OSC 10 and OSC 11).
    Vt,
    /// With the same colors as [`Self::Vt`], the background and foreground around the text.
    Html,
    /// [`Self::Html`] without the background and foreground, which Ghostty leaves out of the HTML beside a plain text
    /// (`copy_to_clipboard:mixed`): a rich text editor takes that one.
    MixedHtml,
}

/// What [`Pane::format`] reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FormatRegion {
    /// The whole screen, scrollback included.
    Screen,
    /// The scrollback only; none on the alternate screen.
    History,
    /// The selection.
    Selection,
}

impl Pane {
    /// Ghostty's `reset`: a full reset of the terminal ([`vt::Terminal::reset`]), the program untouched; by the session
    /// server when there is one (module docs).
    pub fn reset(&self) {
        if self.clear_session(Clear::Terminal) {
            return;
        }
        let shared = self.shared();
        let mut vt = lock(&shared.vt);
        let Vt { terminal, input, .. } = &mut *vt;
        input.reset(terminal);
        vt.prompt.reset();
        vt.changed();
        drop(vt);
        shared.touch_capture();
        shared.wake();
    }

    /// Ghostty's `clear_screen`: `false`, nothing done, on the alternate screen; otherwise the clear is performed now,
    /// at the program's output's next ground point, or by the session server (module docs).
    pub fn clear_screen(&self) -> bool {
        if lock(&self.shared().vt).terminal.alternate_screen() {
            return false;
        }
        if self.clear_session(Clear::Screen) {
            if let Err(err) = self.clear_selection() {
                tracing::warn!(%err, "clearing the selection failed");
            }
            return true;
        }
        let shared = self.shared();
        let mut vt = lock(&shared.vt);
        vt.pending_clear = true;
        if vt.terminal.at_ground() {
            apply_clear(shared, &mut vt);
        }
        drop(vt);
        shared.wake();
        true
    }

    /// Asks the session server of a live pane, or of a viewer's origin, for the clear; false when none performs it.
    fn clear_session(&self, clear: Clear) -> bool {
        #[cfg(feature = "local")]
        if let Some(live) = self.live_clipboard() {
            return live.clear(clear);
        }
        lock(&self.shared().bridge).clear(self, clear)
    }

    /// Ghostty's `adjust_selection`: moves the selection's end and scrolls it into view; `false` with no selection.
    pub fn adjust_selection(&self, adjust: SelectionAdjust) -> bool {
        let shared = self.shared();
        let mut vt = lock(&shared.vt);
        let adjusted = vt.terminal.adjust_selection(adjust).unwrap_or_else(|err| {
            tracing::warn!(%err, "adjusting the selection failed");
            false
        });
        if adjusted {
            scroll_end_into_view(&mut vt.terminal);
            shared.selection_changed(crate::selection::is_backward(&vt.terminal));
        }
        drop(vt);
        if adjusted {
            shared.wake();
        }
        adjusted
    }

    /// Ghostty's `scroll_to_selection`: the selection's top-left becomes the first visible row; `false` with no
    /// selection.
    pub fn scroll_to_selection(&self) -> bool {
        let shared = self.shared();
        let mut vt = lock(&shared.vt);
        let Some(selection) = vt.terminal.selection(vt::PointTag::Screen) else {
            return false;
        };
        let top = selection.start.y.min(selection.end.y);
        vt.terminal
            .scroll_viewport(vt::Scroll::Row(usize::try_from(top).unwrap_or(usize::MAX)));
        drop(vt);
        shared.wake();
        true
    }

    /// The text of `region` in `format` (soft wraps joined, `trim` dropping trailing whitespace), formatted under the
    /// VT lock; `None` when the region is missing (no selection, no scrollback), which Ghostty treats as nothing to
    /// do. An existing region may format to an empty string.
    #[must_use]
    pub fn format(&self, region: FormatRegion, format: TextFormat, trim: bool) -> Option<String> {
        formatted(
            &mut lock(&self.shared().vt),
            region,
            format,
            trim,
            &CodepointMap::default(),
        )
    }

    /// The selection as Ghostty copies it to a clipboard: [`Self::format`] with `codepoints` replaced, which Ghostty
    /// does for a copy alone, not for a written file, a search or a read.
    #[must_use]
    pub fn copy_selection(&self, format: TextFormat, trim: bool, codepoints: &CodepointMap) -> Option<String> {
        let mut vt = lock(&self.shared().vt);
        formatted(&mut vt, FormatRegion::Selection, format, trim, codepoints)
    }

    /// What makes the HTML of a copy on another thread, for a selection too large to format on the caller's.
    #[must_use]
    pub fn html_copy(&self, trim: bool, codepoints: Arc<CodepointMap>) -> HtmlCopy {
        HtmlCopy {
            shared: Arc::clone(self.shared()),
            trim,
            codepoints,
        }
    }
}

/// The HTML of a `mixed` copy whose plain text was already read ([`Pane::html_copy`]). It does not keep the pane alive.
pub struct HtmlCopy {
    shared: Arc<Shared>,
    trim: bool,
    codepoints: Arc<CodepointMap>,
}

impl HtmlCopy {
    /// The HTML of the selection; `None` when the selection no longer reads `text`, so that both parts of a copy
    /// always say the same.
    #[must_use]
    pub fn beside(&self, text: &str) -> Option<String> {
        let mut vt = lock(&self.shared.vt);
        let mut selected = |format| formatted(&mut vt, FormatRegion::Selection, format, self.trim, &self.codepoints);
        (selected(TextFormat::Plain)? == text).then(|| selected(TextFormat::MixedHtml))?
    }
}

fn formatted(
    vt: &mut Vt,
    region: FormatRegion,
    format: TextFormat,
    trim: bool,
    codepoints: &CodepointMap,
) -> Option<String> {
    let options = vt::CopyOptions {
        format: match format {
            TextFormat::Plain => vt::Format::Plain,
            TextFormat::Vt => vt::Format::Vt,
            TextFormat::Html | TextFormat::MixedHtml => vt::Format::Html,
        },
        unwrap: true,
        trim,
        screen_colors: format != TextFormat::MixedHtml,
        codepoints,
    };
    let region = engine_region(&vt.terminal, region)?;
    vt.terminal
        .format_copy(region, options)
        .map_err(|err| tracing::warn!(%err, "formatting the terminal's text failed"))
        .ok()?
}

/// The engine's region for `region`; `None` when it does not exist.
fn engine_region(terminal: &vt::Terminal, region: FormatRegion) -> Option<vt::Region> {
    match region {
        FormatRegion::Screen => Some(vt::Region::Screen),
        FormatRegion::Selection => terminal.selection(vt::PointTag::Screen).map(|_| vt::Region::Selection),
        FormatRegion::History => {
            let history = terminal.total_rows().saturating_sub(usize::from(terminal.rows()));
            if terminal.alternate_screen() || history == 0 {
                return None;
            }
            let last = u32::try_from(history - 1).unwrap_or(u32::MAX);
            Some(vt::Region::Range {
                start: vt::Point::new(vt::PointTag::Screen, 0, 0),
                end: vt::Point::new(vt::PointTag::Screen, terminal.cols().saturating_sub(1), last),
                rectangle: false,
            })
        }
    }
}

/// Ghostty scrolls an adjusted selection's end into view: to the top when it is above the viewport, to the bottom row
/// when below.
fn scroll_end_into_view(terminal: &mut vt::Terminal) {
    let Some(selection) = terminal.selection(vt::PointTag::Screen) else {
        return;
    };
    let end = usize::try_from(selection.end.y).unwrap_or(usize::MAX);
    let rows = usize::from(terminal.rows());
    let top = usize::try_from(terminal.viewport_top()).unwrap_or(usize::MAX);
    if (top..top + rows).contains(&end) {
        return;
    }
    let target = if end < top { end } else { end.saturating_sub(rows - 1) };
    terminal.scroll_viewport(vt::Scroll::Row(target));
}

/// Performs a pending clear (module docs), the parser at ground and the VT lock held. On the alternate screen
/// (entered since the clear was asked for) nothing is done.
pub(crate) fn apply_clear(shared: &Shared, vt: &mut Vt) {
    if !std::mem::take(&mut vt.pending_clear) || vt.terminal.alternate_screen() {
        return;
    }
    vt.changed();
    if let Err(err) = vt.terminal.clear_selection() {
        tracing::warn!(%err, "clearing the selection failed");
    }
    if let Some(input) = vt.terminal.clear_screen().filter(|input| !input.is_empty()) {
        shared.push_input(input);
    }
    shared.touch_capture();
}

// the programs are POSIX shell scripts (Windows' forms of a pane are tested in tests/platform.rs)
#[cfg(test)]
#[cfg(feature = "local")]
#[cfg(unix)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::{GridSize, PaneCommand, PaneConfig};

    const SIZE: GridSize = GridSize {
        cols: 20,
        rows: 4,
        cell_width: 8,
        cell_height: 16,
    };

    fn wait_line(pane: &Pane, row: usize, text: &str) {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let frame = pane.frame().frame;
            if frame.lines().get(row).is_some_and(|line| line == text) {
                return;
            }
            assert!(Instant::now() < deadline, "timed out: {:?}", frame.lines());
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_clear_asked_inside_a_sequence_waits_for_its_end() {
        let dir = tempfile::tempdir().unwrap();
        let command = PaneCommand::new("/bin/sh")
            .arg("-c")
            .arg("stty -echo; printf 'one\\r\\ntwo'; read _; printf '1mafter'; exec sleep 5")
            .cwd(dir.path());
        let pane = Pane::spawn(&command, &PaneConfig::new(SIZE)).unwrap();
        wait_line(&pane, 1, "two");
        // the program's output stopped in the middle of an SGR
        lock(&pane.shared().vt).terminal.vt_write(b"\x1b[3");
        assert!(pane.clear_screen());
        assert!(lock(&pane.shared().vt).pending_clear, "the clear waits for ground");
        wait_line(&pane, 0, "one");
        pane.write(b"\n").unwrap();
        // the SGR ended first, then the clear, then the rest of the output at the cursor
        wait_line(&pane, 0, "twoafter");
        assert!(!lock(&pane.shared().vt).pending_clear);
        let red = pane.fresh_frame().rows[0].cells()[3].foreground;
        assert!(red.is_some(), "the program's SGR 31 was applied whole");
    }

    #[test]
    fn a_clear_waiting_on_a_clipboard_read_goes_in_with_its_dispatch() {
        let dir = tempfile::tempdir().unwrap();
        // the clipboard read is the last thing the program writes: its BEL ends the batch
        let command = PaneCommand::new("/bin/sh")
            .arg("-c")
            .arg("stty -echo; printf 'one\\r\\ntwo\\033]52;c;?\\007'; exec sleep 5")
            .cwd(dir.path());
        let pane = Pane::spawn(&command, &PaneConfig::new(SIZE)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        let read = loop {
            let found = pane.take_events().into_iter().find_map(|event| match event {
                crate::PaneEvent::ClipboardRead(read) => Some(read),
                _ => None,
            });
            if let Some(read) = found {
                break read;
            }
            assert!(Instant::now() < deadline, "no clipboard read");
            std::thread::sleep(Duration::from_millis(5));
        };
        // the IO thread waits for the answer inside the OSC: not at ground, so the clear waits
        assert!(pane.clear_screen());
        assert!(lock(&pane.shared().vt).pending_clear);
        pane.answer_clipboard_read(read.id, crate::ClipboardAnswer::Denied);
        // the dispatch byte reached ground and the clear went in, with no more output from the program
        wait_line(&pane, 0, "two");
        assert!(!lock(&pane.shared().vt).pending_clear);
    }

    fn spawn(script: &str, dir: &std::path::Path) -> Pane {
        let command = PaneCommand::new("/bin/sh").arg("-c").arg(script).cwd(dir);
        Pane::spawn(&command, &PaneConfig::new(SIZE)).unwrap()
    }

    #[test]
    fn an_adjusted_selection_inside_the_viewport_leaves_it_where_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let pane = spawn("stty -echo; seq 1 10; printf 'a b'; exec sleep 5", dir.path());
        wait_line(&pane, 3, "a b");
        pane.scroll(crate::Scroll::Row(2));
        wait_line(&pane, 0, "3");
        // the "4" on viewport row 1; its next non-blank cell is the "5" below it, still in view
        pane.select(
            crate::GridPoint::viewport(0, 1),
            crate::GridPoint::viewport(0, 1),
            false,
        )
        .unwrap();
        assert!(pane.adjust_selection(SelectionAdjust::Right));
        assert_eq!(
            pane.format(FormatRegion::Selection, TextFormat::Plain, true).as_deref(),
            Some("4\n5")
        );
        assert_eq!(pane.fresh_frame().lines()[0], "3", "the viewport did not move");
    }

    #[test]
    fn a_clear_waiting_while_the_program_enters_the_alternate_screen_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let script = "stty -echo; printf 'one\\r\\ntwo'; read _; printf 'halt\\r\\nscreen'; read _; printf '\\033[?1049l!'; exec sleep 5";
        let pane = spawn(script, dir.path());
        wait_line(&pane, 1, "two");
        // the program's output stopped in the middle of the switch to the alternate screen
        lock(&pane.shared().vt).terminal.vt_write(b"\x1b[?1049");
        assert!(pane.clear_screen());
        assert!(lock(&pane.shared().vt).pending_clear);
        pane.write(b"\n").unwrap();
        // the clear reached its ground point on the alternate screen: nothing was cleared, and nothing waits
        wait_line(&pane, 2, "screen");
        assert_eq!(pane.fresh_frame().lines(), ["", "   alt", "screen", ""]);
        assert_eq!(lock(&pane.shared().vt).terminal.cursor(), (6, 2));
        assert!(!lock(&pane.shared().vt).pending_clear);
        pane.write(b"\n").unwrap();
        wait_line(&pane, 1, "two!");
        assert_eq!(pane.fresh_frame().lines()[0], "one");
        assert!(!lock(&pane.shared().vt).pending_clear);
    }

    #[test]
    fn a_clear_with_the_cursor_on_the_top_row_drops_only_the_scrollback() {
        let dir = tempfile::tempdir().unwrap();
        let pane = spawn("stty -echo; seq 1 10; printf '\\033[Htop'; exec sleep 5", dir.path());
        wait_line(&pane, 0, "top");
        assert!(pane.format(FormatRegion::History, TextFormat::Plain, true).is_some());
        assert!(pane.clear_screen());
        let deadline = Instant::now() + Duration::from_secs(20);
        while pane.format(FormatRegion::History, TextFormat::Plain, true).is_some() {
            assert!(Instant::now() < deadline, "the scrollback stayed");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(pane.fresh_frame().lines(), ["top", "9", "10", ""]);
    }

    #[test]
    fn an_adjusted_selection_below_the_viewport_scrolls_its_end_to_the_bottom() {
        let dir = tempfile::tempdir().unwrap();
        let pane = spawn("stty -echo; seq 1 10; printf 'last'; exec sleep 5", dir.path());
        wait_line(&pane, 3, "last");
        pane.select(crate::GridPoint::screen(0, 7), crate::GridPoint::screen(0, 7), false)
            .unwrap();
        pane.scroll(crate::Scroll::Top);
        wait_line(&pane, 0, "1");
        assert!(pane.adjust_selection(SelectionAdjust::Right));
        wait_line(&pane, 3, "9");
        assert_eq!(
            pane.format(FormatRegion::Selection, TextFormat::Plain, true).as_deref(),
            Some("8\n9")
        );
        assert!(pane.scroll_to_selection());
        wait_line(&pane, 0, "8");
    }

    #[test]
    fn reset_drops_history_selection_and_terminal_modes_without_ending_the_program() {
        let dir = tempfile::tempdir().unwrap();
        let pane = spawn(
            "stty -echo; seq 1 10; printf '\\033[?25lready'; read _; printf 'alive'; exec sleep 5",
            dir.path(),
        );
        wait_line(&pane, 3, "ready");
        pane.select_all().unwrap();
        assert!(pane.format(FormatRegion::Selection, TextFormat::Plain, true).is_some());
        pane.reset();
        let frame = pane.fresh_frame();
        assert!(frame.lines().iter().all(String::is_empty));
        assert!(frame.cursor.visible);
        assert_eq!(pane.format(FormatRegion::History, TextFormat::Plain, true), None);
        assert_eq!(pane.format(FormatRegion::Selection, TextFormat::Plain, true), None);
        pane.write(b"\n").unwrap();
        wait_line(&pane, 0, "alive");
    }
}
