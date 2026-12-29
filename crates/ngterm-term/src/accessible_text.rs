//! The text of a pane's viewport as assistive technology reads it: one line for each row, the columns that each
//! character covers, the caret and the selection.
//!
//! Ported from Ghostty's `src/a11y/text.zig` and the grid part of `src/a11y/offsets.zig` (MIT), over a [`Frame`] in
//! place of the plain-text formatter. Ghostty's offsets count through the whole text; a [`TextPosition`] counts in its
//! row, because AccessKit takes one text run for each row. AccessKit also does what the rest of `offsets.zig` does for
//! GTK: the extents, the character at a point, and the difference between two texts, where it does not find a scroll as
//! Ghostty does. The selection is ngterm's own: Ghostty gives GTK none.

use crate::render::{CellWidth, Frame, Row};

/// The text of one viewport.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccessibleText {
    /// One entry for each row of the viewport, also for a blank one.
    pub rows: Vec<AccessibleRow>,
    /// The character under the cursor; the end of its row when the cursor is past the text, and the end of the text
    /// when the cursor is outside the viewport.
    pub caret: TextPosition,
    /// The selected text that the viewport shows: the end that stays, then the end that the user moves. The first of
    /// the two in the text is inclusive, the other exclusive. A block selection gives all the text between its first
    /// and its last cell, as assistive technology knows one range only.
    pub selection: Option<(TextPosition, TextPosition)>,
}

/// One row: its text with no line break, blank cells after the last character left out. A cell whose
/// characters the window does not draw ([`Row::shown_text`]) is blank.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccessibleRow {
    text: String,
    /// The columns of each `char` of `text`: 2 for a wide character, 0 for a combining mark, else 1.
    widths: Vec<u8>,
}

/// A place in an [`AccessibleText`]: before the `char` with the index `character` of a row, or at the row's end.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct TextPosition {
    pub row: usize,
    pub character: usize,
}

impl AccessibleText {
    #[must_use]
    pub fn new(frame: &Frame) -> Self {
        let mut text = Self {
            rows: frame.rows.iter().map(|row| AccessibleRow::new(row)).collect(),
            ..Self::default()
        };
        text.caret = frame
            .cursor
            .position
            .and_then(|cursor| text.position(usize::from(cursor.row), usize::from(cursor.column)))
            .unwrap_or_else(|| text.end());
        text.selection = text.selected(frame);
        text
    }

    /// The end of the last row.
    #[must_use]
    pub fn end(&self) -> TextPosition {
        TextPosition {
            row: self.rows.len().saturating_sub(1),
            character: self.rows.last().map_or(0, AccessibleRow::len),
        }
    }

    /// The character in a cell, or the row's end past its text; `None` past the last row.
    fn position(&self, row: usize, column: usize) -> Option<TextPosition> {
        let character = self.rows.get(row)?.character_at(column);
        Some(TextPosition { row, character })
    }

    fn selected(&self, frame: &Frame) -> Option<(TextPosition, TextPosition)> {
        let mut selected = frame
            .rows
            .iter()
            .enumerate()
            .filter_map(|(row, cells)| Some((row, cells.selection()?)));
        let (first_row, (first, last)) = selected.next()?;
        let (last_row, (_, last)) = selected.next_back().unwrap_or((first_row, (first, last)));
        let start = self.position(first_row, usize::from(first))?;
        let end = TextPosition {
            row: last_row,
            character: self.rows.get(last_row)?.character_after(usize::from(last)),
        };
        let ends = if frame.selection_backward {
            (end, start)
        } else {
            (start, end)
        };
        (start < end).then_some(ends)
    }
}

impl AccessibleRow {
    fn new(row: &Row) -> Self {
        let mut built = Self::default();
        let mut blanks: usize = 0;
        for (column, cell) in row.cells().iter().enumerate() {
            if matches!(cell.width, CellWidth::SpacerTail | CellWidth::SpacerHead) {
                continue;
            }
            let mut width = if cell.width == CellWidth::Wide { 2 } else { 1 };
            let text = row.shown_text(column);
            if text.is_empty() {
                blanks += usize::from(width);
                continue;
            }
            for _ in 0..std::mem::take(&mut blanks) {
                built.push(' ', 1);
            }
            for character in text.chars() {
                built.push(character, std::mem::take(&mut width));
            }
        }
        built
    }

    fn push(&mut self, character: char, width: u8) {
        self.text.push(character);
        self.widths.push(width);
    }

    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// How many `char`s the row has.
    #[must_use]
    pub fn len(&self) -> usize {
        self.widths.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.widths.is_empty()
    }

    /// Each `char` with the number of columns it covers.
    pub fn characters(&self) -> impl Iterator<Item = (char, u8)> + '_ {
        self.text.chars().zip(self.widths.iter().copied())
    }

    /// The character in `column`, never a combining mark; the row's end past its text.
    fn character_at(&self, column: usize) -> usize {
        self.first_character(|start, width| column < start + width)
    }

    /// The first character that starts after `column`; the row's end when there is none.
    fn character_after(&self, column: usize) -> usize {
        self.first_character(|start, _| column < start)
    }

    fn first_character(&self, wanted: impl Fn(usize, usize) -> bool) -> usize {
        let mut start = 0;
        for (index, &width) in self.widths.iter().enumerate() {
            let width = usize::from(width);
            if width > 0 && wanted(start, width) {
                return index;
            }
            start += width;
        }
        self.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        CLICK_REPEAT_INTERVAL, GestureEvent, GridPoint, GridSize, Pane, PaneConfig, Scroll, SelectionAdjust,
        StreamFeed, StreamOut,
    };
    use std::time::{Duration, Instant};

    /// A pane with no program; its cells are 10 by 20 pixels.
    struct Screen {
        pane: Pane,
        feed: StreamFeed,
        _out: StreamOut,
    }

    impl Screen {
        fn new(cols: u16, rows: u16, output: &str) -> Self {
            let (pane, feed, out) = Pane::stream(&PaneConfig::new(GridSize {
                cols,
                rows,
                cell_width: 10,
                cell_height: 20,
            }))
            .unwrap();
            let screen = Self { pane, feed, _out: out };
            screen.write(output);
            screen
        }

        fn write(&self, output: &str) {
            assert!(self.feed.deliver(output.as_bytes()));
            while !self.pane.io_idle() {
                std::thread::sleep(Duration::from_millis(2));
            }
        }

        fn select(&self, from: (u16, u32), to: (u16, u32), block: bool) {
            let point = |(column, row)| GridPoint::viewport(column, row);
            self.pane.select(point(from), point(to), block).unwrap();
        }

        /// Press the button `clicks` times on a point, and hold it.
        fn press(&self, clicks: u8, (x, y): (f32, f32)) {
            let time = Instant::now();
            for click in 1..=clicks {
                let press = GestureEvent::Press {
                    x,
                    y,
                    time,
                    output: false,
                    repeat_interval: CLICK_REPEAT_INTERVAL,
                };
                assert_eq!(self.pane.gesture(press).unwrap().click_count, click);
            }
        }

        fn text(&self) -> AccessibleText {
            AccessibleText::new(&self.pane.frame().frame)
        }
    }

    fn lines(text: &AccessibleText) -> Vec<&str> {
        text.rows.iter().map(AccessibleRow::text).collect()
    }

    fn at(row: usize, character: usize) -> TextPosition {
        TextPosition { row, character }
    }

    fn row(text: &str, widths: &[u8]) -> AccessibleRow {
        assert_eq!(text.chars().count(), widths.len());
        AccessibleRow {
            text: text.to_owned(),
            widths: widths.to_vec(),
        }
    }

    // the cases of `text.zig`, in its order

    #[test]
    fn each_row_is_a_line_with_no_trailing_blanks() {
        let text = Screen::new(10, 3, "hello\r\nworld").text();
        assert_eq!(lines(&text), ["hello", "world", ""]);
    }

    #[test]
    fn spaces_that_the_program_printed_at_the_end_are_text() {
        let text = Screen::new(10, 1, "$ ls ").text();
        assert_eq!(lines(&text), ["$ ls "]);
        assert_eq!(text.caret, at(0, 5));
    }

    #[test]
    fn a_blank_row_has_a_line_too() {
        let text = Screen::new(10, 5, "\x1b[2;1Hmid\x1b[5;3H").text();
        assert_eq!(lines(&text), ["", "mid", "", "", ""]);
        assert_eq!(text.caret, at(4, 0));
        assert_eq!(text.caret, text.end());
    }

    #[test]
    fn a_wide_character_covers_two_columns() {
        let text = Screen::new(20, 2, "wide 日本語 tail").text();
        assert_eq!(text.rows[0].widths, [1, 1, 1, 1, 1, 2, 2, 2, 1, 1, 1, 1, 1]);
        assert_eq!(text.rows[0].character_at(12), 9, "the t of tail");
    }

    #[test]
    fn a_combining_mark_covers_no_column() {
        let text = Screen::new(10, 1, "e\u{301}x").text();
        assert_eq!(lines(&text), ["e\u{301}x"]);
        assert_eq!(text.rows[0].widths, [1, 0, 1]);
    }

    #[test]
    fn blanks_inside_a_row_are_spaces() {
        let text = Screen::new(10, 1, "ab\x1b[1;6Hcd").text();
        assert_eq!(lines(&text), ["ab   cd"]);
        assert_eq!(text.rows[0].widths, [1; 7]);
    }

    #[test]
    fn a_wide_window_keeps_a_long_run_of_blanks() {
        let text = Screen::new(400, 1, "a\x1b[1;400Hb").text();
        assert_eq!(lines(&text), [format!("a{}b", " ".repeat(398))]);
    }

    #[test]
    fn past_the_text_the_caret_is_at_the_end_of_its_row() {
        let text = Screen::new(10, 3, "hi\r\nabc").text();
        assert_eq!(text.caret, at(1, 3));
        let text = Screen::new(10, 3, "hi\r\nabc\x1b[1;8H").text();
        assert_eq!(text.caret, at(0, 2));
    }

    #[test]
    fn inside_a_run_of_blanks_the_caret_is_at_its_column() {
        let text = Screen::new(10, 1, "ab\x1b[1;7Hcd\x1b[1;4H").text();
        assert_eq!(lines(&text), ["ab    cd"]);
        assert_eq!(text.caret, at(0, 3));
    }

    #[test]
    fn on_the_second_column_of_a_wide_character_the_caret_is_at_the_character() {
        let text = Screen::new(10, 1, "ab日cd\x1b[1;4H").text();
        assert_eq!(lines(&text), ["ab日cd"]);
        assert_eq!(text.caret, at(0, 2));
    }

    #[test]
    fn the_caret_follows_its_row_in_the_scrollback() {
        let screen = Screen::new(10, 3, "1\r\n2\r\n3\r\n4\r\n5\x1b[2;1H");
        let text = screen.text();
        assert_eq!(lines(&text), ["3", "4", "5"]);
        assert_eq!(text.caret, at(1, 0));
        screen.pane.scroll(Scroll::Rows(-1));
        let text = screen.text();
        assert_eq!(lines(&text), ["2", "3", "4"]);
        assert_eq!(text.caret, at(2, 0));
        screen.pane.scroll(Scroll::Rows(-1));
        let text = screen.text();
        assert_eq!(lines(&text), ["1", "2", "3"]);
        assert_eq!(text.caret, text.end(), "the cursor's row is below the viewport");
    }

    #[test]
    fn an_erased_screen_leaves_no_old_text() {
        let screen = Screen::new(10, 2, "first");
        screen.text();
        screen.write("\x1b[2J\x1b[1;1H2nd");
        assert_eq!(lines(&screen.text()), ["2nd", ""]);
    }

    // ngterm's own: characters that the window does not draw

    #[test]
    fn concealed_characters_are_as_many_blanks_as_their_columns() {
        let text = Screen::new(20, 1, "a \x1b[8mx日e\u{301}\x1b[0m b\x1b[1;5H").text();
        assert_eq!(lines(&text), ["a      b"]);
        assert_eq!(text.rows[0].widths, [1; 8]);
        assert_eq!(text.caret, at(0, 4), "on the second column of the wide character");
    }

    #[test]
    fn concealed_characters_at_the_end_of_a_row_are_not_text() {
        let text = Screen::new(20, 2, "ab\x1b[8m c日\r\nall").text();
        assert_eq!(lines(&text), ["ab", ""]);
        assert_eq!(text.caret, at(1, 0));
    }

    #[test]
    fn the_cells_of_a_kitty_image_are_blanks() {
        let image = "\u{10EEEE}\u{305}\u{305}\u{10EEEE}\u{305}\u{30D}";
        let text = Screen::new(20, 2, &format!("a{image}b\r\n{image}")).text();
        assert_eq!(lines(&text), ["a  b", ""]);
        assert_eq!(text.rows[0].widths, [1; 4]);
    }

    #[test]
    fn a_selection_keeps_its_characters_around_concealed_ones() {
        let screen = Screen::new(20, 1, "a \x1b[8mx日\x1b[0m b \x1b[8mend");
        for (from, to, ends) in [
            ((0, 0), (6, 0), Some((at(0, 0), at(0, 7)))),
            ((3, 0), (6, 0), Some((at(0, 3), at(0, 7)))),
            ((6, 0), (9, 0), Some((at(0, 6), at(0, 8)))),
            ((8, 0), (10, 0), None),
        ] {
            screen.select(from, to, false);
            assert_eq!(screen.text().selection, ends, "{from:?} to {to:?}");
        }
    }

    // the `grid:` cases of `offsets.zig` that AccessKit leaves to this module

    #[test]
    fn a_position_counts_characters_and_not_bytes() {
        let text = AccessibleText {
            rows: vec![row("║║", &[1, 1]), row("abc", &[1; 3])],
            ..AccessibleText::default()
        };
        assert_eq!(text.position(1, 0), Some(at(1, 0)));
        assert_eq!(text.position(1, 2), Some(at(1, 2)));
        assert_eq!(text.position(0, 1), Some(at(0, 1)));
    }

    #[test]
    fn a_column_past_the_text_is_the_rows_end_and_a_row_past_the_last_is_none() {
        let text = AccessibleText {
            rows: vec![row("ab", &[1, 1]), row("cd", &[1, 1])],
            ..AccessibleText::default()
        };
        assert_eq!(text.position(1, 99), Some(at(1, 2)));
        assert_eq!(text.position(7, 0), None);
    }

    #[test]
    fn both_columns_of_a_wide_character_give_that_character() {
        let row = row("日本語ab", &[2, 2, 2, 1, 1]);
        let found: Vec<usize> = (0..9).map(|column| row.character_at(column)).collect();
        assert_eq!(found, [0, 0, 1, 1, 2, 2, 3, 4, 5]);
    }

    #[test]
    fn a_column_gives_the_base_character_and_not_its_mark() {
        let row = row("e\u{301}x", &[1, 0, 1]);
        assert_eq!(row.character_at(0), 0);
        assert_eq!(row.character_at(1), 2);
        assert_eq!(row.character_after(0), 2, "a selection of the character has its mark");
    }

    // ngterm's own: the selection

    #[test]
    fn the_selection_of_the_terminal_is_the_selection_of_the_text() {
        let screen = Screen::new(10, 3, "one 日e\u{301}\r\ntwo\r\nthree");
        assert_eq!(screen.text().selection, None);
        for (from, to, block, ends) in [
            ((1, 0), (6, 0), false, (at(0, 1), at(0, 7))),
            ((6, 0), (1, 0), false, (at(0, 7), at(0, 1))),
            ((4, 0), (2, 2), false, (at(0, 4), at(2, 3))),
            // a block is the text from its first cell to its last
            ((1, 0), (1, 2), true, (at(0, 1), at(2, 2))),
            ((4, 2), (1, 0), true, (at(2, 5), at(0, 1))),
        ] {
            screen.select(from, to, block);
            assert_eq!(screen.text().selection, Some(ends), "{from:?} to {to:?}");
        }
    }

    #[test]
    fn the_end_that_a_drag_moves_is_the_second_one() {
        let screen = Screen::new(10, 3, "one two\r\nthree\r\nfour five");
        let (one, two, three, five) = ((15.0, 10.0), (55.0, 10.0), (25.0, 30.0), (65.0, 50.0));
        for (clicks, from, to, ends) in [
            (1, three, two, (at(1, 2), at(0, 5))),
            (2, three, five, (at(1, 0), at(2, 9))),
            (3, three, one, (at(1, 5), at(0, 0))),
            (3, three, five, (at(1, 0), at(2, 9))),
            (2, three, two, (at(1, 5), at(0, 4))),
        ] {
            screen.pane.reset_gesture();
            screen.press(clicks, from);
            let (x, y) = to;
            let drag = GestureEvent::Drag { x, y, rectangle: false };
            screen.pane.gesture(drag).unwrap();
            assert_eq!(
                screen.text().selection,
                Some(ends),
                "{clicks} clicks, {from:?} to {to:?}"
            );
        }
        assert!(screen.pane.adjust_selection(SelectionAdjust::Left));
        assert_eq!(
            screen.text().selection,
            Some((at(0, 4), at(1, 4))),
            "a key moves the other end"
        );
    }

    #[test]
    fn a_word_drag_that_scrolls_up_moves_the_first_end() {
        let screen = Screen::new(10, 3, "one\r\ntwo\r\nthree\r\nfour");
        let (x, y) = (15.0, 10.0);
        screen.press(2, (x, y));
        assert_eq!(screen.text().selection, Some((at(0, 0), at(0, 3))));
        let (y, rectangle) = (-5.0, false);
        for event in [
            GestureEvent::Drag { x, y, rectangle },
            GestureEvent::Tick { x, y, rectangle },
        ] {
            screen.pane.gesture(event).unwrap();
        }
        assert_eq!(
            screen.text().selection,
            Some((at(1, 3), at(0, 0))),
            "from two up to one"
        );
    }

    #[test]
    fn a_selection_of_blank_cells_alone_selects_no_text() {
        let screen = Screen::new(10, 2, "ab");
        screen.select((5, 0), (8, 0), false);
        assert_eq!(screen.text().selection, None);
    }
}
