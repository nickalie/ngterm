//! The part of a long text that its place on screen can show. A text system shapes a line whole before it cuts it to its
//! width, and a character with no font costs a search through every font, so a name of 1000 such characters stops the
//! app for a part of a second.

use std::ops::Range;

use gpui_kit::{Font, SharedString, TruncateFrom, Window, px};

/// A text of at most this many bytes is shaped whole.
const WHOLE_BYTES: usize = 256;
/// The first try's room, in widths of the place: a little more than one, since a line comes out narrower than the sum
/// of its characters.
const FIRST_ROOM: f32 = 1.1;
/// How much wider than its place a start must be. GPUI cuts a line, and adds the ellipsis, only when the whole points of
/// its width are more than the place, and the place can be a part of a point wider than `width`.
const CUT_MARGIN: f32 = 2.0;

/// `text` for a place at most `width` wide that cuts its line itself: whole, or a start of it that is wider than the
/// place, so the place shows what it would show of the whole text.
#[must_use]
pub fn fitted(text: &SharedString, width: f32, size: f32, font: &Font, window: &Window) -> SharedString {
    if text.len() <= WHOLE_BYTES {
        return text.clone();
    }
    let filled = width.max(0.0) + CUT_MARGIN;
    let mut room = filled * FIRST_ROOM;
    loop {
        let cut = window
            .text_system()
            .line_wrapper(font.clone(), px(size))
            .should_truncate_line(text, px(room), "", TruncateFrom::End);
        let Some(cut) = cut else {
            return text.clone();
        };
        let start = SharedString::from(text[..cut].to_owned());
        // joined letters and emoji are much narrower than the sum of their characters, so only the shaped width tells
        if text_width(window, &start, size, font.clone()) > filled {
            return start;
        }
        room = room.max(size) * 2.0;
    }
}

/// How wide `text` is on one line.
#[must_use]
pub fn text_width(window: &Window, text: &SharedString, size: f32, font: Font) -> f32 {
    let mut run = window.text_style().to_run(text.len());
    run.font = font;
    let line = window.text_system().layout_line(text.clone(), px(size), &[run], None);
    f32::from(line.width)
}

/// The part of `range` that the first `shown` bytes of its text hold; `None` when they hold none of it.
#[must_use]
pub fn visible_range(range: Range<usize>, shown: usize) -> Option<Range<usize>> {
    let range = range.start..range.end.min(shown);
    (!range.is_empty()).then_some(range)
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Arc;

    use gpui_kit::{IndentAdjustment, LineFragment, TextRun, WrapBoundary};
    use unicode_segmentation::UnicodeSegmentation as _;

    use super::*;
    use crate::sidebar::tests::ShapedFonts;

    /// What a place of `width` shows of `text`: GPUI's own cut.
    pub(crate) fn shown(text: &str, width: f32, size: f32, font: &Font, window: &Window) -> String {
        let mut wrapper = window.text_system().line_wrapper(font.clone(), px(size));
        let runs = [window.text_style().to_run(text.len())];
        let (line, _) = wrapper.truncate_line(text.to_owned().into(), px(width), "…", &runs, TruncateFrom::End);
        line.to_string()
    }

    fn fits(text: &str, width: f32, cx: &mut gpui_kit::TestAppContext) -> String {
        let cx = cx.add_empty_window();
        cx.update(|window, _| {
            let font = window.text_style().font();
            fitted(&text.to_owned().into(), width, 13.0, &font, window).to_string()
        })
    }

    #[gpui_kit::test]
    fn a_place_shows_the_same_cut_of_a_long_text_and_of_its_start(cx: &mut gpui_kit::TestAppContext) {
        let cx = cx.add_empty_window();
        cx.update(|window, _| {
            let font = window.text_style().font();
            for long in ["n".repeat(1000), "漢".repeat(1000), "😀n".repeat(500)] {
                for width in (-10_i16..300).map(f32::from) {
                    let start = fitted(&long.clone().into(), width, 13.0, &font, window);
                    let count = start.chars().count();
                    assert!(count < 60, "{count} characters for a width of {width}");
                    for place in [width.max(0.0), width.max(0.0) + 0.5] {
                        let line = shown(&start, place, 13.0, &font, window);
                        assert!(line.ends_with('…'), "{line} in a place of {place}");
                        assert_eq!(line, shown(&long, place, 13.0, &font, window), "in a place of {place}");
                    }
                }
            }
        });
    }

    /// One cluster of each type, with its name.
    const CLUSTERS: [(&str, &str); 7] = [
        ("flag", "\u{1f1fa}\u{1f1f8}"),
        ("joined emoji", "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}"),
        ("skin tone", "\u{1f44d}\u{1f3fd}"),
        ("keycap", "1\u{fe0f}\u{20e3}"),
        ("letter with marks", "e\u{301}\u{323}"),
        ("jamo", "\u{1112}\u{1161}\u{11ab}"),
        ("Indic", "\u{915}\u{94d}\u{937}\u{93f}"),
    ];

    /// The clusters of each type alone, after one letter, and between words.
    fn cluster_texts() -> impl Iterator<Item = (&'static str, String)> {
        CLUSTERS.into_iter().flat_map(|(name, cluster)| {
            [
                (name, cluster.repeat(40)),
                (name, format!("n{}", cluster.repeat(40))),
                (name, format!("one {cluster} two {cluster}{cluster}, ").repeat(6)),
            ]
        })
    }

    /// Fails when `part`, cut out of `text` at `start`, begins or ends inside a cluster.
    fn assert_whole(text: &str, start: usize, part: &str, place: &str) {
        let edges = [start, start + part.len()];
        let whole = |edge: &usize| *edge == text.len() || text.grapheme_indices(true).any(|(at, _)| at == *edge);
        assert!(edges.iter().all(whole), "{part:?} of {text:?}, {place}");
    }

    /// `text` as a place of `width` and `lines` lines shows it, and its runs: one run for each of its characters.
    fn cut(text: &str, width: f32, lines: usize, from: TruncateFrom, window: &Window) -> (String, Vec<TextRun>) {
        let style = window.text_style();
        let runs: Vec<TextRun> = text.chars().map(|c| style.to_run(c.len_utf8())).collect();
        let mut wrapper = window.text_system().line_wrapper(style.font(), px(13.0));
        let (line, runs) = wrapper.truncate_wrapped_line(text.to_owned().into(), px(width), lines, "…", &runs, from);
        (line.to_string(), runs.into_owned())
    }

    #[gpui_kit::test]
    fn no_width_shows_a_part_of_a_cluster(cx: &mut gpui_kit::TestAppContext) {
        let cx = cx.add_empty_window();
        cx.update(|window, _| {
            for (name, text) in cluster_texts() {
                for width in (0_u16..700).map(f32::from) {
                    for (from, lines) in [
                        (TruncateFrom::End, 1),
                        (TruncateFrom::End, 2),
                        (TruncateFrom::End, 3),
                        (TruncateFrom::Middle, 1),
                        (TruncateFrom::Start, 1),
                    ] {
                        let place = format!("{name}, {from:?}, {lines} lines of {width}");
                        let (line, runs) = cut(&text, width, lines, from, window);
                        assert_eq!(runs.iter().map(|run| run.len).sum::<usize>(), line.len(), "{place}");
                        let Some((start, end)) = line.split_once('…') else {
                            assert_eq!(line, text, "{place}");
                            continue;
                        };
                        assert!(text.starts_with(start) && text.ends_with(end), "{line:?}, {place}");
                        assert_whole(&text, 0, start, &place);
                        assert_whole(&text, text.len() - end.len(), end, &place);
                    }
                }
            }
        });
    }

    #[gpui_kit::test]
    fn the_start_of_a_long_text_of_clusters_shows_what_the_text_shows(cx: &mut gpui_kit::TestAppContext) {
        let cx = cx.add_empty_window();
        cx.update(|window, _| {
            let font = window.text_style().font();
            for (name, cluster) in CLUSTERS {
                let long = cluster.repeat(200);
                for width in (0_u16..300).map(f32::from) {
                    let start = fitted(&long.clone().into(), width, 13.0, &font, window);
                    assert!(start.len() < long.len(), "{name} in {width}");
                    assert_whole(&long, 0, &start, name);
                    assert_eq!(
                        shown(&start, width, 13.0, &font, window),
                        shown(&long, width, 13.0, &font, window),
                        "{name} in {width}"
                    );
                }
            }
        });
    }

    #[gpui_kit::test]
    fn a_cut_of_single_characters_stays_at_the_last_one_that_fits(cx: &mut gpui_kit::TestAppContext) {
        let cx = cx.add_empty_window();
        cx.update(|window, _| {
            // each character of the test's text system is 7.8 wide, and the ellipsis too
            let text = "abcdefghij";
            for (from, lines, expected) in [
                (TruncateFrom::End, 1, "abcd…"),
                (TruncateFrom::Start, 1, "…ghij"),
                (TruncateFrom::Middle, 1, "ab…j"),
                (TruncateFrom::End, 2, "abcdefghij"),
            ] {
                assert_eq!(cut(text, 40.0, lines, from, window).0, expected, "{from:?}, {lines}");
            }
            assert_eq!(cut("abcdefghijklm", 40.0, 2, TruncateFrom::End, window).0, "abcdefghi…");
        });
    }

    #[gpui_kit::test]
    fn the_end_of_a_cut_keeps_punctuation_that_is_a_part_of_a_cluster(cx: &mut gpui_kit::TestAppContext) {
        let cx = cx.add_empty_window();
        cx.update(|window, _| {
            // U+0600 is one cluster with the character after it
            for (text, width, lines, expected) in [
                ("ab\u{600}. , cdefghijklmnopq", 60.0, 1, "ab\u{600}.…"),
                ("abcd \u{600}. ,efghijkl", 40.0, 2, "abcd \u{600}.…"),
                ("ab\n\u{600}. ,e\nmore", 40.0, 2, "ab\n\u{600}.…"),
            ] {
                assert_eq!(
                    cut(text, width, lines, TruncateFrom::End, window).0,
                    expected,
                    "{text:?}"
                );
            }
        });
    }

    #[gpui_kit::test]
    fn a_line_break_after_a_cluster_cuts_before_it_when_the_ellipsis_has_no_room(cx: &mut gpui_kit::TestAppContext) {
        let cx = cx.add_empty_window();
        cx.update(|window, _| {
            // the second line is 46.8 wide, and 54.6 with the ellipsis
            let text = "ab\ncd\u{1f1fa}\u{1f1f8}\nmore";
            for (width, expected) in [(50.0, "ab\ncd…"), (55.0, "ab\ncd\u{1f1fa}\u{1f1f8}…")] {
                assert_eq!(cut(text, width, 2, TruncateFrom::End, window).0, expected, "{width}");
            }
        });
    }

    #[gpui_kit::test]
    fn a_text_cut_after_some_lines_takes_no_more_lines(cx: &mut gpui_kit::TestAppContext) {
        let cx = cx.add_empty_window();
        cx.update(|window, _| {
            let font = window.text_style().font();
            let marked = ("space with a mark", "ab \u{301}c ".repeat(20));
            for (name, text) in cluster_texts().chain([marked]) {
                // no width is an exact sum of characters, which the two walks can round apart
                for width in (70_u16..300).map(|width| f32::from(width) + 0.5) {
                    for lines in 2..5 {
                        let (line, _) = cut(&text, width, lines, TruncateFrom::End, window);
                        let mut wrapper = window.text_system().line_wrapper(font.clone(), px(13.0));
                        let taken = 1 + wrapper
                            .wrap_line(&[LineFragment::text(&line)], px(width), IndentAdjustment::SameIndent)
                            .count();
                        assert!(
                            taken <= lines,
                            "{name}: {line:?} takes {taken} lines of {width}, not {lines}"
                        );
                    }
                }
            }
            // an emoji wider than its line takes one line
            let family = CLUSTERS[1].1;
            let (line, _) = cut(&family.repeat(5), 40.0, 3, TruncateFrom::End, window);
            assert_eq!(line, format!("{}…", family.repeat(2)));
        });
    }

    /// The rows of `text` in a place of `width`: for each one, the start of each cluster that has a glyph in it.
    fn painted_rows(text: &str, width: f32, window: &Window) -> Vec<Vec<usize>> {
        let runs = [window.text_style().to_run(text.len())];
        let lines = window
            .text_system()
            .shape_text(text.to_owned().into(), px(13.0), &runs, Some(px(width)), None)
            .expect("shaped");
        let [line] = lines.as_slice() else {
            panic!("{text:?} has a line break");
        };
        let starts = cluster_starts(text);
        let mut rows = vec![Vec::new()];
        for (run_ix, run) in line.runs().iter().enumerate() {
            for (glyph_ix, glyph) in run.glyphs.iter().enumerate() {
                if line.wrap_boundaries().contains(&WrapBoundary { run_ix, glyph_ix }) {
                    rows.push(Vec::new());
                }
                let cluster = starts[starts.partition_point(|start| *start <= glyph.index) - 1];
                let row = rows.last_mut().expect("a row");
                if row.last() != Some(&cluster) {
                    row.push(cluster);
                }
            }
        }
        rows
    }

    fn cluster_starts(text: &str) -> Vec<usize> {
        text.grapheme_indices(true).map(|(start, _)| start).collect()
    }

    fn assert_rows_hold_whole_clusters(cx: &mut gpui_kit::TestAppContext) {
        let cx = cx.add_empty_window();
        cx.update(|window, _| {
            // no width is an exact sum of characters, which a walk can round up
            let widths = || (1_u16..200).map(|width| f32::from(width) + 0.5);
            for (name, text) in cluster_texts() {
                for width in widths() {
                    let rows = painted_rows(&text, width, window);
                    // a cluster in two rows is here two times
                    assert_eq!(rows.concat(), cluster_starts(&text), "{name} in {width}");
                }
            }
            for (name, cluster) in CLUSTERS {
                let text = cluster.repeat(40);
                let wide = text_width(window, &cluster.into(), 13.0, window.text_style().font());
                for width in widths() {
                    let fit = (1_u16..=40).take_while(|count| f32::from(*count) * wide < width);
                    let starts = cluster_starts(&text);
                    let full: Vec<_> = starts.chunks(fit.count().max(1)).collect();
                    assert_eq!(painted_rows(&text, width, window), full, "{name} in {width}");
                }
            }
        });
    }

    #[gpui_kit::test]
    fn no_line_starts_inside_a_cluster(cx: &mut gpui_kit::TestAppContext) {
        assert_rows_hold_whole_clusters(cx);
    }

    #[test]
    fn no_line_starts_inside_a_cluster_whose_last_character_is_drawn_first() {
        let text = Arc::new(ShapedFonts::default());
        let mut cx = gpui_kit::TestAppContext::build_with_text_system(gpui_kit::TestDispatcher::new(0), None, text);
        assert_rows_hold_whole_clusters(&mut cx);
    }

    #[gpui_kit::test]
    fn a_highlight_in_a_cut_text_marks_the_same_characters(cx: &mut gpui_kit::TestAppContext) {
        let cx = cx.add_empty_window();
        cx.update(|window, _| {
            for (name, cluster) in CLUSTERS {
                let text = format!("ab{cluster}match{}", cluster.repeat(40));
                let from = 2 + cluster.len();
                let plain = window.text_style();
                let bold = TextRun {
                    font: plain.font().bold(),
                    ..plain.to_run("match".len())
                };
                let runs = [
                    plain.to_run(from),
                    bold.clone(),
                    plain.to_run(text.len() - from - "match".len()),
                ];
                for width in (0_u16..300).map(f32::from) {
                    let mut wrapper = window.text_system().line_wrapper(plain.font(), px(13.0));
                    let (line, runs) =
                        wrapper.truncate_line(text.clone().into(), px(width), "…", &runs, TruncateFrom::End);
                    let kept = line.strip_suffix('…').expect("cut");
                    let mut at = 0;
                    let mut marked = String::new();
                    for run in runs.iter() {
                        if run.font == bold.font {
                            marked.push_str(&line[at..at + run.len]);
                        }
                        at += run.len;
                    }
                    let expected =
                        visible_range(from..from + "match".len(), kept.len()).map_or("", |range| &text[range]);
                    assert_eq!(marked.trim_end_matches('…'), expected, "{name} in {width}");
                }
            }
        });
    }

    #[gpui_kit::test]
    fn a_text_that_is_short_or_fits_stays_whole(cx: &mut gpui_kit::TestAppContext) {
        let short = "n".repeat(WHOLE_BYTES);
        assert_eq!(fits(&short, 10.0, cx), short, "the line's own ellipsis cuts it");
        let long = "n".repeat(400);
        assert_eq!(fits(&long, 100_000.0, cx), long);
    }

    #[test]
    fn a_highlight_stops_where_the_shown_text_stops() {
        assert_eq!(visible_range(2..5, 20), Some(2..5));
        assert_eq!(visible_range(18..25, 20), Some(18..20));
        assert_eq!(visible_range(20..25, 20), None);
        assert_eq!(visible_range(200..205, 20), None);
    }
}
