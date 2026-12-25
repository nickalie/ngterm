//! The part of a long text that its place on screen can show. A text system shapes a line whole before it cuts it to its
//! width, and a character with no font costs a search through every font, so a name of 1000 such characters stops the
//! app for a part of a second.

use std::ops::Range;

use gpui_kit::{Font, SharedString, TruncateFrom, Window, px};
use unicode_segmentation::UnicodeSegmentation as _;

/// A text of at most this many bytes is shaped whole.
const WHOLE_BYTES: usize = 256;
/// The room past the place's width: a line can come out narrower than the sum of its characters.
const SLACK: f32 = 1.1;

/// `text` for a place `width` wide that cuts its line with an ellipsis: whole, or its start with an ellipsis when the
/// rest cannot show.
#[must_use]
pub fn fitted(text: &SharedString, width: f32, size: f32, font: &Font, window: &Window) -> SharedString {
    if text.len() <= WHOLE_BYTES {
        return text.clone();
    }
    let clusters: Vec<&str> = text.graphemes(true).collect();
    // a joined emoji is about as wide as its first character, not as the sum of them
    let bases: String = clusters.iter().filter_map(|cluster| cluster.chars().next()).collect();
    let cut = window
        .text_system()
        .line_wrapper(font.clone(), px(size))
        .should_truncate_line(&bases, px(width * SLACK), "…", TruncateFrom::End);
    match cut {
        Some(cut) => {
            let kept = bases[..cut].chars().count();
            format!("{}…", clusters[..kept].concat()).into()
        }
        None => text.clone(),
    }
}

/// The part of `range`, bytes of `whole`, that `fitted` still shows; `None` when it shows none of it.
#[must_use]
pub fn visible_range(range: Range<usize>, whole: &str, fitted: &str) -> Option<Range<usize>> {
    if fitted == whole {
        return Some(range);
    }
    let kept = fitted.len().saturating_sub('…'.len_utf8());
    let range = range.start..range.end.min(kept);
    (!range.is_empty()).then_some(range)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fits(text: &str, width: f32, cx: &mut gpui_kit::TestAppContext) -> String {
        let cx = cx.add_empty_window();
        cx.update(|window, _| {
            let font = window.text_style().font();
            fitted(&text.to_owned().into(), width, 13.0, &font, window).to_string()
        })
    }

    #[gpui_kit::test]
    fn a_long_text_keeps_only_what_its_place_can_show(cx: &mut gpui_kit::TestAppContext) {
        let long = "漢".repeat(1000);
        let kept = fits(&long, 200.0, cx);
        let start = kept.strip_suffix('…').expect("an ellipsis ends the cut text");
        assert!(long.starts_with(start));
        let count = start.chars().count();
        assert!((10..40).contains(&count), "{count} characters for a width of 200");
    }

    #[gpui_kit::test]
    fn a_text_that_is_short_or_fits_stays_whole(cx: &mut gpui_kit::TestAppContext) {
        let short = "n".repeat(WHOLE_BYTES);
        assert_eq!(fits(&short, 10.0, cx), short, "the line's own ellipsis cuts it");
        let long = "n".repeat(400);
        assert_eq!(fits(&long, 100_000.0, cx), long);
    }

    #[gpui_kit::test]
    fn a_joined_emoji_stays_whole_and_counts_as_one_character(cx: &mut gpui_kit::TestAppContext) {
        let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
        let kept = fits(&family.repeat(200), 200.0, cx);
        let start = kept.strip_suffix('…').expect("an ellipsis ends the cut text");
        assert!(start.len().is_multiple_of(family.len()), "no family is split");
        assert_eq!(
            start.len() / family.len(),
            fits(&"\u{1f468}".repeat(200), 200.0, cx).chars().count() - 1
        );
    }

    #[test]
    fn a_highlight_stops_where_the_shown_text_stops() {
        assert_eq!(visible_range(2..5, "abcdefghij", "abcdefghij"), Some(2..5));
        let whole = "a".repeat(300);
        let shown = format!("{}…", "a".repeat(20));
        assert_eq!(visible_range(2..5, &whole, &shown), Some(2..5));
        assert_eq!(visible_range(18..25, &whole, &shown), Some(18..20));
        assert_eq!(visible_range(20..25, &whole, &shown), None);
        assert_eq!(visible_range(200..205, &whole, &shown), None);
    }
}
