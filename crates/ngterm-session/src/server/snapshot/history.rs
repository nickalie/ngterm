//! The scrollback in a snapshot (item 4 of the module docs of [`super`]): its lines with their soft wraps joined, so
//! that a client lays them out again at each new width.
//!
//! zmx writes each row as laid out, with a line break after it (`serializeTerminalState` in `src/terminal.zig` at
//! `a35f00a`, whose formatter does not unwrap). Those breaks then stay at each other width.
//!
//! Joined rows are written only where they come back on the client. The server examines them on terminals that lay text
//! out as a client can ([`Layout`]). The history is examined in parts of [`PART`] rows, and a part that does not come
//! back is halved, so that one bad line leaves the wraps of the others. That line is written as laid out.
//!
//! - At the width of the session, the rows are the session's, also when each wrap scrolls the screen, as at the bottom of
//!   a client's: the row that scrolls in takes the background of the pen.
//! - At the width of the client, and with clusters, the rows can end elsewhere. A step over skipped cells (CUF) that
//!   starts at the right edge there ends the wrap that is due, and the next character then goes over the last one. Such a
//!   step is written as spaces ([`fill`]) in every line, also in one as laid out, so no character is lost.
//!
//! A line that starts in the history and ends on the visible screen is written whole, on the blank screen after the
//! history. Line feeds then move its first rows into the client's scrollback, and the visible rows (item 5) go over the
//! rest of it. This counts the rows of the line, so only a client of the session's grid gets it, and only a line that has
//! the same rows with clusters and without. Each other line breaks at the border, and no row is lost.

use std::ops::Range;

use ngterm_ghostty_vt::{Error, FormatExtras, Mode, Point, PointTag, Region, ScrollbackLimits, Terminal};

use super::{SnapshotError, active, extra_len, failed, format, replay};
use crate::protocol::GridSize;

const ESC: u8 = 0x1b;

/// How many rows are examined at once, more when one line has more.
const PART: usize = 64;

/// The scrollback of `terminal`, then what scrolls all of it into the scrollback of a client of the grid `client` and
/// leaves the cursor home. The screen is then blank, but for the rows of a line that started in the scrollback.
/// Nothing without a scrollback.
pub(super) fn write(terminal: &mut Terminal, client: GridSize, out: &mut Vec<u8>) -> Result<(), SnapshotError> {
    let history = History::read(terminal, client)?;
    let border = history.border(terminal)?;
    let above = border.as_ref().map_or(history.rows, |border| border.above);
    if above > 0 {
        let mut lines = Vec::new();
        history.lines(terminal, 0..above, &mut lines)?;
        out.extend(history.filled(terminal, lines)?);
        scroll(client.rows.saturating_sub(1), out);
    }
    if let Some(border) = border {
        out.extend_from_slice(&border.line);
        scroll(client.rows.saturating_sub(border.visible), out);
    }
    Ok(())
}

/// `feeds` line feeds without a pen, as a row that scrolls in takes its background, then the cursor home.
fn scroll(feeds: u16, out: &mut Vec<u8>) {
    out.extend_from_slice(b"\x1b[0m");
    out.extend(std::iter::repeat_n(*b"\r\n", usize::from(feeds)).flatten());
    out.extend_from_slice(b"\x1b[H");
}

/// The line that starts in the history and ends on the visible screen.
struct Border {
    /// The rows of the history above it.
    above: usize,
    /// How many visible rows it has.
    visible: u16,
    line: Vec<u8>,
}

/// How a terminal lays text out.
#[derive(Clone, Copy)]
struct Layout {
    cols: u16,
    /// [`Mode::GRAPHEME_CLUSTER`], which the app's client has on and the server's terminals have off.
    clusters: bool,
}

impl Layout {
    /// A blank terminal of one row, so that each wrap scrolls.
    fn terminal(self) -> Result<Terminal, Error> {
        let mut terminal = Terminal::new(self.cols, 1)?;
        terminal.set_scrollback_limits(ScrollbackLimits::default())?;
        terminal.set_mode(Mode::GRAPHEME_CLUSTER, self.clusters)?;
        Ok(terminal)
    }
}

struct History {
    client: GridSize,
    rows: usize,
    /// Whether each row of the history, then of the visible screen, soft-wraps.
    wraps: Vec<bool>,
}

impl History {
    fn read(terminal: &Terminal, client: GridSize) -> Result<Self, SnapshotError> {
        let total = terminal.total_rows();
        let rows = total.saturating_sub(usize::from(terminal.rows()));
        let wraps = (0..if rows == 0 { 0 } else { total })
            .map(|row| terminal.row_wraps(Point::new(PointTag::Screen, 0, number(row))))
            .collect::<Result<_, _>>()
            .map_err(failed)?;
        Ok(Self { client, rows, wraps })
    }

    fn border(&self, terminal: &mut Terminal) -> Result<Option<Border>, SnapshotError> {
        let grid = (terminal.cols(), terminal.rows());
        if self.rows == 0 || !self.wraps[self.rows - 1] || (self.client.cols, self.client.rows) != grid {
            return Ok(None);
        }
        let above = self.line_start(self.rows - 1, 0);
        let below = &self.wraps[self.rows..];
        let visible = below.iter().position(|wraps| !wraps).map_or(below.len(), |row| row + 1);
        let line = above..self.rows + visible;
        let joined = text(terminal, &line, true)?;
        let joined = self.filled(terminal, joined)?;
        // the line feeds count from its last row
        let last = Some(line.len() - 1);
        let same = last_row(terminal, &line, &joined, false)? == last
            && (joined.is_ascii() || last_row(terminal, &line, &joined, true)? == last);
        if !same {
            return Ok(None);
        }
        Ok(Some(Border {
            above,
            visible: u16::try_from(visible).unwrap_or(self.client.rows),
            line: joined,
        }))
    }

    /// `rows`, whole lines, joined where they come back, then the line feeds to the start of the row after them.
    fn lines(&self, terminal: &mut Terminal, rows: Range<usize>, out: &mut Vec<u8>) -> Result<(), SnapshotError> {
        let mut start = rows.start;
        while start < rows.end {
            let end = self.line_end(start + PART - 1, rows.end);
            self.part(terminal, start..end, out)?;
            start = end;
        }
        Ok(())
    }

    fn part(&self, terminal: &mut Terminal, rows: Range<usize>, out: &mut Vec<u8>) -> Result<(), SnapshotError> {
        if self.wraps[rows.clone()].contains(&true) {
            let joined = text(terminal, &rows, true)?;
            if let Some(last) = last_row(terminal, &rows, &joined, false)? {
                push(&joined, rows.len() - last, out);
                return Ok(());
            }
            let middle = rows.start + (rows.len() - 1) / 2;
            let around = [self.line_end(middle, rows.end), self.line_start(middle, rows.start)];
            if let Some(split) = around.into_iter().find(|row| rows.start < *row && *row < rows.end) {
                self.part(terminal, rows.start..split, out)?;
                return self.part(terminal, split..rows.end, out);
            }
        }
        let laid_out = text(terminal, &rows, false)?;
        let breaks = laid_out.windows(2).filter(|pair| pair == b"\r\n").count();
        push(&laid_out, rows.len() - breaks, out);
        Ok(())
    }

    /// `text`, the rows of the history of `terminal`, for each way that the client can lay it out ([`fill`]).
    fn filled(&self, terminal: &Terminal, text: Vec<u8>) -> Result<Vec<u8>, SnapshotError> {
        let cols = self.client.cols;
        let without_clusters = (cols != terminal.cols()).then_some(false);
        let with_clusters = (!text.is_ascii()).then_some(true);
        let mut layouts = without_clusters.into_iter().chain(with_clusters).peekable();
        if layouts.peek().is_none() || !steps(&text) {
            return Ok(text);
        }
        let clients = layouts.map(|clusters| {
            let mut client = Layout { cols, clusters }.terminal()?;
            // only its cursor counts
            client.set_scrollback_limits(ScrollbackLimits {
                max_bytes: Some(0),
                max_lines: Some(0),
            })?;
            Ok(client)
        });
        let mut clients = clients.collect::<Result<Vec<_>, _>>().map_err(failed)?;
        fill(&text, &mut clients)
    }

    /// The first row of the line that has `row`, at least `start`.
    fn line_start(&self, row: usize, start: usize) -> usize {
        (start..row)
            .rev()
            .find(|row| !self.wraps[*row])
            .map_or(start, |row| row + 1)
    }

    /// The row after the line that has `row`, at most `end`.
    fn line_end(&self, row: usize, end: usize) -> usize {
        (row..end).find(|row| !self.wraps[*row]).map_or(end, |row| row + 1)
    }
}

fn push(cells: &[u8], feeds: usize, out: &mut Vec<u8>) {
    out.extend_from_slice(cells);
    out.extend(std::iter::repeat_n(*b"\r\n", feeds).flatten());
}

fn text(terminal: &mut Terminal, rows: &Range<usize>, joined: bool) -> Result<Vec<u8>, SnapshotError> {
    format(terminal, region(terminal, rows), FormatExtras::empty(), joined)
}

/// The row of `rows` that `joined` ends on, when it comes back as the session's.
fn last_row(
    terminal: &mut Terminal,
    rows: &Range<usize>,
    joined: &[u8],
    clusters: bool,
) -> Result<Option<usize>, SnapshotError> {
    let cols = terminal.cols();
    let blank = || Layout { cols, clusters }.terminal();
    let replayed = replay(terminal, region(terminal, rows), joined, blank)?;
    Ok(replayed
        .map(|replayed| replayed.total_rows() - 1)
        .filter(|last| *last < rows.len()))
}

/// The number and the last byte of the CSI sequence that `text` starts with, its ESC cut off.
fn sequence(text: &[u8]) -> Option<(usize, u8)> {
    let parameters = text.strip_prefix(b"[")?;
    let end = parameters
        .iter()
        .position(|byte| !matches!(byte, b'0'..=b'9' | b';' | b':'))?;
    let number = std::str::from_utf8(&parameters[..end]).ok()?.parse().unwrap_or(0);
    Some((number, parameters[end]))
}

/// Whether `text`, from the formatter, steps over cells (CUF).
fn steps(text: &[u8]) -> bool {
    text.split(|byte| *byte == ESC)
        .skip(1)
        .any(|part| matches!(sequence(part), Some((_, b'C'))))
}

/// `text`, from the formatter, with spaces in place of each step that starts in the last column of one of `clients`,
/// blank terminals. The formatter steps over blank cells (CUF), and over a background that it erased them to (ECH, CUF).
fn fill(text: &[u8], clients: &mut [Terminal]) -> Result<Vec<u8>, SnapshotError> {
    let mut parts = text.split(|byte| *byte == ESC);
    let mut out = parts.next().unwrap_or_default().to_vec();
    let mut taken = 0;
    let mut erase: Option<&[u8]> = None;
    for part in parts {
        match sequence(part) {
            Some((_, b'X')) => {
                erase = Some(part);
                continue;
            }
            Some((cells, b'C')) => {
                for client in &mut *clients {
                    client.vt_write(&out[taken..]);
                }
                taken = out.len();
                let erased = erase.take();
                if let Some(client) = clients.iter_mut().find(|client| client.cursor().0 + 1 >= client.cols()) {
                    let spaces = std::iter::repeat_n(b' ', cells);
                    if erased.is_some() {
                        // the pen is the background
                        out.extend(spaces);
                    } else {
                        let pen = pen(client)?;
                        out.extend_from_slice(NO_PEN);
                        out.extend(spaces);
                        out.extend(pen);
                    }
                    out.extend(part.iter().skip_while(|byte| **byte != b'C').skip(1));
                    continue;
                }
                if let Some(erased) = erased {
                    out.push(ESC);
                    out.extend_from_slice(erased);
                }
            }
            _ => {}
        }
        out.push(ESC);
        out.extend_from_slice(part);
    }
    Ok(out)
}

/// No style and no link.
const NO_PEN: &[u8] = b"\x1b[0m\x1b]8;;\x1b\\";

/// What sets the style and the link that `terminal` prints with.
fn pen(terminal: &mut Terminal) -> Result<Vec<u8>, SnapshotError> {
    let extras = FormatExtras::STYLE | FormatExtras::HYPERLINK;
    let mut row = format(terminal, active(terminal), extras, false)?;
    // the formatter writes them after the cells
    Ok(row.split_off(row.len() - extra_len(terminal, extras)?))
}

fn region(terminal: &Terminal, rows: &Range<usize>) -> Region {
    Region::Range {
        start: Point::new(PointTag::Screen, 0, number(rows.start)),
        end: Point::new(
            PointTag::Screen,
            terminal.cols().saturating_sub(1),
            number(rows.end - 1),
        ),
        rectangle: false,
    }
}

fn number(row: usize) -> u32 {
    u32::try_from(row).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::super::{Kind, capture, capture_for, mark_default_cursor, repaint};
    use super::*;
    use crate::server::pane::SCROLLBACK_LIMITS;
    use ngterm_ghostty_vt::{Format, FormatOptions};

    const GRID: GridSize = GridSize { cols: 40, rows: 6 };
    const WIDTHS: [u16; 6] = [100, 41, 39, 23, 7, 40];

    /// A session's terminal, or a client's, with no limit of its history.
    fn terminal(grid: GridSize, bytes: &[u8]) -> Terminal {
        let mut terminal = Terminal::new(grid.cols, grid.rows).unwrap();
        terminal.set_scrollback_limits(ScrollbackLimits::default()).unwrap();
        terminal.set_continuation_limit(1024).unwrap();
        mark_default_cursor(&mut terminal).unwrap();
        terminal.vt_write(bytes);
        terminal
    }

    fn read(terminal: &mut Terminal, format: Format, unwrap: bool) -> String {
        let options = FormatOptions {
            format,
            unwrap,
            trim: true,
            extras: FormatExtras::empty(),
        };
        let bytes = terminal.format(Region::Screen, options).unwrap().unwrap_or_default();
        String::from_utf8(bytes).unwrap()
    }

    fn visible(terminal: &mut Terminal, unwrap: bool) -> String {
        let screen = active(terminal);
        String::from_utf8(format(terminal, screen, FormatExtras::empty(), unwrap).unwrap()).unwrap()
    }

    fn wraps(terminal: &Terminal) -> Vec<bool> {
        let rows = u32::try_from(terminal.total_rows()).unwrap();
        (0..rows)
            .map(|row| terminal.row_wraps(Point::new(PointTag::Screen, 0, row)).unwrap())
            .collect()
    }

    /// `taken` shows what `stayed` does, at its grid and at each other width.
    fn assert_same_at_each_width(stayed: &mut Terminal, taken: &mut Terminal, case: &str) {
        for cols in std::iter::once(GRID.cols).chain(WIDTHS) {
            for terminal in [&mut *stayed, &mut *taken] {
                terminal.resize(cols, GRID.rows, 0, 0).unwrap();
            }
            let at = format!("{case}, {cols} columns");
            assert_eq!(read(taken, Format::Vt, false), read(stayed, Format::Vt, false), "{at}");
            assert_eq!(wraps(taken), wraps(stayed), "{at}");
            assert_eq!(taken.cursor(), stayed.cursor(), "{at}");
        }
    }

    fn numbered(count: usize) -> String {
        (1..=count).fold(String::new(), |lines, line| lines + &format!("line {line}\r\n"))
    }

    /// Lines that wrap, or end at the right edge, each in its own way.
    fn lines() -> Vec<(&'static str, String)> {
        let letters = |count: usize| "abcdefghij".repeat(count.div_ceil(10))[..count].to_owned();
        vec![
            ("long", letters(147)),
            ("longer than the screen", letters(40 * 9 + 5)),
            ("exactly the width", letters(40)),
            ("exactly two widths", letters(80)),
            (
                "a wide character at the edge",
                format!("{}界{}", letters(39), letters(50)),
            ),
            ("wide characters", "界".repeat(50)),
            ("trailing spaces", format!("{}{}", letters(30), " ".repeat(33))),
            ("spaces over the edge", format!("{}{}end", letters(38), " ".repeat(5))),
            (
                "a background to the edge",
                format!("\x1b[44m{}\x1b[K\x1b[0m", letters(50)),
            ),
            ("a row of background", "\x1b[44m\x1b[K\x1b[0m".to_owned()),
            ("tabs", format!("a\tb\t{}\tc\t{}", letters(20), letters(30))),
            (
                "styles",
                format!("\x1b[1;31m{}\x1b[0;4m{}\x1b[0m", letters(35), letters(60)),
            ),
            (
                "a link",
                format!(
                    "\x1b]8;id=a;https://example.com\x1b\\{}\x1b]8;;\x1b\\ text",
                    letters(90)
                ),
            ),
            ("combined characters", "e\u{301}x".repeat(33)),
            ("blank lines", "\r\n\r\n".to_owned()),
        ]
    }

    /// Each line at each place: on the screen, over the border and in the history, below a history or at its start.
    fn each_place(mut check: impl FnMut(&str, &str)) {
        for (name, line) in lines() {
            for above in [0, 8] {
                for below in 0..=9 {
                    let output = format!("{}{line}\r\n{}$ ", numbered(above), numbered(below));
                    check(&output, &format!("{name}, {above} lines above, {below} below"));
                }
            }
        }
    }

    #[test]
    fn a_line_wraps_again_at_each_width_wherever_the_border_is() {
        each_place(|output, case| {
            let mut stayed = terminal(GRID, output.as_bytes());
            let mut taken = terminal(GRID, &capture(&mut stayed, Kind::Attach).unwrap());
            assert_same_at_each_width(&mut stayed, &mut taken, case);
        });
    }

    #[test]
    fn a_resync_replaces_the_rows_of_the_client_by_lines_that_wrap_again() {
        each_place(|output, case| {
            let mut stayed = terminal(GRID, output.as_bytes());
            let mut taken = terminal(GRID, format!("{}\x1b[4h\x1b[?1049hold", "old ".repeat(99)).as_bytes());
            taken.vt_write(&capture(&mut stayed, Kind::Resync).unwrap());
            assert_same_at_each_width(&mut stayed, &mut taken, case);
        });
    }

    #[test]
    fn the_lines_under_a_full_screen_program_wrap_again_after_its_end() {
        each_place(|output, case| {
            let mut stayed = terminal(GRID, format!("{output}\x1b[?1049h\x1b[Hfull screen").as_bytes());
            let mut taken = terminal(GRID, &capture(&mut stayed, Kind::Attach).unwrap());
            for terminal in [&mut stayed, &mut taken] {
                terminal.vt_write(b"\x1b[?1049l");
            }
            assert_same_at_each_width(&mut stayed, &mut taken, case);
        });
    }

    /// The visible rows go over a line from the history in the modes that the program set.
    #[test]
    fn the_modes_of_the_program_do_not_change_the_line_at_the_border() {
        for modes in [
            "\x1b[4h",
            "\x1b[?7l",
            "\x1b[4h\x1b[?7l",
            "\x1b[2;5r\x1b[?6h",
            "\x1b[?69h\x1b[3;20s",
        ] {
            each_place(|output, case| {
                let mut stayed = terminal(GRID, format!("{output}{modes}").as_bytes());
                let mut taken = terminal(GRID, &capture(&mut stayed, Kind::Attach).unwrap());
                for next in ["", "x\x1b[Dy"] {
                    stayed.vt_write(next.as_bytes());
                    taken.vt_write(next.as_bytes());
                    let [expected, shown] = [&mut stayed, &mut taken].map(|terminal| read(terminal, Format::Vt, false));
                    assert_eq!(shown, expected, "{modes:?}, {case}, {next:?}");
                    assert_eq!(taken.cursor(), stayed.cursor(), "{modes:?}, {case}, {next:?}");
                }
            });
        }
    }

    /// A clear drops the history. The rows that stay wrap again on a client that started from a snapshot.
    #[test]
    fn the_rows_after_a_clear_wrap_again() {
        for line in [130, 40 * 9] {
            let output = format!("{}$ {}", numbered(8), "typed ".repeat(line / 6));
            let mut stayed = terminal(GRID, output.as_bytes());
            let mut taken = terminal(GRID, &capture(&mut stayed, Kind::Attach).unwrap());
            stayed.clear_screen().unwrap();
            taken.vt_write(&repaint(&mut stayed).unwrap());
            assert_same_at_each_width(&mut stayed, &mut taken, &format!("{line} characters"));
        }
    }

    /// A client that follows keeps its own grid: it has each line of the history once, and none on its screen.
    #[test]
    fn a_client_of_another_grid_gets_each_row_of_the_history_once() {
        let text = |terminal: &mut Terminal| read(terminal, Format::Plain, true).replace([' ', '\n'], "");
        let grids = [20, 39, 41, 90].map(|cols| [2, 6, 11].map(|rows| GridSize { cols, rows }));
        for grid in grids.into_iter().flatten() {
            each_place(|output, case| {
                let case = format!("{grid:?}, {case}");
                let mut session = terminal(GRID, output.as_bytes());
                let bytes = capture_for(&mut session, Kind::Attach, grid).unwrap();
                let mut taken = terminal(grid, &bytes);
                assert_eq!(text(&mut taken), text(&mut session), "{case}");
                let history = session.total_rows() - usize::from(GRID.rows);
                if history > 0 && grid.rows == 11 {
                    // the screen has the visible rows alone
                    let mut alone = terminal(grid, visible(&mut session, true).as_bytes());
                    assert_eq!(visible(&mut taken, false), visible(&mut alone, false), "{case}");
                }
            });
        }
    }

    /// A client at the bottom of its screen scrolls at each wrap, which fills the new row with the background of the pen.
    /// The session did not, when it wrapped the line above its bottom row or at a new width.
    #[test]
    fn a_background_ends_where_the_session_ends_it() {
        let line = format!("\x1b[44m{}\x1b[0m", "abcdefghij".repeat(5));
        for below in 0..=20 {
            let above_the_bottom = format!("{}\x1b[H\x1b[J{line}\r\n{}$ ", numbered(20), numbered(below));
            let mut unfilled = terminal(GRID, above_the_bottom.as_bytes());
            let mut resized = terminal(GridSize { cols: 60, ..GRID }, b"");
            resized.vt_write(format!("{}{line}\r\n{}$ ", numbered(20), numbered(below)).as_bytes());
            resized.resize(GRID.cols, GRID.rows, 0, 0).unwrap();
            for (session, case) in [(&mut unfilled, "above the bottom"), (&mut resized, "resized")] {
                let mut taken = terminal(GRID, &capture(session, Kind::Attach).unwrap());
                let [shown, expected] = [&mut taken, session].map(|terminal| read(terminal, Format::Vt, false));
                assert_eq!(shown, expected, "{case}, {below} below");
            }
            let at_the_bottom = format!("{}{line}\r\n{}$ ", numbered(20), numbered(below));
            let mut filled = terminal(GRID, at_the_bottom.as_bytes());
            let mut taken = terminal(GRID, &capture(&mut filled, Kind::Attach).unwrap());
            assert_same_at_each_width(&mut filled, &mut taken, &format!("at the bottom, {below} below"));
        }
    }

    /// The app's client gives a cluster the cells of its width, the server those of its codepoints. The rows of such a
    /// line can end elsewhere on the client.
    #[test]
    fn a_client_with_clusters_gets_each_character_once() {
        let letters = "abcdefghij".repeat(12);
        for cluster in [
            "\u{26a0}\u{fe0f}",
            "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}",
            "\u{1f1fa}\u{1f1f8}",
            "\u{1f44d}\u{1f3fd}",
        ] {
            for line in [
                format!("{cluster}{}", &letters[..69]),
                format!("{}{cluster}{}", &letters[..38], &letters[..50]),
                format!("{}{}", cluster.repeat(2), &letters[..110]),
            ] {
                for below in 0..=9 {
                    let output = format!("{}{line}\r\n{}$ ", numbered(8), numbered(below));
                    let mut session = terminal(GRID, output.as_bytes());
                    let mut taken = terminal(GRID, b"");
                    taken.set_mode_default(Mode::GRAPHEME_CLUSTER, true).unwrap();
                    taken.vt_write(&capture(&mut session, Kind::Attach).unwrap());
                    let [shown, expected] = [&mut taken, &mut session]
                        .map(|terminal| read(terminal, Format::Plain, true).replace([' ', '\n'], ""));
                    assert_eq!(shown, expected, "{line:?}, {below} below");
                }
            }
        }
    }

    /// A step over skipped cells (a tab, a background) ends the wrap that is due at the right edge.
    #[test]
    fn a_step_at_the_edge_of_a_client_overwrites_no_character() {
        let text = |terminal: &mut Terminal| read(terminal, Format::Plain, true).replace([' ', '\n'], "");
        let letters = "abcdefghij".repeat(5);
        let wide = "\u{26a0}\u{fe0f}".repeat(2);
        for (line, clusters) in [
            (format!("{letters}\ty"), false),
            (format!("{letters}\x1b[44m\x1b[K\x1b[0m"), false),
            (format!("{}\ty", &letters[..20]), false),
            (format!("{}\x1b[44m\x1b[K\x1b[0m", &letters[..20]), false),
            (format!("{wide}{0}{0}\x1b[Cy{letters}", &letters[..38]), true),
        ] {
            for cols in 2..=60 {
                let grid = GridSize { cols, ..GRID };
                let output = format!("{line}\r\n{}$ ", numbered(9));
                let mut session = terminal(GRID, output.as_bytes());
                let mut taken = terminal(grid, b"");
                taken.set_mode_default(Mode::GRAPHEME_CLUSTER, clusters).unwrap();
                taken.vt_write(&capture_for(&mut session, Kind::Attach, grid).unwrap());
                assert_eq!(text(&mut taken), text(&mut session), "{line:?}, {cols} columns");
                if cols == 60 && !clusters {
                    assert!(wraps(&taken).iter().all(|wraps| !wraps));
                    let start = line.split(['\t', '\x1b']).next().unwrap();
                    assert!(read(&mut taken, Format::Plain, false).contains(start), "{line:?}");
                }
            }
        }
    }

    /// The step is at the edge only with clusters, in the row above the border.
    #[test]
    fn a_step_at_the_edge_in_the_line_over_the_border_overwrites_no_character() {
        let wide = "\u{26a0}\u{fe0f}".repeat(2);
        let line = format!("{wide}{}\x1b[Cy second row", &"abcdefghij".repeat(4)[..36]);
        for above in [0, 8] {
            let output = format!("{}{line}\r\n{}$ ", numbered(above), numbered(4));
            let mut session = terminal(GRID, output.as_bytes());
            let border = session.total_rows() - usize::from(GRID.rows);
            assert!(wraps(&session)[border - 1], "the line is not over the border");
            let mut taken = terminal(GRID, b"");
            taken.set_mode_default(Mode::GRAPHEME_CLUSTER, true).unwrap();
            taken.vt_write(&capture(&mut session, Kind::Attach).unwrap());
            let [shown, expected] =
                [&mut taken, &mut session].map(|terminal| read(terminal, Format::Plain, true).replace([' ', '\n'], ""));
            assert_eq!(shown, expected, "{above} above");
        }
    }

    /// The cells of a step that begins at the edge of the client look as the session's do.
    #[test]
    fn a_step_at_the_edge_of_a_client_has_the_look_of_its_cells() {
        let letters = "abcdefghij".repeat(2);
        let (link, end) = ("\x1b]8;id=a;https://example.com\x1b\\", "\x1b]8;;\x1b\\");
        for (line, spaces) in [
            (
                format!("\x1b[1;4m{letters}\x1b[6Cy\x1b[0m"),
                format!("\x1b[1;4m{letters}\x1b[0m      \x1b[1;4my\x1b[0m"),
            ),
            (
                format!("{letters}\x1b[44m\x1b[6X\x1b[6C\x1b[0my"),
                format!("{letters}\x1b[44m      \x1b[0my"),
            ),
            (
                format!("{link}{letters}{end}\x1b[6Cy"),
                format!("{link}{letters}{end}      y"),
            ),
            (
                format!("{link}\x1b[4m{letters}\x1b[6Cy{end}\x1b[0m"),
                format!("{link}\x1b[4m{letters}{end}\x1b[0m      {link}\x1b[4my{end}\x1b[0m"),
            ),
        ] {
            let grid = GridSize { cols: 20, ..GRID };
            let [mut session, mut spaced] = [(GRID, &line), (grid, &spaces)]
                .map(|(grid, line)| terminal(grid, format!("{line}\r\n{}$ ", numbered(9)).as_bytes()));
            let mut taken = terminal(grid, &capture_for(&mut session, Kind::Attach, grid).unwrap());
            let [shown, expected] = [&mut taken, &mut spaced].map(|terminal| read(terminal, Format::Vt, false));
            assert_eq!(shown, expected, "{line:?}");
        }
    }

    /// The rows after an erased continuation cannot be joined. The other lines of the history still wrap again.
    #[test]
    fn a_line_that_does_not_come_back_leaves_the_wraps_of_the_others() {
        let long = "words of a long line ".repeat(6);
        let erased = format!("{}\x08\x1b[K", "a".repeat(41));
        let output = format!("{long}\r\n{erased}\r\n{long}\r\n{erased}\r\n{long}\r\n{}", numbered(20));
        let mut session = terminal(GRID, output.as_bytes());
        let mut taken = terminal(GRID, &capture(&mut session, Kind::Attach).unwrap());
        assert_eq!(
            read(&mut taken, Format::Vt, false),
            read(&mut session, Format::Vt, false)
        );
        let (kept, all) = [&taken, &session]
            .map(|terminal| wraps(terminal).iter().filter(|wraps| **wraps).count())
            .into();
        assert_eq!((kept, all), (all - 2, 3 * 3 + 2));
    }

    /// The formatter ends a style and a link at the end of each page of the session, which no client sees.
    #[test]
    fn a_line_over_the_end_of_a_page_keeps_its_wraps() {
        for (start, end) in [
            ("\x1b[1;31m", "\x1b[0m"),
            ("\x1b]8;;https://example.com\x1b\\", "\x1b]8;;\x1b\\"),
        ] {
            let line = format!("{start}{}{end}\r\n", "styled ".repeat(400));
            let mut session = terminal(GRID, line.repeat(60).as_bytes());
            let taken = terminal(GRID, &capture(&mut session, Kind::Attach).unwrap());
            assert!(wraps(&taken) == wraps(&session), "a line lost its wraps: {start:?}");
        }
    }

    /// A history at the limits of the server.
    #[test]
    fn a_full_history_keeps_each_row_and_each_wrap() {
        let mut session = terminal(GRID, b"");
        session.set_scrollback_limits(SCROLLBACK_LIMITS).unwrap();
        for line in 0..6000 {
            let color = line % 256;
            session.vt_write(format!("\x1b[38;5;{color}m{line} {}\x1b[0m\r\n", "long ".repeat(line % 23)).as_bytes());
        }
        assert!(session.total_rows() > 9000, "{} rows", session.total_rows());
        for full_screen in ["", "\x1b[?1049h"] {
            session.vt_write(full_screen.as_bytes());
            let mut taken = terminal(GRID, &capture(&mut session, Kind::Attach).unwrap());
            taken.vt_write(b"\x1b[?1049l");
            session.vt_write(b"\x1b[?1049l");
            assert_eq!(taken.total_rows(), session.total_rows());
            let [shown, expected] = [&mut taken, &mut session].map(|terminal| read(terminal, Format::Plain, false));
            let differs = shown
                .lines()
                .zip(expected.lines())
                .find(|(shown, expected)| shown != expected);
            assert_eq!(differs, None);
            assert!(wraps(&taken) == wraps(&session), "a line lost its wraps");
        }
    }
}
