#![cfg(feature = "local")]
//! The terminal-scoped binding actions over a real PTY: `clear_screen` (off and at a prompt, the alternate screen),
//! `reset`, `adjust_selection`, `scroll_to_selection`, `scroll_to_row` and the formatter's regions and formats.
//!
//! Unix only: the children are POSIX shell scripts whose output the tests pin byte for byte, which Windows'
//! pseudoconsole re-renders; `platform.rs` runs a pane's launch, echo, resize, exit, selection and search there.
#![cfg(unix)]

#[expect(dead_code, reason = "some helpers serve the other test files")]
mod support;

use ngterm_term::{
    CodepointMap, FormatRegion, GridPoint, PaneConfig, Replacement, Rgb, Scroll, SelectionAdjust, SelectionText,
    TextFormat, TextRegion,
};
use support::{SIZE, spawn, spawn_with, wait_file_containing, wait_frame, wait_text};

#[test]
fn clear_screen_off_a_prompt_drops_the_rows_above_and_the_scrollback() {
    let fixture = spawn("seq 1 40; printf 'last'; exec sleep 5").unwrap();
    wait_text(&fixture.pane, "last");
    assert!(
        fixture
            .pane
            .format(FormatRegion::History, TextFormat::Plain, true)
            .is_some()
    );
    assert!(fixture.pane.clear_screen());
    let frame = wait_frame(&fixture.pane, |frame| frame.lines()[0] == "last");
    assert!(frame.lines()[1..].iter().all(String::is_empty), "{:?}", frame.lines());
    // the cursor followed its row to the top, its column kept
    let cursor = frame.cursor.position.unwrap();
    assert_eq!((cursor.row, cursor.column), (0, 4));
    assert_eq!(
        fixture.pane.format(FormatRegion::History, TextFormat::Plain, true),
        None,
        "no scrollback"
    );
    // the program's output goes on where the cursor is
    let text = fixture.pane.read_text(ngterm_term::TextRegion::All).unwrap();
    assert!(text.starts_with("last"), "{text:?}");
}

#[test]
fn clear_screen_at_a_prompt_erases_everything_and_asks_the_shell_to_repaint() {
    // a shell-like program: a marked prompt, then it reads one byte raw and records it
    let fixture = spawn(
        "stty raw -echo; printf 'old output\\r\\n\\033]133;A\\007$ '; head -c1 | od -An -c > \"$DIR/got\"; exec sleep 5",
    )
    .unwrap();
    wait_text(&fixture.pane, "$");
    assert!(fixture.pane.clear_screen());
    wait_frame(&fixture.pane, |frame| frame.lines().iter().all(String::is_empty));
    let got = wait_file_containing(&fixture.path("got"), b"\\f");
    assert!(
        String::from_utf8_lossy(&got).contains("\\f"),
        "the shell got a form feed"
    );
}

#[test]
fn clear_screen_at_a_prompt_leaves_no_row_of_the_old_screen_in_the_history() {
    // a shell-like program: it answers the form feed as readline does, with a clear and its prompt
    let fixture = spawn(
        "stty raw -echo; seq -f '%g\r' 1 40; printf '\\033]133;A\\007$ '; head -c1 > /dev/null; \
         printf '\\033[H\\033[2J\\033]133;A\\007again$ '; exec sleep 5",
    )
    .unwrap();
    wait_frame(&fixture.pane, |frame| frame.lines().iter().any(|line| line == "$"));
    let history = || fixture.pane.format(FormatRegion::History, TextFormat::Plain, true);
    assert!(history().is_some());
    assert!(fixture.pane.clear_screen());
    let frame = wait_frame(&fixture.pane, |frame| frame.lines()[0] == "again$");
    assert!(frame.lines()[1..].iter().all(String::is_empty), "{:?}", frame.lines());
    assert_eq!(history(), None);
}

#[test]
fn clear_screen_does_nothing_on_the_alternate_screen() {
    let fixture = spawn("printf '\\033[?1049hfull screen'; exec sleep 5").unwrap();
    wait_text(&fixture.pane, "full screen");
    assert!(!fixture.pane.clear_screen(), "not performed, so the key goes through");
    assert_eq!(
        fixture.pane.format(FormatRegion::History, TextFormat::Plain, true),
        None
    );
    wait_text(&fixture.pane, "full screen");
}

#[test]
fn reset_clears_the_terminal() {
    let fixture = spawn("printf '\\033[31mred\\033[?25l'; exec sleep 5").unwrap();
    wait_frame(&fixture.pane, |frame| !frame.cursor.visible);
    fixture.pane.reset();
    let frame = wait_frame(&fixture.pane, |frame| frame.cursor.visible);
    assert!(frame.lines().iter().all(String::is_empty));
}

#[test]
fn the_selection_adjusts_and_scrolls_into_view() {
    let fixture = spawn("seq 1 100; exec sleep 5").unwrap();
    wait_text(&fixture.pane, "100");
    assert!(!fixture.pane.adjust_selection(SelectionAdjust::Right), "no selection");
    assert!(!fixture.pane.scroll_to_selection());
    // the line "6" is screen row 5
    fixture
        .pane
        .select(GridPoint::screen(0, 5), GridPoint::screen(0, 5), false)
        .unwrap();
    assert!(fixture.pane.adjust_selection(SelectionAdjust::Right));
    let selection = fixture.pane.selection().unwrap();
    // Ghostty moves the end to the next non-blank cell, wrapping: the "7" on the next row
    assert_eq!((selection.end.x, selection.end.y), (0, 6));
    // its end is above the viewport: adjusting scrolled it to the top
    wait_frame(&fixture.pane, |frame| frame.lines()[0] == "7");
    fixture.pane.scroll(Scroll::Bottom);
    wait_frame(&fixture.pane, |frame| frame.lines()[0] != "6");
    assert!(fixture.pane.scroll_to_selection());
    wait_frame(&fixture.pane, |frame| frame.lines()[0] == "6");
    fixture.pane.scroll(Scroll::Row(9));
    wait_frame(&fixture.pane, |frame| frame.lines()[0] == "10");
}

#[test]
fn the_formatter_reads_regions_in_each_format() {
    let fixture = spawn("printf '\\033[31mred\\033[0m plain'; exec sleep 5").unwrap();
    wait_text(&fixture.pane, "plain");
    let pane = &fixture.pane;
    let plain = pane.format(FormatRegion::Screen, TextFormat::Plain, true).unwrap();
    assert!(plain.starts_with("red plain"), "{plain:?}");
    let vt = pane.format(FormatRegion::Screen, TextFormat::Vt, true).unwrap();
    assert!(vt.contains('\x1b') && vt.contains("red"), "{vt:?}");
    let html = pane.format(FormatRegion::Screen, TextFormat::Html, true).unwrap();
    assert!(html.contains('<') && html.contains("red"), "{html:?}");
    assert_eq!(
        pane.format(FormatRegion::History, TextFormat::Plain, true),
        None,
        "no scrollback yet"
    );
    assert_eq!(
        pane.format(FormatRegion::Selection, TextFormat::Plain, true),
        None,
        "no selection"
    );
    pane.select(GridPoint::viewport(4, 0), GridPoint::viewport(8, 0), false)
        .unwrap();
    assert_eq!(
        pane.format(FormatRegion::Selection, TextFormat::Plain, true).as_deref(),
        Some("plain")
    );
}

#[test]
fn html_carries_the_palette_of_the_moment_as_plain_colors() {
    let mut config = PaneConfig::new(SIZE);
    config.colors.palette = [(1, Rgb::new(0xab, 0xcd, 0xef)), (208, Rgb::new(1, 2, 3))].into();
    let script = "printf '\\033]4;2;rgb:12/34/56\\007\\033[31mtheme \\033[38;5;208mindex \\033[32mprogram \\033[34mbuilt-in'; \
                  exec sleep 5";
    let fixture = spawn_with(script, &config).unwrap();
    wait_text(&fixture.pane, "built-in");
    let blue = config.colors.ansi().unwrap()[4];
    let html = fixture
        .pane
        .format(FormatRegion::Screen, TextFormat::Html, true)
        .unwrap();
    for (color, word) in [
        (Rgb::new(0xab, 0xcd, 0xef), "theme"),
        (Rgb::new(1, 2, 3), "index"),
        (Rgb::new(0x12, 0x34, 0x56), "program"),
        (blue, "built-in"),
    ] {
        let styled = format!("color: rgb({}, {}, {});\">{word}", color.r, color.g, color.b);
        assert!(html.contains(&styled), "{styled:?} in {html:?}");
    }
    assert!(!html.contains("var("), "{html:?}");
}

#[test]
fn styled_text_has_the_screen_colors_but_for_the_html_beside_a_plain_text() {
    let mut config = PaneConfig::new(SIZE);
    config.colors.background = Rgb::new(0x12, 0x34, 0x56);
    config.colors.foreground = Rgb::new(0xab, 0xcd, 0xef);
    config.colors.palette = [(1, Rgb::new(1, 2, 3))].into();
    let fixture = spawn_with("printf '\\033[31mred'; exec sleep 5", &config).unwrap();
    wait_text(&fixture.pane, "red");
    let read = |format| fixture.pane.format(FormatRegion::Screen, format, true).unwrap();
    let html = read(TextFormat::Html);
    let screen = "background-color: #123456;color: #abcdef;";
    assert!(html.contains(screen), "{html:?}");
    assert_eq!(read(TextFormat::MixedHtml), html.replace(screen, ""));
    assert_eq!(read(TextFormat::Plain), "red");
    assert_eq!(
        read(TextFormat::Vt),
        "\x1b]10;rgb:ab/cd/ef\x1b\\\x1b]11;rgb:12/34/56\x1b\\\x1b[0m\x1b[38;2;1;2;3mred\x1b[0m"
    );
}

#[test]
fn only_a_copy_of_the_selection_replaces_codepoints() {
    let fixture = spawn("printf '\\033[31m\u{2500} a'; exec sleep 5").unwrap();
    wait_text(&fixture.pane, "\u{2500} a");
    let pane = &fixture.pane;
    let mut map = CodepointMap::default();
    map.add(0x2500, 0x2500, Replacement::Text("<->".to_owned()));
    assert_eq!(pane.copy_selection(TextFormat::Plain, true, &map), None, "no selection");
    pane.select(GridPoint::viewport(0, 0), GridPoint::viewport(2, 0), false)
        .unwrap();
    for (format, copied) in [
        (TextFormat::Plain, "<-> a"),
        (TextFormat::Vt, "m<-> a\x1b[0m"),
        (TextFormat::Html, ">&lt;-&gt; a</div>"),
        (TextFormat::MixedHtml, ">&lt;-&gt; a</div>"),
    ] {
        let text = pane.copy_selection(format, true, &map).unwrap();
        assert!(text.contains(copied), "{format:?}: {text:?}");
        let written = pane.format(FormatRegion::Selection, format, true).unwrap();
        assert!(
            !written.contains("->") && !written.contains("-&gt;"),
            "{format:?}: {written:?}"
        );
    }
    assert_eq!(pane.selection_text(SelectionText::Raw).as_deref(), Some("\u{2500} a"));
    assert_eq!(pane.read_text(TextRegion::All).unwrap(), "\u{2500} a");
}

#[test]
fn the_html_of_a_copy_goes_beside_the_text_of_the_same_selection_alone() {
    let fixture = spawn("printf '\\033[31m\u{2500} a'; exec sleep 5").unwrap();
    wait_text(&fixture.pane, "\u{2500} a");
    let pane = &fixture.pane;
    let mut map = CodepointMap::default();
    map.add(0x2500, 0x2500, Replacement::Text("->".to_owned()));
    let copy = pane.html_copy(true, std::sync::Arc::new(map.clone()));
    assert_eq!(copy.beside("-> a"), None, "no selection");
    let select = |end| {
        pane.select(GridPoint::viewport(0, 0), GridPoint::viewport(end, 0), false)
            .unwrap();
    };
    select(2);
    let html = pane.copy_selection(TextFormat::MixedHtml, true, &map);
    assert!(html.is_some());
    assert_eq!(copy.beside("-> a"), html);
    select(0);
    assert_eq!(copy.beside("-> a"), None);
}

#[test]
fn mouse_reporting_reads_back() {
    let fixture = spawn("exec sleep 5").unwrap();
    assert!(fixture.pane.mouse_reporting());
    fixture.pane.set_mouse_reporting(false);
    assert!(!fixture.pane.mouse_reporting());
}

#[test]
fn untrimmed_vt_regions_keep_their_trailing_blank_rows() {
    let mut config = PaneConfig::new(SIZE);
    config.colors.background = Rgb::new(0x12, 0x34, 0x56);
    config.colors.foreground = Rgb::new(0xab, 0xcd, 0xef);
    let colors = "\x1b]10;rgb:ab/cd/ef\x1b\\\x1b]11;rgb:12/34/56\x1b\\";
    let fixture = spawn_with("printf 'one\\r\\ntwo'; exec sleep 5", &config).unwrap();
    wait_text(&fixture.pane, "two");
    let pane = &fixture.pane;
    assert_eq!(
        pane.format(FormatRegion::Screen, TextFormat::Vt, false).unwrap(),
        format!(
            "{colors}one\r\ntwo{}",
            "\r\n".repeat(usize::from(support::SIZE.rows) - 2)
        )
    );
    assert_eq!(
        pane.format(FormatRegion::Screen, TextFormat::Vt, true),
        Some(format!("{colors}one\r\ntwo"))
    );
    assert_eq!(
        pane.format(FormatRegion::Screen, TextFormat::Plain, false).as_deref(),
        Some("one\ntwo")
    );
    pane.select(GridPoint::viewport(0, 0), GridPoint::viewport(79, 4), false)
        .unwrap();
    assert_eq!(
        pane.format(FormatRegion::Selection, TextFormat::Vt, false),
        Some(format!("{colors}one\r\ntwo\r\n\r\n\r\n"))
    );
}
