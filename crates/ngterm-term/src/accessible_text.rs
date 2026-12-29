//! The text of a pane's viewport as assistive technology reads it: one line for each row, the columns that each
//! character covers, the caret and the selection.
//!
//! Ported from Ghostty's `src/a11y/text.zig` and the grid part of `src/a11y/offsets.zig` (MIT), over a [`Frame`] in
//! place of the plain-text formatter. Ghostty's offsets count through the whole text; a [`TextPosition`] counts in its
//! row, because AccessKit takes one text run for each row. AccessKit also does what the rest of `offsets.zig` does for
//! GTK: the difference between two texts, the extents, and the character at a point. The selection is ngterm's own:
//! Ghostty gives GTK none.

use crate::pane::Pane;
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

/// One row: its text with no line break, blank cells after the last character left out.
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

impl Pane {
    /// The text of `frame`, which is a frame of this pane.
    #[must_use]
    pub fn accessible_text(&self, frame: &Frame) -> AccessibleText {
        let mut text = AccessibleText::new(frame);
        if let Some((start, end)) = text.selection
            && self.selection().is_some_and(|selection| selection.is_backward())
        {
            text.selection = Some((end, start));
        }
        text
    }
}

impl AccessibleText {
    /// The text of `frame`, with a selection that goes forward: a frame does not hold the direction.
    fn new(frame: &Frame) -> Self {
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
        (start < end).then_some((start, end))
    }
}

impl AccessibleRow {
    fn new(row: &Row) -> Self {
        let mut built = Self::default();
        let mut blanks = 0;
        for (column, cell) in row.cells().iter().enumerate() {
            if matches!(cell.width, CellWidth::SpacerTail | CellWidth::SpacerHead) {
                continue;
            }
            let text = row.text(column);
            if text.is_empty() {
                blanks += 1;
                continue;
            }
            for _ in 0..std::mem::take(&mut blanks) {
                built.push(' ', 1);
            }
            let mut width = if cell.width == CellWidth::Wide { 2 } else { 1 };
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
    use crate::render::{Capture, MouseShape};
    use ngterm_ghostty_vt as vt;

    struct Screen {
        terminal: vt::Terminal,
        capture: Capture,
        frame: Frame,
    }

    impl Screen {
        fn new(cols: u16, rows: u16, output: &str) -> Self {
            crate::init();
            let mut screen = Self {
                terminal: vt::Terminal::new(cols, rows).unwrap(),
                capture: Capture::new().unwrap(),
                frame: Frame::default(),
            };
            screen.write(output);
            screen
        }

        fn write(&mut self, output: &str) {
            self.terminal.vt_write(output.as_bytes());
        }

        fn select(&mut self, from: (u16, u32), to: (u16, u32), block: bool) {
            let point = |(column, row)| vt::Point::new(vt::PointTag::Viewport, column, row);
            self.terminal.set_selection(point(from), point(to), block).unwrap();
            self.capture.touch();
        }

        fn text(&mut self) -> AccessibleText {
            self.capture.state.update(&mut self.terminal).unwrap();
            if let Some(frame) = self.capture.convert(&self.frame, MouseShape::Default).unwrap() {
                self.frame = frame;
            }
            AccessibleText::new(&self.frame)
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
        let mut screen = Screen::new(10, 3, "1\r\n2\r\n3\r\n4\r\n5\x1b[2;1H");
        let text = screen.text();
        assert_eq!(lines(&text), ["3", "4", "5"]);
        assert_eq!(text.caret, at(1, 0));
        screen.terminal.scroll_viewport(vt::Scroll::Rows(-1));
        let text = screen.text();
        assert_eq!(lines(&text), ["2", "3", "4"]);
        assert_eq!(text.caret, at(2, 0));
        screen.terminal.scroll_viewport(vt::Scroll::Rows(-1));
        let text = screen.text();
        assert_eq!(lines(&text), ["1", "2", "3"]);
        assert_eq!(text.caret, text.end(), "the cursor's row is below the viewport");
    }

    #[test]
    fn an_erased_screen_leaves_no_old_text() {
        let mut screen = Screen::new(10, 2, "first");
        screen.text();
        screen.write("\x1b[2J\x1b[1;1H2nd");
        assert_eq!(lines(&screen.text()), ["2nd", ""]);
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
        let mut screen = Screen::new(10, 3, "one 日e\u{301}\r\ntwo\r\nthree");
        assert_eq!(screen.text().selection, None);
        screen.select((1, 0), (6, 0), false);
        assert_eq!(screen.text().selection, Some((at(0, 1), at(0, 7))));
        screen.select((4, 0), (2, 2), false);
        assert_eq!(screen.text().selection, Some((at(0, 4), at(2, 3))));
        screen.select((1, 0), (1, 2), true);
        assert_eq!(
            screen.text().selection,
            Some((at(0, 1), at(2, 2))),
            "a block, from its first cell to its last"
        );
    }

    #[test]
    fn a_selection_of_blank_cells_alone_selects_no_text() {
        let mut screen = Screen::new(10, 2, "ab");
        screen.select((5, 0), (8, 0), false);
        assert_eq!(screen.text().selection, None);
    }
}
