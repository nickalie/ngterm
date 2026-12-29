//! The terminal's text runs as a platform adapter reads them: through AccessKit's consumer tree, which the adapters of
//! all three systems use. The panes are streams, with no program, so the tests run on each of them.

use accesskit_consumer::{Node as Read, Tree};
use gpui_kit::accesskit::{Point, TreeId, TreeUpdate};
use ngterm_term::{GridPoint, GridSize, Pane, PaneConfig};

use super::*;

const TERMINAL: NodeId = NodeId(1);
const ORIGIN: (f64, f64) = (20.0, 40.0);
const CELL: (f64, f64) = (10.0, 21.0);

/// The accessibility tree of a terminal of `cols` by `rows` that got `output`.
fn tree(cols: u16, rows: u16, output: &str, select: impl FnOnce(&Pane)) -> Tree {
    let (pane, feed, _out) = Pane::stream(&PaneConfig::new(GridSize {
        cols,
        rows,
        cell_width: 10,
        cell_height: 21,
    }))
    .expect("the pane starts");
    assert!(feed.deliver(output.as_bytes()));
    while !pane.io_idle() {
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    select(&pane);
    tree_of(pane.accessible_text(&pane.frame().frame))
}

fn tree_of(text: AccessibleText) -> Tree {
    let shown = TextTree {
        text,
        origin: ORIGIN,
        cell: CELL,
    };
    let id = |row: usize, run: usize| NodeId(2 + (row * 1000 + run) as u64);
    let (mut nodes, selection) = shown.nodes(id);
    let mut terminal = Node::new(Role::MultilineTextInput);
    terminal.set_children(nodes.iter().map(|(id, _)| *id).collect::<Vec<_>>());
    if let Some(selection) = selection {
        terminal.set_text_selection(selection);
    }
    nodes.push((TERMINAL, terminal));
    let update = TreeUpdate {
        nodes,
        tree: Some(accesskit::Tree::new(TERMINAL)),
        tree_id: TreeId::ROOT,
        focus: TERMINAL,
    };
    Tree::new(update, true)
}

fn text(terminal: &Read<'_>) -> String {
    terminal.document_range().text()
}

/// The caret as AT-SPI counts it: in code points from the start of the text.
fn caret(terminal: &Read<'_>) -> usize {
    terminal
        .text_selection_focus()
        .expect("the terminal has a caret")
        .to_global_usv_index()
}

fn selected(terminal: &Read<'_>) -> String {
    terminal.text_selection().expect("the terminal has a caret").text()
}

/// The words from the start of the text on.
fn words(terminal: &Read<'_>) -> Vec<String> {
    let mut words = Vec::new();
    let mut at = terminal.document_start();
    while !at.is_document_end() {
        let next = at.forward_to_word_start();
        let mut word = at.to_degenerate_range();
        word.set_end(next);
        words.push(word.text());
        at = next;
    }
    words
}

#[test]
fn a_reader_gets_the_rows_as_lines_and_the_caret() {
    let tree = tree(10, 4, "one\r\n日本 x\r\n", |_| ());
    let terminal = tree.state().root();
    assert!(terminal.supports_text_ranges());
    assert_eq!(text(&terminal), "one\n日本 x\n\n");
    assert_eq!(caret(&terminal), 9);
    assert_eq!(selected(&terminal), "");
    let line = |index| terminal.line_range_from_index(index).map(|line| line.text());
    assert_eq!(line(1).as_deref(), Some("日本 x\n"));
}

#[test]
fn the_caret_at_the_end_of_a_row_is_before_its_line_break() {
    let tree = tree(10, 2, "ab\r\ncd\x1b[1;6H", |_| ());
    assert_eq!(caret(&tree.state().root()), 2);
}

#[test]
fn the_selected_cells_are_the_selected_text() {
    let tree = tree(10, 2, "one two\r\nthree", |pane| {
        assert!(pane.select_all().unwrap());
    });
    assert_eq!(selected(&tree.state().root()), "one two\nthree");
}

#[test]
fn the_caret_is_at_the_end_of_the_selection_that_the_user_moves() {
    let select = |from: (u16, u32), to: (u16, u32), block| {
        tree(10, 2, "one two\r\nthree", |pane| {
            pane.select(
                GridPoint::viewport(from.0, from.1),
                GridPoint::viewport(to.0, to.1),
                block,
            )
            .unwrap();
        })
    };
    for (from, to, block, at, text) in [
        ((4, 0), (2, 1), false, 11, "two\nthr"),
        ((2, 1), (4, 0), false, 4, "two\nthr"),
        ((6, 0), (4, 0), false, 4, "two"),
        ((4, 1), (2, 0), true, 2, "e two\nthree"),
    ] {
        let tree = select(from, to, block);
        let terminal = tree.state().root();
        assert_eq!(caret(&terminal), at, "{from:?} to {to:?}");
        assert_eq!(selected(&terminal), text, "{from:?} to {to:?}");
    }
}

#[test]
fn a_character_has_the_bounds_of_its_cells() {
    let tree = tree(10, 2, "\r\na日e\u{301}x", |_| ());
    let terminal = tree.state().root();
    // the text is "\na日é…": a, 日, e with its accent, x
    for (from, to, first, end) in [(1, 2, 0., 1.), (2, 3, 1., 3.), (3, 5, 3., 4.), (5, 6, 4., 5.)] {
        let mut range = terminal
            .text_position_from_global_usv_index(from)
            .unwrap()
            .to_degenerate_range();
        range.set_end(terminal.text_position_from_global_usv_index(to).unwrap());
        let bounds = range.bounding_boxes();
        assert_eq!(
            bounds,
            [Rect {
                x0: ORIGIN.0 + first * CELL.0,
                y0: ORIGIN.1 + CELL.1,
                x1: ORIGIN.0 + end * CELL.0,
                y1: ORIGIN.1 + 2. * CELL.1,
            }],
            "{from}..{to}"
        );
    }
}

/// `offsetAtGrid` and `pointToGrid` of Ghostty's `offsets.zig`: each point gives a character, the nearest one outside
/// the text.
#[test]
fn a_point_gives_the_character_under_it() {
    let tree = tree(10, 3, "ab\r\nc日", |_| ());
    let terminal = tree.state().root();
    let at = |column: f64, row: f64| {
        terminal
            .text_position_at_point(Point::new(ORIGIN.0 + column * CELL.0, ORIGIN.1 + row * CELL.1))
            .to_global_usv_index()
    };
    assert_eq!(at(1.5, 0.5), 1);
    assert_eq!(at(1.5, 1.5), 4, "the first column of the wide character");
    assert_eq!(at(2.5, 1.5), 4, "its second column");
    assert_eq!(at(-5., -5.), 0);
    assert_eq!(at(99., 99.), 6);
}

#[test]
fn a_word_has_the_blanks_after_it_and_stays_in_its_row() {
    let tree = tree(20, 3, "ls  -la\r\n  foo bar", |_| ());
    assert_eq!(
        words(&tree.state().root()),
        ["ls  ", "-la\n", "  ", "foo ", "bar\n"],
        "as Ghostty's word granularity"
    );
}

#[test]
fn a_row_longer_than_a_run_is_still_one_line() {
    let long = "abcd ".repeat(120);
    let tree = tree(700, 2, &format!("{long}\r\nend\x1b[1;301H"), |_| ());
    let terminal = tree.state().root();
    assert_eq!(text(&terminal), format!("{long}\nend"));
    assert_eq!(
        terminal.line_range_from_index(1).map(|line| line.text()).as_deref(),
        Some("end")
    );
    assert_eq!(caret(&terminal), 300);
    let words = words(&terminal);
    assert_eq!(words.len(), 121);
    assert!(words[..119].iter().all(|word| word == "abcd "), "{words:?}");
    for index in [254, 255, 256, 599] {
        let position = terminal.text_position_from_global_usv_index(index).unwrap();
        assert_eq!(position.to_global_usv_index(), index);
    }
}

#[test]
fn a_full_last_run_holds_the_caret_at_its_end() {
    let row = "x".repeat(RUN_CHARACTERS);
    let tree = tree(300, 1, &row, |_| ());
    assert_eq!(caret(&tree.state().root()), RUN_CHARACTERS);
}

#[test]
fn a_cluster_longer_than_a_byte_counts_keeps_all_its_marks() {
    // the terminal keeps 64 marks, here of 4 bytes each
    let cluster = format!("\u{1d41e}{}x", "\u{1e8d0}".repeat(64));
    let tree = tree(10, 1, &cluster, |_| ());
    let terminal = tree.state().root();
    let read = text(&terminal);
    assert!(read.len() > 256, "the terminal kept {} bytes", read.len());
    assert_eq!(read, cluster);
    assert_eq!(caret(&terminal), read.chars().count());
}
