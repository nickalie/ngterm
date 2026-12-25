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
    use super::*;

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
