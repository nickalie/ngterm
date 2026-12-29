//! The payload of an envelope's frame: three bytes in two characters of Unicode's private use area, twelve bits in each.
//!
//! A console host needs about the same time for each character, so a hexadecimal digit in each would be three times
//! slower. Nobody types these characters, so the next input after a frame that never ends breaks it off.
use super::{END, UNIT};

/// The first byte in UTF-8 of `U+E000` to `U+EFFF`, and of no other character.
const LEAD: u8 = 0xEE;
/// The most bytes that a reader keeps.
pub const LIMIT: usize = super::super::LIMIT / 4 * 3;

/// `json` as characters. Spaces fill its last three bytes, as JSON may end in them.
pub(super) fn packed(json: &[u8]) -> Vec<u8> {
    let character = |high: u8, low: u8| [LEAD, 0x80 | high, 0x80 | low];
    json.chunks(3)
        .flat_map(|chunk| {
            let [a, b, c] = std::array::from_fn(|at| chunk.get(at).copied().unwrap_or(b' '));
            [
                character(a >> 2, (a & 0x03) << 4 | b >> 4),
                character((b & 0x0F) << 2 | c >> 6, c & 0x3F),
            ]
        })
        .flatten()
        .collect()
}

/// The length of the character that `input` starts with, if other input cut it: it belongs to the frame.
fn cut_character(input: &[u8]) -> usize {
    let cut = std::str::from_utf8(input)
        .err()
        .filter(|error| error.valid_up_to() == 0);
    cut.and_then(|error| error.error_len()).unwrap_or(0)
}

/// What a [`Body`] found in the input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Progress {
    /// The payload goes on after this many bytes; the rest of the input is the start of a cut character.
    More(usize),
    /// The frame ended after this many bytes: its payload, or `None` for one that is malformed or past [`LIMIT`].
    End(usize, Option<Vec<u8>>),
    /// Something else broke the frame off after this many bytes.
    Broken(usize),
}

/// The payload of one frame, as its reader collects it.
#[derive(Debug, Default)]
pub struct Body {
    bytes: Vec<u8>,
    /// The twelve bits of a character whose pair did not come yet.
    half: Option<[u8; 2]>,
    /// It is past [`LIMIT`].
    over: bool,
}

impl Body {
    /// Reads `input`, which follows the start of the frame and what this body already read.
    pub fn read(&mut self, input: &[u8]) -> Progress {
        for (index, unit) in input.chunks(UNIT).enumerate() {
            let at = index * UNIT;
            match *unit {
                [LEAD, high @ 0x80..=0xBF, low @ 0x80..=0xBF] => self.take([high & 0x3F, low & 0x3F]),
                _ if unit == END.to_string().as_bytes() => {
                    let whole = self.half.is_none() && !self.over;
                    return Progress::End(at + UNIT, whole.then(|| std::mem::take(&mut self.bytes)));
                }
                [LEAD] | [LEAD, 0x80..=0xBF] => return Progress::More(at),
                _ if unit.len() < UNIT && END.to_string().as_bytes().starts_with(unit) => return Progress::More(at),
                _ => return Progress::Broken(at + cut_character(unit)),
            }
        }
        Progress::More(input.len())
    }

    /// How many bytes it holds.
    #[must_use]
    pub fn held(&self) -> usize {
        self.bytes.len()
    }

    fn take(&mut self, bits: [u8; 2]) {
        let Some([a, b]) = self.half.take() else {
            self.half = Some(bits);
            return;
        };
        let [c, d] = bits;
        if self.bytes.len() + 3 > LIMIT {
            self.over = true;
            self.bytes = Vec::new();
        }
        if !self.over {
            self.bytes.extend([a << 2 | b >> 4, b << 4 | c >> 2, c << 6 | d]);
        }
    }
}

#[cfg(test)]
#[path = "body_tests.rs"]
mod tests;
