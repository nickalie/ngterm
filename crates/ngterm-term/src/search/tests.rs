use std::sync::Arc;

use super::*;
use crate::{GridSize, PaneConfig};

/// A pane that shows `screen` and searches for `needle`, with no worker: the test makes each pass.
fn searching(screen: &str, needle: &str) -> Pane {
    let (pane, _, _) = Pane::stream(&PaneConfig {
        wake: Some(Arc::new(|| {})),
        ..PaneConfig::new(GridSize {
            cols: 20,
            rows: 4,
            cell_width: 8,
            cell_height: 16,
        })
    })
    .unwrap();
    lock(&pane.shared().search).running = true;
    print(&pane, screen);
    assert!(pane.search(needle));
    pane
}

/// Output that reaches the terminal without the wake of the thread that reads it.
fn print(pane: &Pane, output: &str) {
    lock(&pane.shared().vt).terminal.vt_write(output.as_bytes());
}

/// How often `passes` passes of the worker wake a frontend that looks after each of them.
fn wakes(pane: &Pane, passes: usize) -> u64 {
    let _ = pane.take_events();
    let before = pane.stats().wakes;
    for _ in 0..passes {
        assert!(pass(pane.shared()).is_some());
        let _ = pane.take_events();
    }
    pane.stats().wakes - before
}

#[test]
fn a_search_with_nothing_new_wakes_nobody() {
    for (needle, total) in [("match", 2), ("absent", 0)] {
        let pane = searching("match one\r\nmatch two", needle);
        assert!(wakes(&pane, 3) > 0, "{needle}: the first results");
        assert_eq!(pane.search_state().total, Some(total));
        assert_eq!(wakes(&pane, 10), 0, "{needle}: the same results");
        print(&pane, "\x1b[4;1Hother");
        assert_eq!(wakes(&pane, 10), 0, "{needle}: output that changes no result");
    }
}

#[test]
fn a_search_wakes_for_a_new_count_and_for_matches_that_moved() {
    let pane = searching("match one\r\nmatch two", "match");
    wakes(&pane, 3);
    print(&pane, "\r\nmatch three");
    assert!(wakes(&pane, 3) > 0);
    let found = pane.search_state();
    assert_eq!((found.total, found.highlights.len()), (Some(3), 3));
    // the screen scrolls by one row: the same three matches, two of them on the viewport
    print(&pane, "\r\n\r\n");
    assert!(wakes(&pane, 3) > 0);
    let moved = pane.search_state();
    assert_eq!((moved.total, moved.highlights.len()), (Some(3), 2));
    assert_eq!(wakes(&pane, 10), 0);
}
