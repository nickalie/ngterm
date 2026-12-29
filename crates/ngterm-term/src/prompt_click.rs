//! A click at a shell prompt moves the shell's cursor there (`cursor-click-to-move`): Ghostty's
//! `Surface.maybePromptClick` and `Screen.promptClickMove` at `LIBGHOSTTY_VT_REV`, over the marks of the rows and the
//! state that [`vt::PromptTracker`] reads from the stream.

use ngterm_ghostty_vt::{self as vt, CellWidth, PromptCell, PromptClick, PromptRow, PromptTracker, RowMark};

use crate::PaneError;
use crate::pane::{Pane, lock};

/// A cell of the screen, the scrollback included. The order is the reading order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Place {
    row: u32,
    col: u16,
}

/// The arrow keys that move the shell's cursor.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Move {
    left: usize,
    right: usize,
}

impl Move {
    fn keys(self, application: bool) -> Vec<u8> {
        let [left, right] = if application {
            [b"\x1bOD", b"\x1bOC"]
        } else {
            [b"\x1b[D", b"\x1b[C"]
        };
        [left.repeat(self.left), right.repeat(self.right)].concat()
    }
}

impl Pane {
    /// The left button went up at a surface position: if that was a plain click at the prompt of a shell that takes
    /// clicks, move the shell's cursor there. Whether the click was used up, also when the cursor is there already.
    ///
    /// A drag, a click that selected something and a press that the program got are no plain click.
    ///
    /// # Errors
    ///
    /// [`PaneError::Terminal`] when a row cannot be read; [`PaneError::Backpressure`] or [`PaneError::Closed`] from the
    /// input queue.
    pub fn prompt_click(&self, x: f32, y: f32) -> Result<bool, PaneError> {
        let vt = lock(&self.shared().vt);
        let clicked = vt
            .gesture
            .as_ref()
            .map(|gesture| gesture.state(&vt.terminal))
            .is_some_and(|gesture| gesture.click_count > 0 && !gesture.dragged);
        if !clicked || vt.terminal.selection(vt::PointTag::Screen).is_some() {
            return Ok(false);
        }
        let Some(bytes) = click(&vt.terminal, &vt.prompt, vt.cell_at(x, y)).map_err(PaneError::terminal)? else {
            return Ok(false);
        };
        self.queue(&bytes)?;
        Ok(true)
    }
}

/// What a click on the viewport cell (`col`, `row`) sends; `None` when it is not for the prompt.
fn click(
    terminal: &vt::Terminal,
    tracker: &PromptTracker,
    (col, row): (u16, u32),
) -> Result<Option<Vec<u8>>, vt::Error> {
    if !terminal.cursor_at_prompt() {
        return Ok(None);
    }
    let at = Place {
        row: terminal.viewport_top() + row,
        col,
    };
    // a click below the prompt counts: the shell itself knows where its text ends
    let Some(prompt) = first_prompt_row(terminal, cursor(terminal).row)?.filter(|prompt| at.row >= *prompt) else {
        return Ok(None);
    };
    let press = |row: u32| format!("\x1b[<0;{};{row}M", u32::from(col) + 1).into_bytes();
    Ok(match tracker.click() {
        PromptClick::None => None,
        PromptClick::Absolute => Some(press(row + 1)),
        PromptClick::Relative => Some(press(at.row - prompt + 1)),
        PromptClick::Arrows => Some(arrows(terminal, tracker, at)?.keys(terminal.mode(vt::Mode::dec(1)))),
    })
}

fn cursor(terminal: &vt::Terminal) -> Place {
    let (col, row) = terminal.cursor();
    let active_top = terminal.total_rows().saturating_sub(usize::from(terminal.rows()));
    Place {
        row: u32::try_from(active_top)
            .unwrap_or(u32::MAX)
            .saturating_add(u32::from(row)),
        col,
    }
}

/// The first row of the last prompt that starts at `row` or above it (`PromptIterator.nextLeftUp`). When the scrollback
/// lost the start of the prompt, that is the row below the last one of no prompt, or the first continuation from `row`
/// up when there is no such row.
fn first_prompt_row(terminal: &vt::Terminal, row: u32) -> Result<Option<u32>, vt::Error> {
    let mut continuation = None;
    for row in (0..=row).rev() {
        match terminal.row_mark(row)? {
            RowMark::Prompt => return Ok(Some(row)),
            RowMark::Continuation => continuation = continuation.or(Some(row)),
            RowMark::None if continuation.is_some() => return Ok(Some(row + 1)),
            RowMark::None => {}
        }
    }
    Ok(continuation)
}

/// The arrow keys from the cursor to `at` (`Screen.promptClickMove`): none when the cursor is not in the input.
fn arrows(terminal: &vt::Terminal, tracker: &PromptTracker, at: Place) -> Result<Move, vt::Error> {
    let cursor = cursor(terminal);
    let on_input = input_at(&terminal.prompt_row(cursor.row)?, cursor.col);
    let at = target(terminal, at)?;
    if !(tracker.input() || on_input) || at == cursor {
        return Ok(Move::default());
    }
    Ok(if cursor < at {
        Move {
            left: 0,
            right: keys_right(terminal, cursor, at, on_input)?,
        }
    } else {
        Move {
            left: keys_left(terminal, cursor, at)?,
            right: 0,
        }
    })
}

fn input_at(row: &PromptRow, col: u16) -> bool {
    row.cells.get(usize::from(col)).is_some_and(|cell| cell.input)
}

/// The cell that a click on `at` means: the right half of a wide character, and the spacer that ends a row before one,
/// stand for that character.
fn target(terminal: &vt::Terminal, at: Place) -> Result<Place, vt::Error> {
    let width = terminal
        .prompt_row(at.row)?
        .cells
        .get(usize::from(at.col))
        .map(|cell| cell.width);
    Ok(match width {
        Some(CellWidth::SpacerTail) => Place {
            col: at.col.saturating_sub(1),
            ..at
        },
        Some(CellWidth::SpacerHead) if terminal.row_mark(at.row + 1).is_ok() => Place {
            row: at.row + 1,
            col: 0,
        },
        _ => at,
    })
}

/// Whether an arrow key stops at `cell`; a wide character takes one, for its left half.
fn stops(cell: PromptCell) -> bool {
    cell.input && matches!(cell.width, CellWidth::Narrow | CellWidth::Wide)
}

/// The places of `row` where an arrow key stops, left to right.
fn stops_of(row: u32, cells: &[PromptCell]) -> impl DoubleEndedIterator<Item = Place> {
    (0..=u16::MAX)
        .zip(cells)
        .filter(|(_, cell)| stops(**cell))
        .map(move |(col, _)| Place { row, col })
}

/// The keys from `cursor` right to `at`, or to the end of the text when it ends before `at`. `on_input`: the cursor is
/// on a character, thus one more key takes it past the last one.
fn keys_right(terminal: &vt::Terminal, cursor: Place, at: Place, on_input: bool) -> Result<usize, vt::Error> {
    let mut keys = 0;
    for row in cursor.row..=at.row {
        let line = terminal.prompt_row(row)?;
        if row != cursor.row && line.mark != RowMark::Continuation {
            break;
        }
        for stop in stops_of(row, &line.cells).filter(|stop| *stop > cursor) {
            keys += 1;
            if stop == at {
                return Ok(keys);
            }
        }
        if !line.wrapped {
            return Ok(keys + usize::from(on_input));
        }
    }
    Ok(keys)
}

/// The keys from `cursor` left to `at`, or to the start of the text when it starts after `at`.
fn keys_left(terminal: &vt::Terminal, cursor: Place, at: Place) -> Result<usize, vt::Error> {
    let mut keys = 0;
    for row in (at.row..=cursor.row).rev() {
        let line = terminal.prompt_row(row)?;
        for stop in stops_of(row, &line.cells).filter(|stop| *stop < cursor).rev() {
            keys += 1;
            if stop == at {
                return Ok(keys);
            }
        }
        if !line.continues {
            break;
        }
    }
    Ok(keys)
}

#[cfg(test)]
mod tests;
