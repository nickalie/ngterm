//! Reading cells by their point (`grid_ref.h`): a row of the active area as the program left it, whatever the
//! viewport shows (scrolled back or not) and whatever the selection or a search covers.
//!
//! Each read resolves its points to untracked grid references and copies what they hold within one borrow of the
//! terminal, so no reference outlives the next mutating call. The library warns that grid references are no render
//! loop: a renderer reads a [`crate::RenderState`] instead (whose dirty flags this read leaves alone).

use crate::cell::{CellWidth, Style};
use crate::selection::{Point, PointTag};
use crate::{Error, Terminal, ffi};

/// One cell, read by its point.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GridCell {
    /// The grapheme cluster; empty for a cell without text.
    pub text: String,
    pub width: CellWidth,
    /// The cell's style (the default one for a cell with none).
    pub style: Style,
    /// Part of an OSC 8 hyperlink.
    pub hyperlink: bool,
}

/// One row, read by its points.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GridRow {
    /// Left to right, one per column.
    pub cells: Vec<GridCell>,
    /// The row soft-wraps: its text continues on the next row.
    pub wrapped: bool,
}

/// What the shell's marks (OSC 133) say of a row.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum RowMark {
    #[default]
    None,
    /// The first row of a prompt.
    Prompt,
    /// A later row of the prompt above it.
    Continuation,
}

/// A cell as a prompt click counts it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct PromptCell {
    /// The user typed it at a prompt.
    pub input: bool,
    pub width: CellWidth,
}

/// A row as a prompt click reads it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PromptRow {
    pub mark: RowMark,
    /// The row soft-wraps onto the next one.
    pub wrapped: bool,
    /// The row is the rest of the one above it, which soft-wraps.
    pub continues: bool,
    /// Left to right, one per column.
    pub cells: Vec<PromptCell>,
}

impl Terminal {
    /// Row `y` of the screen (0 is the top of the scrollback) with the shell's marks.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidValue`] for a row past the screen; the library's result when a cell cannot be read.
    pub fn prompt_row(&self, y: u32) -> Result<PromptRow, Error> {
        let cell = |x| self.grid_ref(Point::new(PointTag::Screen, x, y));
        let first = cell(0)?;
        Ok(PromptRow {
            mark: mark(&first)?,
            wrapped: row_flag(&first, ffi::GHOSTTY_ROW_DATA_WRAP)?,
            continues: row_flag(&first, ffi::GHOSTTY_ROW_DATA_WRAP_CONTINUATION)?,
            cells: (0..self.cols())
                .map(|x| prompt_cell(&cell(x)?))
                .collect::<Result<_, _>>()?,
        })
    }

    /// The shell's mark of row `y` of the screen.
    ///
    /// # Errors
    ///
    /// As [`Self::prompt_row`].
    pub fn row_mark(&self, y: u32) -> Result<RowMark, Error> {
        mark(&self.grid_ref(Point::new(PointTag::Screen, 0, y))?)
    }

    /// Row `y` of the active area (0 is its top row), as the program left it: the viewport's scroll position, the
    /// selection and a search play no part.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidValue`] for a row past the active area; the library's result when a cell cannot be read.
    pub fn active_row(&self, y: u16) -> Result<GridRow, Error> {
        if y >= self.rows() {
            return Err(Error::InvalidValue);
        }
        let cols = self.cols();
        let mut row = GridRow {
            cells: Vec::with_capacity(usize::from(cols)),
            wrapped: false,
        };
        for x in 0..cols {
            let grid_ref = self.grid_ref(Point::new(PointTag::Active, x, u32::from(y)))?;
            if x == 0 {
                row.wrapped = row_flag(&grid_ref, ffi::GHOSTTY_ROW_DATA_WRAP)?;
            }
            row.cells.push(cell(&grid_ref)?);
        }
        Ok(row)
    }

    /// Whether the row of `point` soft-wraps: its text continues on the next row.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidValue`] for a point outside its space.
    pub fn row_wraps(&self, point: Point) -> Result<bool, Error> {
        row_flag(&self.grid_ref(point)?, ffi::GHOSTTY_ROW_DATA_WRAP)
    }
}

/// The row of `grid_ref` (just resolved, the terminal still borrowed).
fn row(grid_ref: &ffi::GhosttyGridRef) -> Result<ffi::GhosttyRow, Error> {
    let mut row: ffi::GhosttyRow = 0;
    // SAFETY: the reference was resolved under the caller's borrow of the terminal, with no mutation since; `row` is
    // a valid out-pointer.
    Error::check(unsafe { ffi::ghostty_grid_ref_row(grid_ref, &raw mut row) })?;
    Ok(row)
}

/// The flag `data` (one of the `bool` data) of the row of `grid_ref`.
fn row_flag(grid_ref: &ffi::GhosttyGridRef, data: ffi::GhosttyRowData) -> Result<bool, Error> {
    let mut flag = false;
    // SAFETY: `row` gives a row value; the callers pass data that write a `bool`.
    Error::check(unsafe { ffi::ghostty_row_get(row(grid_ref)?, data, (&raw mut flag).cast()) })?;
    Ok(flag)
}

fn mark(grid_ref: &ffi::GhosttyGridRef) -> Result<RowMark, Error> {
    let mut mark: ffi::GhosttyRowSemanticPrompt = ffi::GHOSTTY_ROW_SEMANTIC_NONE;
    // SAFETY: `row` gives a row value; `ROW_DATA_SEMANTIC_PROMPT` writes a `GhosttyRowSemanticPrompt`.
    Error::check(unsafe {
        ffi::ghostty_row_get(
            row(grid_ref)?,
            ffi::GHOSTTY_ROW_DATA_SEMANTIC_PROMPT,
            (&raw mut mark).cast(),
        )
    })?;
    Ok(match mark {
        ffi::GHOSTTY_ROW_SEMANTIC_PROMPT => RowMark::Prompt,
        ffi::GHOSTTY_ROW_SEMANTIC_PROMPT_CONTINUATION => RowMark::Continuation,
        _ => RowMark::None,
    })
}

/// The cell value at `grid_ref` (just resolved, the terminal still borrowed).
fn raw_cell(grid_ref: &ffi::GhosttyGridRef) -> Result<ffi::GhosttyCell, Error> {
    let mut raw: ffi::GhosttyCell = 0;
    // SAFETY: the reference was resolved under the caller's borrow of the terminal, with no mutation since; `raw` is
    // a valid out-pointer.
    Error::check(unsafe { ffi::ghostty_grid_ref_cell(grid_ref, &raw mut raw) })?;
    Ok(raw)
}

fn width(raw: ffi::GhosttyCell) -> Result<CellWidth, Error> {
    let mut wide: ffi::GhosttyCellWide = ffi::GHOSTTY_CELL_WIDE_NARROW;
    // SAFETY: `raw` is a cell value; `CELL_DATA_WIDE` writes a `GhosttyCellWide`.
    Error::check(unsafe { ffi::ghostty_cell_get(raw, ffi::GHOSTTY_CELL_DATA_WIDE, (&raw mut wide).cast()) })?;
    Ok(match wide {
        ffi::GHOSTTY_CELL_WIDE_WIDE => CellWidth::Wide,
        ffi::GHOSTTY_CELL_WIDE_SPACER_TAIL => CellWidth::SpacerTail,
        ffi::GHOSTTY_CELL_WIDE_SPACER_HEAD => CellWidth::SpacerHead,
        _ => CellWidth::Narrow,
    })
}

fn prompt_cell(grid_ref: &ffi::GhosttyGridRef) -> Result<PromptCell, Error> {
    let raw = raw_cell(grid_ref)?;
    let mut content: ffi::GhosttyCellSemanticContent = ffi::GHOSTTY_CELL_SEMANTIC_OUTPUT;
    // SAFETY: `raw` is a cell value; `CELL_DATA_SEMANTIC_CONTENT` writes a `GhosttyCellSemanticContent`.
    Error::check(unsafe {
        ffi::ghostty_cell_get(raw, ffi::GHOSTTY_CELL_DATA_SEMANTIC_CONTENT, (&raw mut content).cast())
    })?;
    Ok(PromptCell {
        input: content == ffi::GHOSTTY_CELL_SEMANTIC_INPUT,
        width: width(raw)?,
    })
}

/// The cell at `grid_ref` (just resolved, the terminal still borrowed).
fn cell(grid_ref: &ffi::GhosttyGridRef) -> Result<GridCell, Error> {
    let raw = raw_cell(grid_ref)?;
    let (mut styled, mut hyperlink) = (false, false);
    // SAFETY: `CELL_DATA_HAS_STYLING` and `CELL_DATA_HAS_HYPERLINK` each write a `bool`.
    Error::check(unsafe { ffi::ghostty_cell_get(raw, ffi::GHOSTTY_CELL_DATA_HAS_STYLING, (&raw mut styled).cast()) })?;
    // SAFETY: as above.
    Error::check(unsafe {
        ffi::ghostty_cell_get(raw, ffi::GHOSTTY_CELL_DATA_HAS_HYPERLINK, (&raw mut hyperlink).cast())
    })?;
    Ok(GridCell {
        text: graphemes(grid_ref)?,
        width: width(raw)?,
        style: if styled { style(grid_ref)? } else { Style::default() },
        hyperlink,
    })
}

/// The style of the cell at `grid_ref`.
fn style(grid_ref: &ffi::GhosttyGridRef) -> Result<Style, Error> {
    // SAFETY: an all-zero `GhosttyStyle` is a valid value (no colors, no flags).
    let mut raw: ffi::GhosttyStyle = unsafe { std::mem::zeroed() };
    // SAFETY: the reference is live (see `cell`); `raw` is an out-struct the call fills.
    Error::check(unsafe { ffi::ghostty_grid_ref_style(grid_ref, &raw mut raw) })?;
    Ok(Style::from_raw(&raw))
}

/// The grapheme cluster of the cell at `grid_ref`, as UTF-8.
fn graphemes(grid_ref: &ffi::GhosttyGridRef) -> Result<String, Error> {
    let mut stack = [0_u32; 8];
    let mut len = 0;
    // SAFETY: the reference is live (see `cell`); the call writes at most `stack.len()` codepoints and sets `len`, or
    // sets `len` to the count it needs and writes nothing.
    let result = unsafe { ffi::ghostty_grid_ref_graphemes(grid_ref, stack.as_mut_ptr(), stack.len(), &raw mut len) };
    let codepoints = if result == ffi::GHOSTTY_OUT_OF_SPACE {
        let mut heap = vec![0_u32; len];
        // SAFETY: as above, with a heap buffer of the size the library asked for.
        Error::check(unsafe {
            ffi::ghostty_grid_ref_graphemes(grid_ref, heap.as_mut_ptr(), heap.len(), &raw mut len)
        })?;
        heap.truncate(len);
        heap
    } else {
        Error::check(result)?;
        stack[..len.min(stack.len())].to_vec()
    };
    Ok(codepoints.into_iter().filter_map(char::from_u32).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Scroll, StyleFlags};

    fn text(row: &GridRow) -> String {
        row.cells
            .iter()
            .map(|cell| if cell.text.is_empty() { " " } else { cell.text.as_str() })
            .collect::<String>()
            .trim_end()
            .to_owned()
    }

    #[test]
    fn a_row_wraps_when_its_text_continues_on_the_next_row() {
        let mut terminal = Terminal::new(4, 2).unwrap();
        terminal.vt_write(b"abcdefghi\r\nfull\r\nend");
        let wraps = |row| terminal.row_wraps(Point::new(PointTag::Screen, 0, row));
        assert_eq!(
            (0..5).map(|row| wraps(row).unwrap()).collect::<Vec<_>>(),
            [true, true, false, false, false]
        );
        assert!(wraps(5).is_err());
    }

    #[test]
    fn the_active_area_is_read_whatever_the_viewport_shows() {
        let mut terminal = Terminal::new(10, 3).unwrap();
        terminal.vt_write(
            b"old 1\r\nold 2\r\nold 3\r\nold 4\r\nnew \x1b[2mfaint\x1b[0m\r\n\x1b[8mhid\x1b[0m e\xcc\x81 \xe4\xb8\xad",
        );
        let rows = |terminal: &Terminal| (0..3).map(|y| terminal.active_row(y).unwrap()).collect::<Vec<_>>();
        let live = rows(&terminal);
        assert_eq!(
            live.iter().map(text).collect::<Vec<_>>(),
            ["old 4", "new faint", "hid e\u{301} \u{4e2d}"]
        );
        let faint = &live[1].cells[4];
        assert_eq!(faint.text, "f");
        assert!(faint.style.flags.contains(StyleFlags::FAINT));
        assert!(live[2].cells[0].style.flags.contains(StyleFlags::INVISIBLE));
        assert!(
            live[1].cells[0].style.flags.is_empty(),
            "an unstyled cell reads the default style"
        );
        assert_eq!(live[2].cells[4].text, "e\u{301}", "the whole grapheme cluster");
        assert_eq!(
            (live[2].cells[6].width, live[2].cells[7].width),
            (CellWidth::Wide, CellWidth::SpacerTail)
        );

        // scrolled back to the top, and with everything selected: the same rows
        terminal.scroll_viewport(Scroll::Top);
        assert!(!terminal.viewport_at_bottom());
        assert_eq!(rows(&terminal), live);
        assert!(terminal.select_all().unwrap());
        assert_eq!(rows(&terminal), live);
        assert_eq!(terminal.active_row(3), Err(Error::InvalidValue));
    }

    #[test]
    fn a_soft_wrapped_row_says_so() {
        let mut terminal = Terminal::new(4, 3).unwrap();
        terminal.vt_write(b"abcdef\r\nxy");
        let (first, second) = (terminal.active_row(0).unwrap(), terminal.active_row(1).unwrap());
        assert!(first.wrapped && !second.wrapped);
        assert_eq!((text(&first), text(&second)), ("abcd".to_owned(), "ef".to_owned()));
    }

    #[test]
    fn a_prompts_rows_tell_their_marks_wraps_and_input() {
        let mut terminal = Terminal::new(4, 3).unwrap();
        terminal.vt_write("old\r\nout\r\n\x1b]133;A\x07$ \x1b]133;B\x07a中b".as_bytes());
        // the scrollback's row, then the prompt with its spacer, then the rest of its input
        assert_eq!(terminal.row_mark(0), Ok(RowMark::None));
        let (prompt, rest) = (terminal.prompt_row(2).unwrap(), terminal.prompt_row(3).unwrap());
        assert_eq!(
            (prompt.mark, prompt.wrapped, prompt.continues),
            (RowMark::Prompt, true, false)
        );
        assert_eq!(
            (rest.mark, rest.wrapped, rest.continues),
            (RowMark::Continuation, false, true)
        );
        let cells = |row: &PromptRow| {
            row.cells
                .iter()
                .map(|cell| (cell.input, cell.width))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            cells(&prompt),
            [
                (false, CellWidth::Narrow),
                (false, CellWidth::Narrow),
                (true, CellWidth::Narrow),
                (true, CellWidth::SpacerHead)
            ]
        );
        assert_eq!(
            cells(&rest),
            [
                (true, CellWidth::Wide),
                (true, CellWidth::SpacerTail),
                (true, CellWidth::Narrow),
                (false, CellWidth::Narrow)
            ]
        );
        assert_eq!(terminal.prompt_row(4), Err(Error::InvalidValue));
    }

    #[test]
    fn a_reference_to_no_cell_reads_as_an_error() {
        let nowhere = crate::selection::empty_ref();
        assert_eq!(mark(&nowhere), Err(Error::InvalidValue));
        assert_eq!(row_flag(&nowhere, ffi::GHOSTTY_ROW_DATA_WRAP), Err(Error::InvalidValue));
        assert_eq!(prompt_cell(&nowhere), Err(Error::InvalidValue));
        assert_eq!(cell(&nowhere), Err(Error::InvalidValue));
        assert_eq!(style(&nowhere), Err(Error::InvalidValue));
        assert_eq!(graphemes(&nowhere), Err(Error::InvalidValue));
    }

    #[test]
    fn long_clusters_and_wide_wrap_spacers_are_read_by_point() {
        let cluster = format!("e{}", "\u{301}".repeat(24));
        let mut terminal = Terminal::new(4, 3).unwrap();
        terminal.vt_write(cluster.as_bytes());
        terminal.vt_write("ab中".as_bytes());
        let first = terminal.active_row(0).unwrap();
        assert_eq!(first.cells[0].text, cluster);
        assert_eq!(first.cells[3].width, CellWidth::SpacerHead);
        assert!(first.wrapped);
        let next = terminal.active_row(1).unwrap();
        assert_eq!(next.cells[0].text, "中");
        assert_eq!(next.cells[0].width, CellWidth::Wide);
        assert_eq!(next.cells[1].width, CellWidth::SpacerTail);
        assert!(next.cells[1].text.is_empty());
    }
}
