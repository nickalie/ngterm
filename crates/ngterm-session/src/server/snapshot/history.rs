//! The scrollback in a snapshot (item 4 of the module docs of [`super`]): its lines with their soft wraps joined, so
//! that a client lays them out again at each new width.
//!
//! zmx writes each row as laid out, with a line break after it (`serializeTerminalState` in `src/terminal.zig` at
//! `a35f00a`, whose formatter does not unwrap). Those breaks then stay at each other width.
//!
//! Joined rows are written only where a terminal of the session's width lays them out as the session does
//! ([`super::replay`]). The history is examined in parts of [`PART`] rows, and a part that does not come back is
//! halved, so that one bad line leaves the wraps of the others. That line is written as laid out.
//!
//! A line that starts in the history and ends on the visible screen is written whole, on the blank screen after the
//! history. Line feeds then move its first rows into the client's scrollback, and the visible rows (item 5) go over the
//! rest of it. This counts the rows of the line, so only a client of the session's grid gets it. At another grid the
//! line breaks at the border, and no row is lost.

use std::ops::Range;

use ngterm_ghostty_vt::{FormatExtras, Point, PointTag, Region, Terminal};

use super::{SnapshotError, format, replay};
use crate::protocol::GridSize;

/// How many rows are examined at once, more when one line has more.
const PART: usize = 64;

/// The scrollback of `terminal`, then what scrolls all of it into the scrollback of a client of the grid `client` and
/// leaves the cursor home. The screen is then blank, but for the rows of a line that started in the scrollback.
/// Nothing without a scrollback.
pub(super) fn write(terminal: &mut Terminal, client: GridSize, out: &mut Vec<u8>) -> Result<(), SnapshotError> {
    let history = History::read(terminal)?;
    let border = history.border(terminal, client)?;
    let above = border.as_ref().map_or(history.rows, |border| border.above);
    if above > 0 {
        history.lines(terminal, 0..above, out)?;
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

struct History {
    rows: usize,
    /// Whether each row of the history, then of the visible screen, soft-wraps.
    wraps: Vec<bool>,
}

impl History {
    fn read(terminal: &Terminal) -> Result<Self, SnapshotError> {
        let total = terminal.total_rows();
        let rows = total.saturating_sub(usize::from(terminal.rows()));
        let wraps = (0..if rows == 0 { 0 } else { total })
            .map(|row| terminal.row_wraps(Point::new(PointTag::Screen, 0, number(row))))
            .collect::<Result<_, _>>()
            .map_err(|err| SnapshotError::Format(err.to_string()))?;
        Ok(Self { rows, wraps })
    }

    fn border(&self, terminal: &mut Terminal, client: GridSize) -> Result<Option<Border>, SnapshotError> {
        let grid = (terminal.cols(), terminal.rows());
        if self.rows == 0 || !self.wraps[self.rows - 1] || (client.cols, client.rows) != grid {
            return Ok(None);
        }
        let above = self.line_start(self.rows - 1, 0);
        let below = &self.wraps[self.rows..];
        let visible = below.iter().position(|wraps| !wraps).map_or(below.len(), |row| row + 1);
        let line = above..self.rows + visible;
        let joined = text(terminal, &line, true)?;
        // the line feeds count from its last row
        Ok(
            (last_row(terminal, &line, &joined)? == Some(line.len() - 1)).then(|| Border {
                above,
                visible: u16::try_from(visible).unwrap_or(client.rows),
                line: joined,
            }),
        )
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
            if let Some(last) = last_row(terminal, &rows, &joined)? {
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
fn last_row(terminal: &mut Terminal, rows: &Range<usize>, joined: &[u8]) -> Result<Option<usize>, SnapshotError> {
    let Ok(height) = u16::try_from(rows.len()) else {
        return Ok(None);
    };
    let replayed = replay(terminal, region(terminal, rows), height, joined)?;
    Ok(replayed.map(|replayed| usize::from(replayed.cursor().1)))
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
    use ngterm_ghostty_vt::{Format, FormatOptions, ScrollbackLimits};

    use super::super::{Kind, active, capture, capture_for, mark_default_cursor, repaint};
    use super::*;
    use crate::server::pane::SCROLLBACK_LIMITS;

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
