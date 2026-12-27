//! A pane's text in the window's accessibility tree: one text run for each row under the terminal's node, the caret and
//! the selection. AccessKit gives them to AT-SPI, UI Automation and `NSAccessibility`, and finds from them what changed,
//! where a character is on the screen and which one is at a point.
//!
//! The words are Ghostty's (`contentsAt` in `src/a11y/offsets.zig`, MIT): a word has the blanks after it and never
//! crosses a row, and the blanks at the start of a row are a word of their own.

use std::cell::Cell;

use gpui_kit::A11ySubtreeBuilder;
use gpui_kit::accesskit::{self, Node, NodeId, Rect, Role, TextDirection, TextSelection};
use ngterm_term::{AccessibleRow, AccessibleText, TextPosition};

/// AccessKit counts the characters of a run in a byte, so a longer row is several runs of one line.
const RUN_CHARACTERS: usize = 255;

/// The text of a drawn frame and where its cells are (window coordinates in device pixels).
pub(super) struct TextTree {
    pub(super) text: AccessibleText,
    pub(super) origin: (f64, f64),
    pub(super) cell: (f64, f64),
}

/// What a person moves over as one character: a cell's grapheme cluster, or the line break.
struct Character {
    /// The index of its first `char` in the row.
    first: usize,
    bytes: u8,
    column: usize,
    columns: u8,
    starts_word: bool,
}

/// Moves the text of the frame that was drawn last to the terminal's node.
pub(super) fn add_drawn(drawn: &Cell<Option<TextTree>>, builder: &mut A11ySubtreeBuilder<'_>) {
    if let Some(tree) = drawn.take() {
        tree.add_to(builder);
    }
}

impl TextTree {
    /// Adds the runs below the node that is being built, and the caret or the selection to that node.
    pub(super) fn add_to(&self, builder: &mut A11ySubtreeBuilder<'_>) {
        let (runs, selection) = self.nodes(|row, run| builder.synthetic_node_id((row, run)));
        for (id, node) in runs {
            builder.push_child(id, node);
        }
        if let Some(selection) = selection {
            builder.parent_node().set_text_selection(selection);
        }
    }

    fn nodes(&self, id: impl Fn(usize, usize) -> NodeId) -> (Vec<(NodeId, Node)>, Option<TextSelection>) {
        let last = self.text.rows.len().saturating_sub(1);
        let rows: Vec<Vec<Character>> = self
            .text
            .rows
            .iter()
            .enumerate()
            .map(|(index, row)| characters(row, index < last))
            .collect();
        let mut nodes = Vec::with_capacity(rows.len());
        for (index, (row, characters)) in self.text.rows.iter().zip(&rows).enumerate() {
            let mut text = row.text().to_owned();
            if index < last {
                text.push('\n');
            }
            self.push_runs(index, &text, characters, &id, &mut nodes);
        }
        let place = |position: TextPosition| {
            let characters = rows.get(position.row)?;
            let index = characters.partition_point(|character| character.first < position.character);
            let run = (index / RUN_CHARACTERS).min(run_count(characters) - 1);
            Some(accesskit::TextPosition {
                node: id(position.row, run),
                character_index: index - run * RUN_CHARACTERS,
            })
        };
        let (anchor, focus) = self.text.selection.unwrap_or((self.text.caret, self.text.caret));
        let selection = place(anchor)
            .zip(place(focus))
            .map(|(anchor, focus)| TextSelection { anchor, focus });
        (nodes, selection)
    }

    fn push_runs(
        &self,
        row: usize,
        text: &str,
        characters: &[Character],
        id: &impl Fn(usize, usize) -> NodeId,
        nodes: &mut Vec<(NodeId, Node)>,
    ) {
        let count = run_count(characters);
        let mut rest = text;
        for run in 0..count {
            let start = run * RUN_CHARACTERS;
            let characters = &characters[start..characters.len().min(start + RUN_CHARACTERS)];
            let bytes = characters.iter().map(|character| usize::from(character.bytes)).sum();
            let (value, after) = rest.split_at(bytes);
            rest = after;
            let mut node = self.run(row, value, characters);
            if run > 0 {
                node.set_previous_on_line(id(row, run - 1));
            }
            if run + 1 < count {
                node.set_next_on_line(id(row, run + 1));
            }
            nodes.push((id(row, run), node));
        }
    }

    fn run(&self, row: usize, value: &str, characters: &[Character]) -> Node {
        let (width, height) = self.cell;
        let first = characters.first().map_or(0, |character| character.column);
        let end = characters
            .last()
            .map_or(0, |character| character.column + usize::from(character.columns));
        let left = |column: usize| self.origin.0 + columns(column) * width;
        let top = self.origin.1 + columns(row) * height;
        let mut node = Node::new(Role::TextRun);
        node.set_value(value);
        node.set_text_direction(TextDirection::LeftToRight);
        node.set_bounds(Rect {
            x0: left(first),
            y0: top,
            x1: left(end),
            y1: top + height,
        });
        node.set_character_lengths(characters.iter().map(|character| character.bytes).collect::<Vec<_>>());
        node.set_character_positions(
            characters
                .iter()
                .map(|character| pixels(columns(character.column - first) * width))
                .collect::<Vec<_>>(),
        );
        node.set_character_widths(
            characters
                .iter()
                .map(|character| pixels(f64::from(character.columns) * width))
                .collect::<Vec<_>>(),
        );
        node.set_word_starts(
            (0..=u8::MAX)
                .zip(characters)
                .filter(|(_, character)| character.starts_word)
                .map(|(index, _)| index)
                .collect::<Vec<_>>(),
        );
        node
    }
}

fn run_count(characters: &[Character]) -> usize {
    characters.len().div_ceil(RUN_CHARACTERS).max(1)
}

fn characters(row: &AccessibleRow, line_break: bool) -> Vec<Character> {
    let mut built: Vec<Character> = Vec::with_capacity(row.len() + 1);
    let mut column = 0;
    let mut after_blank = true;
    let line_break = line_break.then_some(('\n', 0));
    for (first, (character, columns)) in row.characters().chain(line_break).enumerate() {
        #[expect(clippy::cast_possible_truncation, reason = "a char has at most 4 bytes")]
        let bytes = character.len_utf8() as u8;
        if columns == 0
            && character != '\n'
            && let Some(base) = built.last_mut()
            && let Some(joined) = base.bytes.checked_add(bytes)
        {
            base.bytes = joined;
            continue;
        }
        let blank = character == ' ';
        built.push(Character {
            first,
            bytes,
            column,
            columns,
            starts_word: first == 0 || (after_blank && !blank && character != '\n'),
        });
        after_blank = blank;
        column += usize::from(columns);
    }
    built
}

#[expect(clippy::cast_precision_loss, reason = "a grid has far fewer than 2^52 cells")]
fn columns(count: usize) -> f64 {
    count as f64
}

#[expect(clippy::cast_possible_truncation, reason = "pixel lengths fit an f32")]
fn pixels(length: f64) -> f32 {
    length as f32
}

#[cfg(test)]
#[path = "accessible_tests.rs"]
mod tests;
