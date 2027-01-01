//! `ngterm_core::cells` against the terminal that draws a HUD's panel: after a text, the cursor is in the column that
//! the core counted. A bump of the libghostty-vt pin that brings new Unicode tables fails here.

use std::error::Error;

use ngterm_core::cells;
use ngterm_core::hud::painter::Painter;
use ngterm_core::hud::{Grid, HudSpec, HudSpinner, rendered_body};
use ngterm_ghostty_vt::{Mode, Terminal};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

/// Wide enough for any text here.
const COLUMNS: u16 = 400;

/// A terminal as a panel has it: grapheme clustering on.
fn terminal(columns: u16, rows: u16) -> TestResult<Terminal> {
    let mut terminal = Terminal::new(columns, rows)?;
    terminal.set_mode_default(Mode::GRAPHEME_CLUSTER, true)?;
    Ok(terminal)
}

fn column_after(terminal: &mut Terminal, text: &str) -> usize {
    terminal.vt_write(b"\x1b[H\x1b[J");
    terminal.vt_write(text.as_bytes());
    let (column, row) = terminal.cursor();
    assert_eq!(row, 0, "{text:?} fits the row");
    usize::from(column)
}

/// Every character of Unicode that is neither a control nor in a plane with no wide or zero-width one.
fn characters() -> impl Iterator<Item = char> {
    ('\u{a0}'..='\u{3fffd}').chain('\u{e0000}'..='\u{e01ff}')
}

/// Compares the two counts of `text(c)` for each of `characters`, and reports the ranges that differ.
fn agree(characters: impl Iterator<Item = char>, text: impl Fn(char) -> String) -> TestResult {
    let mut terminal = terminal(COLUMNS, 2)?;
    let mut differ: Vec<(char, char, usize, usize)> = Vec::new();
    for character in characters {
        let text = text(character);
        let (drawn, counted) = (column_after(&mut terminal, &text), cells::count(&text));
        if drawn == counted {
            continue;
        }
        match differ.last_mut() {
            Some((_, last, d, c)) if *last as u32 + 1 == character as u32 && (*d, *c) == (drawn, counted) => {
                *last = character;
            }
            _ => differ.push((character, character, drawn, counted)),
        }
    }
    assert!(differ.is_empty(), "first, last, drawn, counted: {differ:#?}");
    Ok(())
}

#[test]
fn a_text_of_each_script_and_type_of_emoji() -> TestResult {
    for (text, cells) in [
        ("plain", 5),
        ("\u{e9}t\u{e9} \u{3b1}\u{3b2} \u{434}\u{430}", 9),
        ("\u{65e5}\u{672c}\u{8a9e}", 6),
        ("\u{4e2d}\u{6587}\u{ff0c}", 6),
        // full-width and half-width forms
        ("\u{ff21}\u{ff11}", 4),
        ("\u{ff71}\u{ff72}", 2),
        // kana with a voiced mark: whole, combined, half-width
        ("\u{304c}", 2),
        ("\u{304b}\u{3099}", 2),
        ("\u{ff76}\u{ff9e}", 2),
        // Hangul: whole, and as jamo
        ("\u{d55c}\u{ae00}", 4),
        ("\u{1112}\u{1161}\u{11ab}", 2),
        // an emoji, a skin tone, a family, a flag, a keycap
        ("\u{1f600}", 2),
        ("\u{1f44d}\u{1f3fd}", 2),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}\u{200d}\u{1f466}", 2),
        ("\u{1f1ef}\u{1f1f5}\u{1f1fa}\u{1f1f8}", 4),
        ("1\u{fe0f}\u{20e3}", 2),
        ("\u{2764}", 1),
        ("\u{2764}\u{fe0f}", 2),
        // a second emoji style and a tone after it, which the terminal draws apart
        ("\u{261d}\u{fe0f}\u{1f3fd}", 4),
        ("e\u{301}", 1),
        // Arabic, Thai, Devanagari
        ("\u{633}\u{644}\u{627}\u{645}", 4),
        ("\u{645}\u{64e}", 1),
        ("\u{e44}\u{e17}\u{e22}", 3),
        ("\u{e19}\u{e49}\u{e33}", 2),
        ("\u{915}\u{94d}\u{937}\u{93f}", 2),
        ("\u{928}\u{92e}", 2),
        // ambiguous in East Asian fonts
        ("\u{2026}\u{2500}\u{2502}\u{2022}\u{25cf}", 5),
    ] {
        assert_eq!(cells::count(text), cells, "counted: {text}");
        assert_eq!(column_after(&mut terminal(COLUMNS, 2)?, text), cells, "drawn: {text}");
    }
    Ok(())
}

#[test]
fn each_character_alone() -> TestResult {
    agree(characters(), |c| c.to_string())
}

#[test]
fn each_character_after_a_letter_and_before_one() -> TestResult {
    agree(characters(), |c| format!("a{c}a"))
}

#[test]
fn each_character_with_an_emoji_selector() -> TestResult {
    agree(characters(), |c| format!("{c}\u{fe0f}"))
}

#[test]
fn each_character_with_a_text_selector() -> TestResult {
    agree(characters(), |c| format!("{c}\u{fe0e}"))
}

#[test]
fn each_character_with_a_skin_tone() -> TestResult {
    agree(characters(), |c| format!("{c}\u{1f3fd}"))
}

#[test]
fn each_character_joined_to_an_emoji() -> TestResult {
    // Unicode 18 changed if these join, and the crates have Unicode 17: no text has them beside a joiner
    let changed = |c: &char| matches!(c, '\u{1d250}'..='\u{1d281}' | '\u{1f1ae}' | '\u{1f7da}'..='\u{1f7db}' | '\u{1f7f1}'..='\u{1f7ff}');
    agree(characters().filter(|c| !changed(c)), |c| {
        format!("\u{1f468}\u{200d}{c}\u{200d}\u{1f467}")
    })
}

/// Parts of characters in any order, most of them no text at all. Unicode 18 joins a consonant to any virama. The core
/// does not follow that and counts more there, never less, so no row is wider than its panel.
#[test]
fn a_random_sequence_takes_no_more_cells_than_the_core_counts() -> TestResult {
    const SEQUENCES: usize = 60_000;
    const POOL: [&str; 42] = [
        "a",
        " ",
        "\u{e9}",
        "1",
        "#",
        "\u{fe0f}",
        "\u{fe0e}",
        "\u{20e3}",
        "\u{200d}",
        "\u{200c}",
        "\u{200b}",
        "\u{2060}",
        "\u{301}",
        "\u{2764}",
        "\u{1f468}",
        "\u{1f44d}",
        "\u{261d}",
        "\u{1f3fd}",
        "\u{1f1fa}",
        "\u{1f1f8}",
        "\u{231a}",
        "\u{65e5}",
        "\u{304b}",
        "\u{3099}",
        "\u{ff76}",
        "\u{ff9e}",
        "\u{ac00}",
        "\u{1100}",
        "\u{1100}\u{1161}",
        "\u{1100}\u{1161}\u{11a8}",
        "\u{915}",
        "\u{94d}",
        "\u{937}",
        "\u{93f}",
        "\u{e01}",
        "\u{e33}",
        "\u{e48}",
        "\u{627}",
        "\u{64e}",
        "\u{600}",
        "\u{2026}",
        "\u{2500}",
    ];
    let mut terminal = terminal(COLUMNS, 2)?;
    let mut state = 1_u64;
    let mut exact = 0;
    for _ in 0..SEQUENCES {
        let text: String = (0..8)
            .map(|_| {
                // Knuth's MMIX generator
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                POOL[(state >> 33) as usize % POOL.len()]
            })
            .collect();
        let (drawn, counted) = (column_after(&mut terminal, &text), cells::count(&text));
        assert!(
            drawn <= counted,
            "{} drawn {drawn} counted {counted}",
            text.escape_unicode()
        );
        exact += usize::from(drawn == counted);
    }
    assert!(exact * 100 > SEQUENCES * 99, "only {exact} are exact");
    Ok(())
}

/// The rows of a panel of `columns` after one paint, without their spaces.
fn panel_rows(hud: &HudSpec, columns: u16) -> TestResult<Vec<String>> {
    const ROWS: u16 = 150;
    let grid = Grid {
        columns: columns.into(),
        rows: ROWS.into(),
    };
    let frame = Painter::new().tick(&rendered_body(hud, grid, 1)).output;
    let mut panel = terminal(columns, ROWS)?;
    panel.vt_write(frame.ok_or("no frame")?.as_bytes());
    let mut rows = Vec::new();
    for y in 0..ROWS {
        let row = panel.active_row(y)?;
        assert!(!row.wrapped, "the terminal broke a row: {row:?}");
        rows.push(row.cells.iter().map(|cell| cell.text.trim()).collect());
    }
    Ok(rows)
}

#[test]
fn the_terminal_of_a_panel_shows_the_whole_text_and_breaks_no_row() -> TestResult {
    for text in [
        "\u{30db}\u{30b9}\u{30c8}\u{304b}\u{3089}\u{5fdc}\u{7b54} ssh \u{304c}\u{3042}\u{308a}\u{307e}\u{305b}\u{3093}",
        "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}\u{1f44d}\u{1f3fd} ok \u{2764}\u{fe0f}\u{1f1ef}\u{1f1f5}1\u{fe0f}\u{20e3}\u{2764}",
        "\u{d55c}\u{ad6d}\u{c5b4} \u{1112}\u{119e}\u{11ab} \u{ff76}\u{ff9e}\u{ff76}\u{ff9e}\u{ff76}\u{ff9e}",
        "\u{915}\u{94d}\u{937}\u{93f}\u{928}\u{92e} \u{e19}\u{e49}\u{e33}\u{e44}\u{e17}\u{e22} \u{645}\u{64e}",
        "abcdefgh \u{93f}abcdefgh \u{2764}\u{200b}\u{fe0f}\u{2764}\u{200b}\u{fe0f}\u{2764}\u{200b}\u{fe0f}",
    ] {
        for (markdown, spinner) in [
            (false, None),
            (true, None),
            (false, Some(HudSpinner::Dot)),
            (true, Some(HudSpinner::Dot)),
        ] {
            let hud = HudSpec {
                markdown,
                spinner,
                ..HudSpec::new(text)
            };
            for columns in 2..=60 {
                let shown = panel_rows(&hud, columns)?.concat().replace(['\u{25cf}', '\u{a0}'], "");
                assert_eq!(shown, text.replace([' ', '\u{200b}'], ""), "{columns} {hud:?}");
            }
        }
    }
    Ok(())
}

#[test]
fn a_panel_of_one_column_shows_an_ellipsis_for_each_wide_character() -> TestResult {
    for markdown in [false, true] {
        let hud = HudSpec {
            markdown,
            ..HudSpec::new("a\u{65e5}b\u{1f44d}\u{1f3fd}")
        };
        let rows: Vec<String> = panel_rows(&hud, 1)?.into_iter().filter(|row| !row.is_empty()).collect();
        assert_eq!(rows, ["a", "\u{2026}", "b", "\u{2026}"]);
    }
    Ok(())
}
