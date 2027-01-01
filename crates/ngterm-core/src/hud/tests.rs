//! Ported from upstream's `HudTests` (the spec, vocabulary and layout halves; the JSON coding tests belong to the
//! protocol layer).

use unicode_normalization::UnicodeNormalization as _;

use super::layout::{
    HORIZONTAL_PADDING, NO_TEXT_COLOR, SPINNER_WIDTH, VERTICAL_PADDING, body_lines, height_percent, height_points,
    markdown_body, width_percent, wrap, wrap_columns,
};
use super::painter::Painter;
use super::*;
use crate::cells;
use crate::clusters::tests::{CLUSTERS, whole};

fn spec(message: &str) -> HudSpec {
    HudSpec::new(message)
}

fn grid(columns: usize, rows: usize) -> Grid {
    Grid { columns, rows }
}

fn padded(cell_width: f64, cell_height: f64, pane_width: f64, pane_height: f64) -> PaneMetrics {
    PaneMetrics {
        padding_width: 8.0,
        padding_height: 6.0,
        ..PaneMetrics::new(cell_width, cell_height, pane_width, pane_height)
    }
}

fn markdown(message: &str) -> HudSpec {
    HudSpec {
        markdown: true,
        ..spec(message)
    }
}

fn boxed(spec: &HudSpec) -> Grid {
    box_for(spec, MAX_COLUMNS)
}

#[test]
fn holding_the_creation_fields_keeps_the_auto_hide() {
    let live = HudSpec {
        background_color: Some("#101010".to_owned()),
        font_size: Some(18.0),
        ..spec("live")
    };
    let held = HudSpec {
        hide_after: Some(10.0),
        ..spec("deploying")
    }
    .holding_creation_fields(&live);

    assert_eq!(held.hide_after, Some(10.0));
    assert!((held.effective_hide_after() - 10.0).abs() < f64::EPSILON);
    assert_eq!(held.background_color.as_deref(), Some("#101010"));
    assert_eq!(held.font_size, Some(18.0));
    assert_eq!(held.message, "deploying");
    assert!(spec("waiting").effective_hide_after().abs() < f64::EPSILON);
}

#[test]
fn unschedulable_durations_are_rejected_and_schedulable_ones_accepted() {
    for seconds in [
        -0.5,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        1e12,
        HudSpec::MAX_HIDE_AFTER + 0.5,
    ] {
        assert!(!HudSpec::is_valid_hide_after(seconds), "{seconds}");
    }
    for seconds in [0.0, 0.25, 10.0, HudSpec::MAX_HIDE_AFTER] {
        assert!(HudSpec::is_valid_hide_after(seconds), "{seconds}");
    }
}

#[test]
fn font_sizes_are_bounded_by_the_range() {
    for points in [6.0, 12.0, 72.0] {
        assert!(HudSpec::is_valid_font_size(points), "{points}");
    }
    for points in [5.9, 72.5, 0.0, -12.0, f64::NAN, f64::INFINITY] {
        assert!(!HudSpec::is_valid_font_size(points), "{points}");
    }
}

#[test]
fn copies_keep_markdown_font_size_sticky_and_frame() {
    let original = HudSpec {
        font_size: Some(20.0),
        sticky: true,
        frame: false,
        ..markdown("# status")
    };

    let held = original.holding_creation_fields(&HudSpec {
        font_size: Some(20.0),
        ..spec("live")
    });
    let resized = original.with_size_percent(Some(40));

    assert!(held.markdown && held.font_size == Some(20.0) && held.sticky && !held.frame);
    assert!(resized.markdown && resized.font_size == Some(20.0) && resized.sticky && !resized.frame);
    assert_eq!(resized.size_percent, Some(40));
}

#[test]
fn short_message_box_is_content_plus_padding() {
    let measured = boxed(&spec("gathering options"));

    assert_eq!(measured.columns, 17 + HORIZONTAL_PADDING * 2);
    assert_eq!(measured.rows, 1 + VERTICAL_PADDING * 2);
}

#[test]
fn empty_message_still_produces_a_one_row_box() {
    let measured = boxed(&spec(""));

    assert_eq!(measured.columns, 1 + HORIZONTAL_PADDING * 2);
    assert_eq!(measured.rows, 1 + VERTICAL_PADDING * 2);
    assert_eq!(rendered_body(&spec(""), measured, 4242), "5 3 0 4242 0.5 - 0\n");
}

#[test]
fn long_single_word_is_broken_at_max_columns() {
    let word = "x".repeat(130);

    let lines = wrap(&word, MAX_COLUMNS);
    let measured = boxed(&spec(&word));

    assert_eq!(lines, ["x".repeat(60), "x".repeat(60), "x".repeat(10)]);
    assert_eq!(measured.columns, MAX_COLUMNS + HORIZONTAL_PADDING * 2);
    assert_eq!(measured.rows, 3 + VERTICAL_PADDING * 2);
}

#[test]
fn word_wrap_keeps_words_whole_up_to_max_columns() {
    let message = vec!["word"; 20].join(" ");

    let lines = wrap(&message, MAX_COLUMNS);

    assert_eq!(lines, [["word"; 12].join(" "), ["word"; 8].join(" ")]);
    assert!(lines.iter().all(|line| cells::count(line) <= MAX_COLUMNS));
}

#[test]
fn detail_follows_message_after_a_single_empty_line() {
    let detailed = HudSpec {
        detail: Some("scanning 4 repositories".to_owned()),
        ..spec("gathering options")
    };

    let measured = boxed(&detailed);

    assert_eq!(
        rendered_body(&detailed, measured, 4242),
        "27 5 0 4242 0.5 - 0\ngathering options\n\nscanning 4 repositories\n"
    );
    assert_eq!(measured.columns, 23 + HORIZONTAL_PADDING * 2);
    assert_eq!(measured.rows, 3 + VERTICAL_PADDING * 2);
}

#[test]
fn empty_detail_adds_no_separator() {
    let blank = HudSpec {
        detail: Some("   ".to_owned()),
        ..spec("working")
    };

    assert_eq!(
        rendered_body(&blank, boxed(&blank), 4242),
        "11 3 0 4242 0.5 - 0\nworking\n"
    );
}

#[test]
fn the_header_carries_the_grid_the_spinner_flag_and_the_owning_pid() {
    let spinning = HudSpec {
        spinner: Some(HudSpinner::Braille),
        ..spec("working")
    };

    assert_eq!(
        rendered_body(&spinning, grid(30, 9), 4242),
        "30 9 1 4242 0.08 - 0 ⠋ ⠙ ⠹ ⠸ ⠼ ⠴ ⠦ ⠧ ⠇ ⠏\nworking\n"
    );
}

#[test]
fn a_static_panel_carries_the_slow_interval_and_no_frames() {
    assert_eq!(
        rendered_body(&spec("working"), grid(30, 9), 4242),
        "30 9 0 4242 0.5 - 0\nworking\n"
    );
}

#[test]
fn every_frame_is_one_spaceless_scalar() {
    for style in HudSpinner::ALL {
        assert!(!style.frames().is_empty());
        for frame in style.frames() {
            assert_eq!(cells::count(frame), 1, "{} frame {frame:?}", style.wire_name());
            assert!(
                !frame.contains(' '),
                "{} frame {frame:?} would split",
                style.wire_name()
            );
        }
        assert!(!style.interval().is_empty());
        assert!(style.interval().chars().all(|ch| ch.is_ascii_digit() || ch == '.'));
    }
}

#[test]
fn spinner_names_derive_from_the_cases() {
    assert_eq!(HudSpinner::valid_names_list(), "bar|braille|circle|blocks|dot");
    assert_eq!(HudSpinner::accepted_names_list(), "bar|braille|circle|blocks|dot|none");
    assert_eq!(
        HudSpinner::accepted_names_phrase(),
        "bar, braille, circle, blocks, dot, none"
    );
    assert_eq!(HudSpinner::from_wire("circle"), Some(HudSpinner::Circle));
    assert_eq!(HudSpinner::from_wire(HudSpinner::NONE_NAME), None);
}

#[test]
fn embedded_newlines_become_hard_breaks_with_no_blank_lines() {
    let broken = HudSpec {
        detail: Some("four\nfive".to_owned()),
        ..spec("one\n\ntwo three")
    };

    assert_eq!(
        body_lines(&broken, MAX_COLUMNS),
        ["one", "two three", "", "four", "five"]
    );
    assert_eq!(boxed(&broken).rows, 5 + VERTICAL_PADDING * 2);
}

#[test]
fn spinner_widens_the_box_without_rewrapping() {
    let plain = boxed(&spec("hi"));
    let spinning = boxed(&HudSpec {
        spinner: Some(HudSpinner::Braille),
        ..spec("hi")
    });

    assert_eq!(spinning.columns, plain.columns + SPINNER_WIDTH);
    assert_eq!(spinning.rows, plain.rows);
}

#[test]
fn each_axis_measures_its_own_need() {
    let pane = PaneMetrics::new(8.0, 18.0, 1200.0, 800.0);

    assert_eq!(width_percent(grid(22, 3), &pane, MAX_SIZE_PERCENT), 15);
    assert_eq!(height_percent(grid(22, 3), &pane), 7);
    assert_eq!(width_percent(grid(22, 20), &pane, MAX_SIZE_PERCENT), 15);
    assert_eq!(height_percent(grid(22, 20), &pane), 45);
}

#[test]
fn a_wide_message_does_not_make_a_tall_panel() {
    let pane = PaneMetrics::new(8.0, 18.0, 700.0, 800.0);
    let wide = HudSpec {
        detail: Some("registry.example.org".to_owned()),
        ..spec("waiting on the package index — this can take a minute on a cold cache")
    };
    let measured = boxed(&wide);

    assert_eq!(width_percent(measured, &pane, MAX_SIZE_PERCENT), 71);
    assert_eq!(height_percent(measured, &pane), 14);
}

#[test]
fn a_caller_override_is_bounded_by_the_same_clamp_the_measurement_takes() {
    assert_eq!(clamp_size_percent(100), MAX_SIZE_PERCENT);
    assert_eq!(clamp_size_percent(1), MIN_SIZE_PERCENT);
    assert_eq!(clamp_size_percent(40), 40);
    assert_eq!(clamp_size_percent(MAX_SIZE_PERCENT), MAX_SIZE_PERCENT);
}

#[test]
fn only_the_width_takes_the_minimum_floor() {
    let pane = PaneMetrics::new(8.0, 18.0, 2000.0, 1000.0);

    assert_eq!(width_percent(grid(6, 3), &pane, MAX_SIZE_PERCENT), MIN_SIZE_PERCENT);
    assert_eq!(height_percent(grid(6, 3), &pane), 6);
}

#[test]
fn a_huge_message_grows_tall_and_is_capped_there() {
    let pane = PaneMetrics::new(8.0, 18.0, 1200.0, 800.0);
    let measured = boxed(&spec(&vec!["word"; 600].join(" ")));

    assert_eq!(width_percent(measured, &pane, MAX_SIZE_PERCENT), 42);
    assert_eq!(height_percent(measured, &pane), MAX_SIZE_PERCENT);
}

#[test]
fn unmeasured_pane_widens_but_does_not_heighten() {
    let pane = PaneMetrics::new(8.0, 18.0, 0.0, 0.0);

    assert_eq!(width_percent(grid(10, 3), &pane, MAX_SIZE_PERCENT), MAX_SIZE_PERCENT);
    assert_eq!(height_percent(grid(10, 3), &pane), MIN_SIZE_PERCENT);
}

#[test]
fn the_header_carries_the_panels_own_grid() {
    let pane = padded(7.8, 15.0, 1000.0, 700.0);
    let message = spec("gathering options…");
    let measured = boxed(&message);
    let width = width_percent(measured, &pane, MAX_SIZE_PERCENT);
    let height = height_percent(measured, &pane);

    let painted = paint_grid(&message, &HudPanelSize::new(width, height), &pane);

    assert_eq!((width, height), (19, 9));
    assert_eq!(painted, grid(22, 3));
    assert_eq!(measured, grid(22, 3));
    assert!(rendered_body(&message, painted, 4242).starts_with("22 3 0 4242 0.5 - 0\n"));
    assert_eq!((painted.rows - body_lines(&message, MAX_COLUMNS).len()) / 2, 1);
}

#[test]
fn a_caller_override_widens_the_panel_without_heightening_it() {
    let pane = padded(7.8, 15.0, 1000.0, 700.0);
    let sized = HudSpec {
        size_percent: Some(MAX_SIZE_PERCENT),
        ..spec("ok")
    };
    let size = panel_size(&sized, &pane);

    let painted = paint_grid(&sized, &size, &pane);

    assert_eq!(size.width_percent, MAX_SIZE_PERCENT);
    assert_eq!(size.height_percent, 9);
    assert_eq!(painted, grid(100, 3));
    assert_eq!(boxed(&sized), grid(6, 3));
}

#[test]
fn paint_grid_falls_back_to_the_box_without_a_measured_pane() {
    let working = spec("working");
    let unmeasured = PaneMetrics::new(8.0, 18.0, 0.0, 0.0);
    let no_cell = PaneMetrics::new(0.0, 0.0, 1000.0, 700.0);

    assert_eq!(panel_grid(&HudPanelSize::new(40, 10), &unmeasured), None);
    assert_eq!(panel_grid(&HudPanelSize::new(40, 10), &no_cell), None);
    assert_eq!(
        paint_grid(&working, &HudPanelSize::new(80, 10), &unmeasured),
        boxed(&working)
    );
}

#[test]
fn a_panel_with_no_whole_cell_has_the_one_cell_of_its_terminal() {
    let tiny = padded(8.0, 18.0, 30.0, 30.0);
    assert_eq!(panel_grid(&HudPanelSize::new(40, 40), &tiny), Some(grid(1, 1)));

    let low = padded(8.0, 18.0, 800.0, 30.0);
    assert_eq!(
        painted(&spec("the first\nthe last"), &low).1,
        ["\u{1B}[2m… 2 more\u{1B}[22m"]
    );
    for message in [spec("one"), markdown("one")] {
        assert_eq!(painted(&message, &low).1, ["one"]);
    }
}

#[test]
fn a_panel_of_few_columns_shows_its_text_and_a_spinner_only_beside_it() {
    let glyph = HudSpinner::Dot.frames()[0];
    for message in [spec("busy"), markdown("busy")] {
        for spinner in [None, Some(HudSpinner::Dot)] {
            let hud = HudSpec {
                spinner,
                ..message.clone()
            };
            for columns in 1..=10 {
                let frame = Painter::new()
                    .tick(&rendered_body(&hud, grid(columns, 9), 1))
                    .output
                    .unwrap();

                let spins = spinner.is_some() && columns > SPINNER_WIDTH;
                assert_eq!(frame.contains(glyph), spins, "{hud:?} in {columns}");
                let rows: Vec<String> = frame
                    .split("\u{1B}[E")
                    .map(|row| crate::terminal_text::stripping_escapes(row).into_owned())
                    .collect();
                for row in &rows {
                    assert!(cells::count(row) <= columns, "{row:?} in {columns}");
                }
                assert_eq!(
                    rows.concat().replace([' ', '\u{A0}'], "").replace(glyph, ""),
                    "busy",
                    "{columns}"
                );
            }
        }
    }
}

#[test]
fn a_combining_accent_takes_no_cell() {
    // "é" becomes one character before it is measured, and no character is "x" with an accent
    for (text, length) in [("cafe\u{301} au lait", 12), ("cafx\u{301} au lait", 13)] {
        let lines = body_lines(&spec(text), MAX_COLUMNS);

        assert_eq!(lines.len(), 1);
        assert_eq!(cells::count(&lines[0]), 12);
        assert_eq!(boxed(&spec(text)).columns, 12 + HORIZONTAL_PADDING * 2);
        assert_eq!(text_length(text), length);
    }
}

#[test]
fn a_box_is_as_wide_as_the_cells_of_its_text_and_the_limit_counts_characters() {
    let family = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F466}";
    for message in [spec(family), markdown(family)] {
        assert_eq!(boxed(&message).columns, 2 + HORIZONTAL_PADDING * 2);
    }
    assert_eq!(text_length(family), 5);

    let spinning = HudSpec {
        spinner: Some(HudSpinner::Bar),
        ..spec("接続中")
    };
    assert_eq!(boxed(&spinning).columns, SPINNER_WIDTH + 6 + HORIZONTAL_PADDING * 2);
    assert_eq!(text_length("接続中"), 3);
    // 18 columns with the padding of the terminal, of 100
    assert_eq!(panel_size(&spec("接続しています"), &pane_of(100)).width_percent, 20);
}

#[test]
fn a_markdown_body_carries_its_block_width_and_encoded_rows() {
    assert_eq!(
        rendered_body(&markdown("**hi** there"), grid(20, 5), 4242),
        "20 5 0 4242 0.5 - 8\n\u{1B}[1mhi\u{1B}[22m there\n"
    );
}

#[test]
fn a_markdown_link_adds_no_width_beyond_its_visible_text() {
    let body = markdown_body(&markdown("[ab](http://x)"), grid(40, 5));

    assert_eq!(body.block_width, 2);
    assert_eq!(
        body.lines,
        ["\u{1B}]8;;http://x\u{1B}\\\u{1B}[4mab\u{1B}[24m\u{1B}]8;;\u{1B}\\"]
    );
}

#[test]
fn a_markdown_message_is_measured_at_the_clamped_width_it_is_painted_at() {
    for percent in [100, 5] {
        let pane = PaneMetrics::new(8.0, 18.0, 576.0, 2000.0);
        let sized = HudSpec {
            size_percent: Some(percent),
            ..markdown(&vec!["word"; 24].join(" "))
        };

        let measured = panel_size(&sized, &pane);
        let taken = HudPanelSize::new(clamp_size_percent(percent), measured.height_percent);
        let painted = paint_grid(&sized, &taken, &pane);
        let body = markdown_body(&sized, painted);

        assert!(!body.lines.concat().contains("more"), "{percent}");
        assert!(painted.rows - body.lines.len() - VERTICAL_PADDING * 2 <= 1, "{percent}");
    }
}

#[test]
fn a_spinning_markdown_body_indents_every_row_after_the_first_by_the_gutter() {
    let spinning = HudSpec {
        spinner: Some(HudSpinner::Bar),
        ..markdown("- a\n- bb")
    };

    let body = markdown_body(&spinning, grid(20, 6));

    assert_eq!(body.lines, ["• a", "  • bb"]);
    assert_eq!(body.block_width, 4 + SPINNER_WIDTH);
}

#[test]
fn a_markdown_body_wraps_at_the_grid_less_its_padding_and_counts_what_does_not_fit() {
    let message: Vec<String> = (1..=10).map(|index| format!("- item {index}")).collect();

    let body = markdown_body(&markdown(&message.join("\n")), grid(9, 5));

    assert_eq!(body.lines, ["• ite", "  m 1", "\u{1B}[2m… 19\u{1B}[22m…"]);
    assert_eq!(body.block_width, 5);
}

#[test]
fn a_markdown_table_wider_than_the_panel_is_still_clipped() {
    let body = markdown_body(&markdown("| abcdef |\n|---|\n| x |"), grid(10, 9));

    assert_eq!(body.lines[0], "┌────…");
}

#[test]
fn a_markdown_table_wider_than_a_row_of_text_is_whole_in_a_panel_that_has_room() {
    let cell = "x".repeat(MAX_COLUMNS + 10);
    let body = markdown_body(&markdown(&format!("| {cell} |\n|---|\n| y |")), grid(100, 9));

    assert!(body.lines.iter().any(|line| line.contains(&cell)), "{:?}", body.lines);
}

#[test]
fn a_markdown_message_is_measured_and_wrapped_at_the_width_the_pane_allows() {
    let pane = PaneMetrics::new(8.0, 18.0, 400.0, 800.0);
    let linked = markdown("aaaa bbbb cccc dddd eeee ffff gggg [the link](http://x) hhhh iiii jjjj");

    let size = panel_size(&linked, &pane);
    let painted = paint_grid(&linked, &size, &pane);
    let body = markdown_body(&linked, painted);

    assert_eq!(painted.columns, 38);
    assert_eq!(
        body.lines,
        [
            "aaaa bbbb cccc dddd eeee ffff gggg",
            "\u{1B}]8;;http://x\u{1B}\\\u{1B}[4mthe link\u{1B}]8;;\u{1B}\\\u{1B}[24m hhhh iiii jjjj",
        ]
    );
    assert_eq!(painted.rows, body.lines.len() + VERTICAL_PADDING * 2);
}

#[test]
fn a_one_row_spinning_markdown_body_shows_only_the_marker() {
    let spinning = HudSpec {
        spinner: Some(HudSpinner::Bar),
        ..markdown("a\n\nb")
    };

    let body = markdown_body(&spinning, grid(30, 3));

    assert_eq!(body.lines, ["\u{1B}[2m… 3 more\u{1B}[22m"]);
    assert_eq!(body.block_width, 8 + SPINNER_WIDTH);
}

#[test]
fn an_empty_markdown_message_still_writes_a_markdown_block_width() {
    let body = markdown_body(&markdown(""), grid(4, 2));

    assert!(body.lines.concat().is_empty());
    assert_eq!(body.block_width, 1);
}

#[test]
fn a_markdown_detail_follows_a_blank_row_dimmed() {
    let detailed = HudSpec {
        detail: Some("d".to_owned()),
        ..markdown("x")
    };

    assert_eq!(
        markdown_body(&detailed, grid(20, 10)).lines,
        ["x", "", "\u{1B}[2md\u{1B}[22m"]
    );
}

#[test]
fn the_markdown_box_measures_the_rendered_rows() {
    let measured = boxed(&markdown("# T\n\n- a\n- b"));

    assert_eq!(measured.rows, 4 + VERTICAL_PADDING * 2);
    assert_eq!(measured.columns, 3 + HORIZONTAL_PADDING * 2);
}

#[test]
fn position_names_derive_from_the_cases() {
    assert_eq!(
        HudPosition::valid_names_list(),
        "top-left|top-center|top-right|center-left|center|center-right|bottom-left|bottom-center|bottom-right"
    );
    assert_eq!(
        HudPosition::valid_names_phrase(),
        "top-left, top-center, top-right, center-left, center, center-right, bottom-left, bottom-center, bottom-right"
    );
    assert_eq!(
        HudPosition::accepted_names_list(),
        HudPosition::valid_names_list() + "|top|bottom"
    );
    assert_eq!(
        HudPosition::accepted_names_phrase(),
        HudPosition::valid_names_phrase() + ", top, bottom"
    );
}

#[test]
fn bare_aliases_normalize_to_the_middle_column() {
    assert_eq!(HudPosition::parse("top"), Some(HudPosition::TopCenter));
    assert_eq!(HudPosition::parse("bottom"), Some(HudPosition::BottomCenter));
    for raw in ["middle", "top-middle", "TOP", "", "left"] {
        assert_eq!(HudPosition::parse(raw), None, "{raw}");
    }
    for position in HudPosition::ALL {
        assert_eq!(HudPosition::parse(position.wire_name()), Some(position));
    }
}

#[test]
fn bands_split_the_anchors_into_three_rows_and_three_columns() {
    let leading: Vec<HudPosition> = HudPosition::ALL
        .into_iter()
        .filter(|position| position.vertical_band() == Band::Leading)
        .collect();
    let trailing: Vec<HudPosition> = HudPosition::ALL
        .into_iter()
        .filter(|position| position.horizontal_band() == Band::Trailing)
        .collect();

    assert_eq!(
        leading,
        [HudPosition::TopLeft, HudPosition::TopCenter, HudPosition::TopRight]
    );
    assert_eq!(
        trailing,
        [
            HudPosition::TopRight,
            HudPosition::CenterRight,
            HudPosition::BottomRight
        ]
    );
    assert_eq!(HudPosition::Center.vertical_band(), Band::Middle);
    assert_eq!(HudPosition::Center.horizontal_band(), Band::Middle);
}

#[test]
fn edge_margin_leaves_room_for_the_largest_panel_on_both_axes() {
    assert!(HudPosition::EDGE_MARGIN_PERCENT * 2 + clamp_size_percent(100) <= 100);
}

#[test]
fn text_color_encodes_as_truecolor_sgr_parameters() {
    for (hex, expected) in [
        ("#000000", "38;2;0;0;0"),
        ("#ffffff", "38;2;255;255;255"),
        ("#7ec07e", "38;2;126;192;126"),
        ("e0e0e0", "38;2;224;224;224"),
    ] {
        assert_eq!(foreground_sgr(Some(hex)), expected);
    }
}

#[test]
fn absent_or_malformed_text_color_falls_back_to_the_terminal_foreground() {
    assert_eq!(foreground_sgr(None), NO_TEXT_COLOR);
    for hex in ["", "#12345", "#gggggg", "rebeccapurple"] {
        assert_eq!(foreground_sgr(Some(hex)), NO_TEXT_COLOR, "{hex}");
    }
}

#[test]
fn the_header_carries_the_text_color_before_the_frames() {
    let colored = HudSpec {
        spinner: Some(HudSpinner::Circle),
        text_color: Some("#7ec07e".to_owned()),
        ..spec("working")
    };

    let body = rendered_body(&colored, grid(30, 9), 4242);

    assert_eq!(body.lines().next(), Some("30 9 1 4242 0.12 38;2;126;192;126 0 ◐ ◓ ◑ ◒"));
}

#[test]
fn a_markdown_message_with_a_caller_width_wraps_at_that_width() {
    let pane = PaneMetrics::new(8.0, 18.0, 1600.0, 800.0);
    let line = vec!["word"; 20].join(" ");
    let sized = HudSpec {
        size_percent: Some(80),
        ..markdown(&line)
    };
    let measured = markdown(&line);

    let size = panel_size(&sized, &pane);
    let body = markdown_body(&sized, paint_grid(&sized, &size, &pane));

    assert_eq!(body.lines, [line]);
    assert_eq!(
        box_for(&measured, wrap_columns(&measured, &pane)).rows,
        2 + VERTICAL_PADDING * 2
    );
}

#[test]
fn a_sticky_panel_may_span_the_pane_unless_it_is_centered() {
    for position in HudPosition::ALL {
        let loose = HudSpec {
            position,
            ..spec("caption")
        };
        let sticky = HudSpec {
            sticky: true,
            ..loose.clone()
        };
        let widest = if position == HudPosition::Center {
            MAX_SIZE_PERCENT
        } else {
            100
        };

        assert_eq!(clamp_size_percent_for(100, &sticky), widest, "{}", position.wire_name());
        assert_eq!(clamp_size_percent_for(100, &loose), MAX_SIZE_PERCENT);
        assert_eq!(clamp_size_percent_for(1, &sticky), MIN_SIZE_PERCENT);
    }
}

#[test]
fn a_measured_sticky_panel_takes_the_width_its_text_needs_up_to_the_pane() {
    let pane = PaneMetrics::new(8.0, 18.0, 400.0, 800.0);
    let loose = HudSpec {
        position: HudPosition::TopCenter,
        ..spec(&"x".repeat(58))
    };
    let sticky = HudSpec {
        sticky: true,
        ..loose.clone()
    };

    assert_eq!(panel_size(&sticky, &pane).width_percent, 100);
    assert_eq!(panel_size(&loose, &pane).width_percent, MAX_SIZE_PERCENT);
}

#[test]
fn a_frameless_panel_is_as_tall_as_its_text() {
    let pane = padded(8.0, 18.0, 1200.0, 800.0);
    let frameless = HudSpec {
        frame: false,
        ..markdown("- a\n- b")
    };

    let size = panel_size(&frameless, &pane);
    let painted = paint_grid(&frameless, &size, &pane);

    assert_eq!(boxed(&frameless).rows, 2);
    assert_eq!(
        boxed(&HudSpec {
            frame: false,
            ..spec("one line")
        })
        .rows,
        1
    );
    assert_eq!(size.height_points, Some(48.0));
    assert_eq!(painted.rows, 2);
    assert_eq!(markdown_body(&frameless, painted).lines, ["• a", "• b"]);
}

#[test]
fn the_height_in_points_does_not_follow_the_pane() {
    for pane_height in [400.0, 800.0, 1600.0] {
        let pane = padded(8.0, 18.0, 1200.0, pane_height);
        let message = spec("gathering options");

        let size = panel_size(&message, &pane);

        assert_eq!(size.height_points, Some(66.0), "{pane_height}");
        assert_eq!(paint_grid(&message, &size, &pane).rows, 3, "{pane_height}");
    }
}

#[test]
fn a_fractional_cell_still_yields_the_whole_rows_the_points_were_built_from() {
    for cell_height in [15.4, 17.3, 19.7] {
        let pane = padded(7.8, cell_height, 1200.0, 900.0);
        let frameless = HudSpec {
            frame: false,
            ..markdown("- a\n- b\n- c")
        };

        let size = panel_size(&frameless, &pane);

        assert_eq!(paint_grid(&frameless, &size, &pane).rows, 3, "{cell_height}");
    }
}

#[test]
fn content_past_the_height_cap_agrees_on_points_grid_body_and_percent() {
    let pane = padded(8.0, 18.0, 1200.0, 800.0);
    let items: Vec<String> = (1..=80).map(|index| format!("- item {index}")).collect();
    let long = markdown(&items.join("\n"));

    let size = panel_size(&long, &pane);
    let painted = paint_grid(&long, &size, &pane);
    let body = markdown_body(&long, painted);

    assert_eq!(size.height_points, Some(640.0));
    assert_eq!(size.height_percent, MAX_SIZE_PERCENT);
    assert_eq!(painted.rows, 34);
    assert_eq!(body.lines.len(), painted.rows - VERTICAL_PADDING * 2);
    assert!(body.lines.last().is_some_and(|line| line.contains("more")));
}

#[test]
fn an_unmeasured_pane_has_no_height_in_points() {
    let pane = PaneMetrics::new(8.0, 18.0, 0.0, 0.0);

    assert_eq!(panel_size(&spec("working"), &pane).height_points, None);
    assert_eq!(height_points(grid(10, 3), &pane), None);
}

#[test]
fn pane_frames_merge_only_what_the_other_has() {
    let frame = |x: f64| HudPaneFrame {
        x,
        y: 0.0,
        width: 10.0,
        height: 10.0,
    };
    let mut frames = HudPaneFrames {
        left: Some(frame(1.0)),
        right: Some(frame(2.0)),
        detail: None,
    };

    frames.merge(&HudPaneFrames {
        right: Some(frame(3.0)),
        detail: Some(frame(4.0)),
        ..HudPaneFrames::default()
    });

    assert_eq!(frames.pane(false), Some(frame(1.0)));
    assert_eq!(frames.pane(true), Some(frame(3.0)));
    assert_eq!(frames.detail, Some(frame(4.0)));
}

#[test]
fn a_long_word_is_split_between_clusters() {
    for cluster in CLUSTERS {
        let composed: String = cluster.nfc().collect();
        let size = cells::count(&composed);
        let word = format!("x{}", cluster.repeat(30));
        for columns in size..MAX_COLUMNS {
            let rows = wrap(&word, columns);
            assert_eq!(rows.concat(), format!("x{}", composed.repeat(30)));
            for row in &rows {
                whole(row.trim_start_matches('x'), &composed);
                assert!(cells::count(row) <= columns, "{row} in {columns}");
            }
        }
    }
}

#[test]
fn a_text_without_spaces_fills_its_rows_and_a_wide_character_never_stands_in_half() {
    let message = "ホストから応答がありません";

    assert_eq!(wrap(message, 10), ["ホストから", "応答があり", "ません"]);
    assert_eq!(wrap(message, 11), wrap(message, 10));
    assert_eq!(wrap("a応答 b", 4), ["a応", "答 b"]);
}

#[test]
fn a_character_wider_than_the_row_has_one_of_its_own_and_a_panel_cuts_it_to_an_ellipsis() {
    assert_eq!(wrap("a応👍🏽b", 1), ["a", "応", "👍🏽", "b"]);
    for hud in [spec("a応👍🏽b"), markdown("a応👍🏽b")] {
        assert_eq!(rows_inside(&hud, 1), "a……b");
    }
    assert_eq!(wrap("cafe\u{301}", 1), ["c", "a", "f", "é"]);
}

/// What a frame draws: the column where each row starts, and its text.
fn drawn(frame: &str) -> Vec<(usize, String)> {
    frame
        .split("\u{1B}[E")
        .map(|row| {
            let left = row
                .split("\u{1B}[")
                .find_map(|code| code.split_once('C')?.0.parse().ok())
                .unwrap_or(0);
            (left, crate::terminal_text::stripping_escapes(row).into_owned())
        })
        .filter(|(_, text)| !text.is_empty())
        .collect()
}

/// `text` as a plain and as a markdown message, each without and with a spinner of one cell.
fn kinds(text: &str) -> [HudSpec; 4] {
    let spinning = |message: HudSpec| HudSpec {
        spinner: Some(HudSpinner::Dot),
        ..message
    };
    [
        spec(text),
        markdown(text),
        spinning(spec(text)),
        spinning(markdown(text)),
    ]
}

/// Each row of `hud` in a panel of `columns` is inside it, and a plain one in its center; the text of all rows.
fn rows_inside(hud: &HudSpec, columns: usize) -> String {
    let body = rendered_body(hud, grid(columns, 300), 1);
    let rows = drawn(&Painter::new().tick(&body).output.unwrap());
    for (left, row) in &rows {
        let width = cells::count(row);
        assert!(left + width <= columns, "{row:?} at {left} in {columns}");
        assert!(hud.markdown || *left == (columns - width) / 2, "{row:?} in {columns}");
    }
    rows.into_iter().map(|(_, row)| row).collect()
}

#[test]
fn a_panel_of_any_width_holds_each_row_and_the_whole_text() {
    for text in [
        "ホストから応答がありませんでした。 もう一度お試しください",
        "👨\u{200d}👩\u{200d}👧 deploy 👍🏽👍🏽 🇺🇸🇯🇵 1️⃣ ❤\u{fe0f}❤ done",
        "中文 mixed 한국어 with words",
        "abcdefgh \u{93f}abcdefgh",
        "plain words and averyveryverylongwordthatissplit",
    ] {
        for hud in kinds(text) {
            let hud = HudSpec {
                detail: Some(text.to_owned()),
                ..hud
            };
            for columns in 1..=60 {
                let shown = rows_inside(&hud, columns).replace([' ', '\u{a0}', '●'], "");
                if columns > 1 || text.is_ascii() {
                    assert_eq!(shown, text.replace(' ', "").repeat(2), "{columns}");
                }
            }
        }
    }
}

#[test]
fn a_wide_character_beside_a_prefix_is_whole_in_each_panel_with_room_for_the_two() {
    let glyph = HudSpinner::Dot.frames()[0];
    for (source, text, least) in [
        ("- 日本 ab", "日本ab", 4),
        ("> 日本 ab", "日本ab", 4),
        ("```\n日本 ab\n```", "日本ab", 4),
        ("10. 日本 ab", "10.日本ab", 6),
        ("- a\n  - 日本", "a日本", 6),
    ] {
        for spinner in [None, Some(HudSpinner::Dot)] {
            let hud = HudSpec {
                spinner,
                ..markdown(source)
            };
            for columns in least..=60 {
                let rows = rows_inside(&hud, columns);
                let spins = spinner.is_some() && columns >= least + SPINNER_WIDTH;
                assert_eq!(rows.contains(glyph), spins, "{columns} {source:?}");
                let shown = rows.replace([' ', '\u{a0}', '●', '•', '│'], "");
                assert_eq!(shown, text, "{columns} {source:?}");
            }
            assert!(rows_inside(&hud, least - 1).contains('…'), "{source:?}");
        }
    }
    assert_eq!(rows_inside(&markdown("- ab"), 5), "……");
}

#[test]
fn a_wide_character_comes_before_the_padding_and_the_spinner_of_a_panel_of_few_columns() {
    let glyph = HudSpinner::Bar.frames()[0];
    for message in [spec("応答"), markdown("応答")] {
        let hud = HudSpec {
            spinner: Some(HudSpinner::Bar),
            ..message
        };
        for (columns, expected) in [
            (1, ["…".to_owned(), "…".to_owned()]),
            (2, ["応".to_owned(), "答".to_owned()]),
            (3, ["応".to_owned(), "答".to_owned()]),
            (4, [format!("{glyph} 応"), "答".to_owned()]),
        ] {
            let body = rendered_body(&hud, grid(columns, 9), 1);
            let rows = drawn(&Painter::new().tick(&body).output.unwrap());
            let shown: Vec<&str> = rows.iter().map(|(_, row)| row.trim()).collect();
            assert_eq!(shown, expected, "{columns} {}", hud.markdown);
        }
    }
}

/// The body a plain `spec` gets in `pane`, as the painter reads it: the grid of its header and its rows.
fn painted(spec: &HudSpec, pane: &PaneMetrics) -> (Grid, Vec<String>) {
    let size = panel_size(spec, pane);
    let taken = HudPanelSize {
        width_percent: clamp_size_percent_for(size.width_percent, spec),
        ..size
    };
    let grid = paint_grid(spec, &taken, pane);
    let rows = rendered_body(spec, grid, 1)
        .lines()
        .skip(1)
        .map(str::to_owned)
        .collect();
    (grid, rows)
}

/// A measured pane `columns` cells wide, tall enough for any message.
fn pane_of(columns: u32) -> PaneMetrics {
    padded(8.0, 18.0, f64::from(columns) * 8.0, 4000.0)
}

const LONG: &str = "Attach Remote: not attached: hint-gone (unavailable on origin); if a split is hidden there, show it and \
                    attach that companion on its own";

#[test]
fn a_plain_message_keeps_each_word_whole_in_a_panel_narrower_than_its_row() {
    let detailed = HudSpec {
        detail: Some("Restore sessions to Live sessions and restart ngterm".to_owned()),
        ..spec(LONG)
    };
    let text = format!("{LONG} {}", detailed.detail.as_deref().unwrap());

    for columns in 30..=100 {
        let (grid, rows) = painted(&detailed, &pane_of(columns));

        for row in &rows {
            assert!(
                cells::count(row) <= grid.columns - HORIZONTAL_PADDING * 2,
                "{row:?} in {grid:?}"
            );
        }
        assert_eq!(
            rows.join(" ").split_whitespace().collect::<Vec<_>>(),
            text.split(' ').collect::<Vec<_>>()
        );
        assert_eq!(grid.rows, rows.len() + VERTICAL_PADDING * 2, "{columns}");
    }
}

#[test]
fn a_pane_wide_enough_for_the_longest_row_changes_no_row() {
    let message = vec!["word"; 30].join(" ");
    let expected = [["word"; 12].join(" "), ["word"; 12].join(" "), ["word"; 6].join(" ")];

    for columns in 84..300 {
        assert_eq!(painted(&spec(&message), &pane_of(columns)).1, expected, "{columns}");
    }
    let wide = HudSpec {
        size_percent: Some(MAX_SIZE_PERCENT),
        ..spec(&message)
    };
    assert_eq!(
        painted(&wide, &pane_of(300)).1,
        expected,
        "a caller's width widens the panel alone"
    );
}

#[test]
fn a_plain_message_wraps_at_the_width_the_caller_gave_its_panel() {
    let sized = HudSpec {
        size_percent: Some(20),
        ..spec("one two three four five six seven")
    };

    // 20% of 100 cells, less the terminal's padding and the frame's
    assert_eq!(
        painted(&sized, &pane_of(100)),
        (
            grid(18, 5),
            vec![
                "one two three".to_owned(),
                "four five six".to_owned(),
                "seven".to_owned()
            ]
        )
    );
}

#[test]
fn a_spinner_takes_its_cells_from_the_rows_of_a_narrow_panel() {
    let message = vec!["word"; 20].join(" ");
    for columns in 30..=100 {
        let spinning = HudSpec {
            spinner: Some(HudSpinner::Bar),
            ..spec(&message)
        };

        let (grid, rows) = painted(&spinning, &pane_of(columns));

        let widest = rows.iter().map(|row| cells::count(row)).max().unwrap();
        assert!(
            widest + SPINNER_WIDTH + HORIZONTAL_PADDING * 2 <= grid.columns,
            "{columns}"
        );
        assert_eq!(grid.rows, rows.len() + VERTICAL_PADDING * 2, "{columns}");
    }
}

#[test]
fn a_word_longer_than_a_narrow_row_is_split_and_a_run_of_spaces_is_one() {
    let (grid, rows) = painted(&spec(&format!("to  {}   it   now", "x".repeat(50))), &pane_of(40));

    assert_eq!(grid.columns, 30);
    assert_eq!(
        rows,
        ["to".to_owned(), "x".repeat(26), "x".repeat(24), "it now".to_owned()]
    );
}

#[test]
fn a_narrow_row_ends_between_clusters() {
    for cluster in CLUSTERS {
        let composed: String = cluster.nfc().collect();
        let message = format!("{} tail", cluster.repeat(20));
        for columns in 30..=60 {
            let (grid, rows) = painted(&spec(&message), &pane_of(columns));

            let (tail, words) = rows.split_last().unwrap();
            let words = [words.concat(), tail.trim_end_matches("tail").trim_end().to_owned()].concat();
            assert_eq!(words, composed.repeat(20), "{columns}");
            for row in &rows {
                whole(row.trim_end_matches("tail").trim_end(), &composed);
                assert!(
                    cells::count(row) <= grid.columns - HORIZONTAL_PADDING * 2,
                    "{row} in {grid:?}"
                );
            }
        }
    }
}

#[test]
fn an_unmeasured_pane_wraps_a_plain_message_at_the_longest_row() {
    let message = vec!["word"; 20].join(" ");
    for pane in [PaneMetrics::default(), PaneMetrics::new(8.0, 18.0, 0.0, 0.0)] {
        let (grid, rows) = painted(&spec(&message), &pane);

        assert_eq!(rows, [["word"; 12].join(" "), ["word"; 8].join(" ")]);
        assert_eq!(grid, boxed(&spec(&message)));
    }
}

#[test]
fn the_rows_painted_are_the_rows_the_panel_was_measured_for() {
    let spinning = HudSpec {
        spinner: Some(HudSpinner::Bar),
        ..spec(LONG)
    };
    for message in [spec(LONG), spinning, markdown(LONG)] {
        for cell in [7.0, 7.8, 8.4, 9.033_203_125] {
            for width in 200..1400 {
                let pane = padded(cell, 18.0, f64::from(width), 4000.0);
                let measured = box_for(&message, wrap_columns(&message, &pane));

                let (grid, rows) = painted(&message, &pane);

                assert_eq!(
                    rows.len() + VERTICAL_PADDING * 2,
                    measured.rows,
                    "{width} at {cell}: {grid:?}"
                );
            }
        }
    }
}

#[test]
fn a_width_a_hair_under_its_whole_cells_keeps_the_last_word_on_its_row() {
    // 64% of 205 points less the padding is 15.999999999999998 cells of 7.2
    let (painted, rows) = painted(&spec("eleven cells"), &padded(7.2, 18.0, 205.0, 1000.0));

    assert_eq!((painted, rows), (grid(16, 3), vec!["eleven cells".to_owned()]));
}

/// A measured pane of `columns` x `rows` cells with no padding.
fn short_pane(columns: u32, rows: u32) -> PaneMetrics {
    PaneMetrics::new(8.0, 18.0, f64::from(columns) * 8.0, f64::from(rows) * 18.0)
}

#[test]
fn a_plain_body_higher_than_its_panel_shows_its_first_rows_and_counts_the_others() {
    let detailed = HudSpec {
        detail: Some("Restore sessions to Live sessions and restart ngterm".to_owned()),
        ..spec(LONG)
    };
    let spinning = HudSpec {
        spinner: Some(HudSpinner::Dot),
        ..detailed.clone()
    };
    for hud in [&detailed, &spinning] {
        let (_, whole) = painted(hud, &short_pane(40, 200));
        let mut cut_panels = 0;
        for height in 2..40 {
            let (grid, rows) = painted(hud, &short_pane(40, height));
            let frame = Painter::new().tick(&rendered_body(hud, grid, 1)).output.unwrap();

            assert!(frame.matches("\x1b[E").count() < grid.rows, "{rows:?} in {grid:?}");
            if whole.len() <= grid.rows {
                assert_eq!(rows, whole, "{grid:?}");
                continue;
            }
            cut_panels += 1;
            let (last, first) = rows.split_last().unwrap();
            assert_eq!(rows.len(), grid.rows);
            assert_eq!(first, &whole[..first.len()]);
            assert_eq!(last, &format!("\x1b[2m… {} more\x1b[22m", whole.len() - first.len()));
        }
        assert!(cut_panels > 1);
    }
}

#[test]
fn the_count_of_hidden_rows_is_centered_dimmed_and_cut_inside_a_narrow_panel() {
    let message = spec("one\ntwo\nthree\nfour");
    let frame = |columns: usize| {
        let body = rendered_body(&message, grid(columns, 3), 1);
        Painter::new().tick(&body).output.unwrap()
    };

    let wide = frame(20);
    assert!(
        wide.ends_with("\x1b[8Ctwo\x1b[E\x1b[6C\x1b[2m… 2 more\x1b[22m\x1b[0m"),
        "{wide:?}"
    );
    let narrow = frame(9);
    assert!(narrow.ends_with("\x1b[2C\x1b[2m… 2 \x1b[22m…\x1b[0m"), "{narrow:?}");
}

#[test]
fn rows_that_need_the_padding_of_a_full_panel_stay_whole() {
    let body = rendered_body(&spec("one\ntwo\nthree"), grid(20, 3), 1);

    assert_eq!(body.lines().skip(1).collect::<Vec<_>>(), ["one", "two", "three"]);
}
