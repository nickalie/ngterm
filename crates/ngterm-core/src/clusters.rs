//! Cuts of a shown text that leave each grapheme cluster whole: a flag, a joined emoji or a letter with its marks is
//! there or it is not.

use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation as _};

/// The start of `text` that fits `max` bytes. A first cluster that is too long alone is cut between characters.
#[must_use]
pub fn within_bytes(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let end = text.floor_char_boundary(max);
    let mut cursor = GraphemeCursor::new(end, text.len(), true);
    let start = match cursor.is_boundary(text, 0) {
        Ok(false) => cursor.prev_boundary(text, 0).ok().flatten().unwrap_or(0),
        _ => end,
    };
    &text[..if start > 0 { start } else { end }]
}

/// The start of `text` that fits `max` characters: empty when its first cluster is longer.
#[must_use]
pub fn within_chars(text: &str, max: usize) -> &str {
    let mut count = 0;
    let end = text
        .graphemes(true)
        .take_while(|cluster| {
            count += cluster.chars().count();
            count <= max
        })
        .map(str::len)
        .sum();
    &text[..end]
}

/// The first `max` clusters of `text`; `None` when it has no more than these.
#[must_use]
pub fn first(text: &str, max: usize) -> Option<&str> {
    text.grapheme_indices(true).nth(max).map(|(end, _)| &text[..end])
}

/// `text` with an ellipsis between its first `head` and its last `tail` clusters; whole when the ellipsis would take
/// the place of one cluster or of none.
#[must_use]
pub fn middle(text: &str, head: usize, tail: usize) -> String {
    let clusters: Vec<&str> = text.graphemes(true).collect();
    if clusters.len() <= head + tail + 1 {
        return text.to_owned();
    }
    [&clusters[..head], &["…"], &clusters[clusters.len() - tail..]]
        .concat()
        .concat()
}

/// Removes the last cluster of `text`; `false` when it is empty.
pub fn pop(text: &mut String) -> bool {
    let last = text.grapheme_indices(true).next_back().map(|(start, _)| start);
    text.truncate(last.unwrap_or(0));
    last.is_some()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// One cluster of each type: a flag, a joined emoji, a skin tone, a keycap, a letter with its mark, a syllable of
    /// jamo and an Indic cluster.
    pub(crate) const CLUSTERS: [&str; 7] = [
        "\u{1f1fa}\u{1f1f8}",
        "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}",
        "\u{1f44d}\u{1f3fd}",
        "1\u{fe0f}\u{20e3}",
        "e\u{301}",
        "\u{1112}\u{1161}\u{11ab}",
        "\u{915}\u{94d}\u{937}\u{93f}",
    ];

    /// How many whole `cluster`s `text` is; a part of one fails.
    pub(crate) fn whole(text: &str, cluster: &str) -> usize {
        let count = text.matches(cluster).count();
        assert_eq!(text, cluster.repeat(count), "a part of {cluster:?}");
        count
    }

    #[test]
    fn a_limit_in_bytes_or_characters_keeps_the_whole_clusters_that_fit() {
        for cluster in CLUSTERS {
            let text = cluster.repeat(9);
            let chars = cluster.chars().count();
            for max in cluster.len()..text.len() + 3 {
                assert_eq!(
                    whole(within_bytes(&text, max), cluster),
                    (max / cluster.len()).min(9),
                    "{max} bytes"
                );
            }
            for max in 0..chars * 9 + 3 {
                assert_eq!(
                    whole(within_chars(&text, max), cluster),
                    (max / chars).min(9),
                    "{max} characters"
                );
            }
        }
    }

    #[test]
    fn a_first_cluster_over_the_limit_in_bytes_is_cut_between_characters() {
        let stacked = format!("n{}", "\u{301}".repeat(9));
        assert_eq!(within_bytes(&stacked, 6), "n\u{301}\u{301}");
        assert_eq!(within_bytes(&stacked, 0), "");
        assert_eq!(within_chars(&stacked, 6), "");
    }

    #[test]
    fn clusters_are_counted_removed_and_cut_in_the_middle_whole() {
        for cluster in CLUSTERS {
            let text = cluster.repeat(9);
            assert_eq!(first(&text, 9), None);
            assert_eq!(first(&text, 4), Some(cluster.repeat(4).as_str()));
            assert_eq!(middle(&text, 4, 4), text);
            assert_eq!(
                middle(&text, 2, 3),
                format!("{}…{}", cluster.repeat(2), cluster.repeat(3))
            );
            let mut popped = text;
            assert!(pop(&mut popped));
            assert_eq!(popped, cluster.repeat(8));
        }
        assert!(!pop(&mut String::new()));
    }
}
