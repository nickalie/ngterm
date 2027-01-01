//! How many cells a terminal draws a text in, and where a row of it can end: libghostty-vt with grapheme clustering on
//! (mode 2027), which a HUD's panel always has. Port of Ghostty's `Terminal.print` (`src/terminal/Terminal.zig`) and
//! `graphemeWidthEffect` (`src/unicode/grapheme.zig`) at the libghostty-vt pin; `ngterm-term`'s `hud_cells` test holds
//! the two together.

use unicode_properties::{EmojiStatus, GeneralCategory, UnicodeEmoji as _, UnicodeGeneralCategory as _};
use unicode_segmentation::UnicodeSegmentation as _;
use unicode_width::{UnicodeWidthChar as _, UnicodeWidthStr as _};

/// A character the terminal draws whole, with the zero-width ones after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cluster<'a> {
    pub text: &'a str,
    /// At most two.
    pub cells: usize,
}

/// The cells `text` takes on one row.
#[must_use]
pub fn count(text: &str) -> usize {
    if text.is_ascii() {
        return text.len();
    }
    clusters(text).iter().map(|cluster| cluster.cells).sum()
}

/// The start of `text` that fits a row of `cells`, no cluster in part. Its first cluster is there even when it is
/// wider, so a loop that cuts rows ends.
#[must_use]
pub fn row(text: &str, cells: usize) -> &str {
    let mut used = 0;
    let end = clusters(text)
        .iter()
        .enumerate()
        .take_while(|(index, cluster)| {
            used += cluster.cells;
            *index == 0 || used <= cells
        })
        .map(|(_, cluster)| cluster.text.len())
        .sum();
    &text[..end]
}

/// `text` as the terminal breaks it up. That is by grapheme cluster, but a skin tone is its own cluster unless it
/// follows an emoji that takes one.
#[must_use]
pub fn clusters(text: &str) -> Vec<Cluster<'_>> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut open: Option<Open> = None;
    for (at, grapheme) in text.grapheme_indices(true) {
        for (offset, scalar) in grapheme.char_indices() {
            match open.as_mut() {
                Some(cluster) if offset > 0 && cluster.takes(scalar) => cluster.add(scalar),
                // the terminal drops a zero-width character that starts a cluster
                Some(_) if width(scalar) == 0 => {}
                _ => {
                    if let Some(ended) = open.replace(Open::new(scalar)) {
                        out.push(Cluster {
                            text: &text[start..at + offset],
                            cells: ended.cells,
                        });
                    }
                    start = at + offset;
                }
            }
        }
    }
    out.extend(open.map(|last| Cluster {
        text: &text[start..],
        cells: last.cells,
    }));
    out
}

/// The cluster at the cursor.
#[derive(Debug)]
struct Open {
    cells: usize,
    last: char,
    /// It started with a skin tone, which no emoji joins.
    tone: bool,
}

impl Open {
    fn new(scalar: char) -> Self {
        Self {
            cells: width(scalar),
            last: scalar,
            tone: is_tone(scalar),
        }
    }

    /// Whether `scalar`, of the same grapheme cluster by Unicode's rules, stays in this one.
    fn takes(&self, scalar: char) -> bool {
        // the terminal looks for a cluster only after a cell, and only for a character past Latin-1
        if self.cells == 0 || scalar <= '\u{ff}' {
            return false;
        }
        if is_tone(scalar) {
            return takes_tone(self.last) || is_prepend(self.last);
        }
        !(self.tone && scalar.is_emoji_char())
    }

    fn add(&mut self, scalar: char) {
        match scalar {
            '\u{fe0e}' | '\u{fe0f}' if !has_variations(self.last) => return,
            '\u{fe0e}' => self.cells = 1,
            '\u{fe0f}' => self.cells = 2,
            _ if width(scalar) > 0 && !is_prepend(scalar) => self.cells = 2,
            _ => {}
        }
        self.last = scalar;
    }
}

/// The cells of `scalar` alone (Ghostty's `Properties.width`).
fn width(scalar: char) -> usize {
    match scalar {
        // the terminal looks up no width in Latin-1; the next ones are uucode's choices (`Wcwidth` in `components.zig`)
        ..='\u{ff}' | '\u{17a4}' | '\u{17d8}' | '\u{a8fa}' | '\u{ff9e}'..='\u{ff9f}' => 1,
        '\u{115f}' | '\u{16d63}' | '\u{16d67}'..='\u{16d6a}' => 0,
        '\u{2e3a}'..='\u{2e3b}' | '\u{302e}'..='\u{302f}' | '\u{16ff0}'..='\u{16ff1}' | '\u{1f1e6}'..='\u{1f1ff}' => 2,
        _ => new_in_unicode_18(scalar).unwrap_or_else(|| match scalar.general_category() {
            GeneralCategory::NonspacingMark
            | GeneralCategory::EnclosingMark
            | GeneralCategory::LineSeparator
            | GeneralCategory::ParagraphSeparator => 0,
            GeneralCategory::SpacingMark => 1,
            _ => match scalar.width() {
                Some(cells @ 1..) => cells.min(2),
                _ => usize::from(is_prepend(scalar)),
            },
        }),
    }
}

/// The cells of the characters that Ghostty's tables (Unicode 18) have and the ones of the crates (17) have not, where
/// the two differ.
fn new_in_unicode_18(scalar: char) -> Option<usize> {
    match scalar {
        '\u{5c8}'..='\u{5c9}'
        | '\u{b53}'..='\u{b54}'
        | '\u{1ade}'..='\u{1adf}'
        | '\u{1aec}'..='\u{1af0}'
        | '\u{10ecb}'..='\u{10ecf}'
        | '\u{10ef0}'..='\u{10ef9}'
        | '\u{11df0}'
        | '\u{1d127}'..='\u{1d128}'
        | '\u{1d25b}'..='\u{1d25c}' => Some(0),
        '\u{18cd6}'..='\u{18cda}'
        | '\u{18d1f}'..='\u{18d20}'
        | '\u{18e00}'..='\u{19191}'
        | '\u{191a0}'..='\u{191d2}'
        | '\u{1b123}'..='\u{1b128}'
        | '\u{1b168}'
        | '\u{1f1ae}'
        | '\u{1f6d9}'
        | '\u{1f7da}'
        | '\u{1fa8b}'..='\u{1fa8d}'
        | '\u{1facc}'
        | '\u{1fadd}'
        | '\u{1faeb}'
        | '\u{1faf9}'..='\u{1fafa}' => Some(2),
        _ => None,
    }
}

fn is_tone(scalar: char) -> bool {
    matches!(scalar, '\u{1f3fb}'..='\u{1f3ff}')
}

fn takes_tone(scalar: char) -> bool {
    matches!(
        scalar.emoji_status(),
        EmojiStatus::EmojiModifierBase | EmojiStatus::EmojiPresentationAndModifierBase
    ) || matches!(scalar, '\u{1faf9}'..='\u{1fafa}')
}

/// Whether a character joins the one after it (`Grapheme_Cluster_Break=Prepend`), whatever that is.
fn is_prepend(scalar: char) -> bool {
    scalar > '\u{ff}' && [scalar, 'a'].iter().collect::<String>().graphemes(true).count() == 1
}

/// Whether Unicode's `emoji-variation-sequences.txt` has `scalar`: no variation selector changes another one.
fn has_variations(scalar: char) -> bool {
    let alone = scalar.width().unwrap_or(0);
    // the crate keeps these wide
    matches!(
        scalar,
        '\u{3030}' | '\u{303d}' | '\u{3297}' | '\u{3299}' | '\u{1f202}' | '\u{1f21a}' | '\u{1f22f}' | '\u{1f237}'
    ) || ['\u{fe0e}', '\u{fe0f}']
        .iter()
        .any(|selector| [scalar, *selector].iter().collect::<String>().width() != alone)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clusters::tests::CLUSTERS;

    #[test]
    fn a_cluster_takes_two_cells_at_most_and_a_mark_none() {
        // the rest of the characters are held to the terminal itself (ngterm-term's `hud_cells` test)
        assert_eq!(CLUSTERS.map(count), [2, 2, 2, 2, 1, 2, 2]);
        assert_eq!(
            [count(""), count("ab c"), count("日本"), count("❤"), count("❤\u{fe0f}")],
            [0, 4, 4, 1, 2]
        );
        assert_eq!(
            [count("\u{231a}\u{fe0e}"), count("x\u{fe0f}"), count("\u{301}")],
            [1, 1, 0]
        );
    }

    #[test]
    fn a_text_breaks_up_into_what_the_terminal_draws() {
        let text = "a\u{200b}日\u{261d}\u{fe0f}\u{1f3fd}\u{200d}\u{1f467}\u{600}1";
        let parts: Vec<(&str, usize)> = clusters(text)
            .iter()
            .map(|cluster| (cluster.text, cluster.cells))
            .collect();

        assert_eq!(
            parts,
            [
                ("a\u{200b}", 1),
                ("日", 2),
                ("\u{261d}\u{fe0f}", 2),
                ("\u{1f3fd}\u{200d}", 2),
                ("\u{1f467}", 2),
                ("\u{600}", 1),
                ("1", 1)
            ]
        );
        assert_eq!(parts.iter().map(|part| part.0).collect::<String>(), text);
    }

    #[test]
    fn a_row_holds_whole_clusters_and_one_at_least() {
        let text = "a日👍🏽b";

        let rows = [0, 1, 2, 3, 4, 5, 6, 9].map(|cells| row(text, cells));

        assert_eq!(rows, ["a", "a", "a", "a日", "a日", "a日👍🏽", text, text]);
        assert_eq!(row("日本", 1), "日");
        assert_eq!(row("", 1), "");
    }
}
