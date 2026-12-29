//! What a viewer sends the attach client of an origin as plain text, where a Windows console host is on the way.
//!
//! A console host drops the first part of any escape sequence that one of its reads cuts, and gives its program the
//! rest as text. Plain text passes it complete. So a frame is text: a start mark, the tag of the connection, the kind
//! of its payload, the payload and an end mark. The marks, the tag, the kind and the payload of a key are Unicode
//! noncharacters, each number in hexadecimal digits. The payload of an envelope is long, so [`body`] packs it. Only the
//! tag makes characters a frame, so the user's own text stays text. docs/development.md has the measurement.
use std::ops::Range;

pub mod body;

/// The digit 0; the digits up to 15 follow it (`U+FDD0` to `U+FDDF`).
const DIGIT_0: u32 = 0xFDD0;
const START: char = '\u{FDE0}';
const END: char = '\u{FDE1}';
/// A mark or a digit in UTF-8.
const UNIT: usize = 3;

/// How the frame of a [`super::Envelope`] carries it. The payload is no digits but a [`body::Body`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Payload {
    /// The JSON of the envelope.
    Json,
    /// [`super::compressed`].
    Compressed,
}

impl Payload {
    const ALL: [Self; 2] = [Self::Json, Self::Compressed];

    /// The kind of its frame.
    fn digit(self) -> u32 {
        match self {
            Self::Json => 1,
            Self::Compressed => 2,
        }
    }
}

/// What a frame of digits carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A [`super::keys::KeyRecord`].
    Key,
}

impl Kind {
    const ALL: [Self; 1] = [Self::Key];

    fn digit(self) -> u32 {
        match self {
            Self::Key => 0,
        }
    }

    /// The most digits of its payload.
    fn limit(self) -> usize {
        match self {
            Self::Key => super::keys::DIGITS,
        }
    }
}

/// What the input holds at a place that [`TextChannel::find`] gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scan {
    /// A whole frame of digits: its kind, the hexadecimal digits of its payload, and its length.
    Frame(Kind, String, usize),
    /// The start of an envelope's frame, and its length: a [`body::Body`] reads what follows it.
    Envelope(Payload, usize),
    /// The start of a frame, up to the end of the input. Its end did not come yet, and the bytes in the range are past
    /// the limit of the payload: the reader does not keep them.
    Cut(Range<usize>),
    /// This many bytes of a frame that something else broke off, that is too long, or that is of an unknown kind.
    Broken(usize),
}

/// The frames of one connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextChannel {
    /// The start mark and the tag.
    head: Vec<u8>,
}

impl TextChannel {
    /// The channel of the connection that `nonce` names, the same on both sides.
    #[must_use]
    pub fn new(nonce: &str) -> Self {
        // FNV-1a
        let tag = nonce.bytes().fold(0x811C_9DC5_u32, |hash, byte| {
            (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
        });
        let mut head = START.to_string();
        head.extend(units(&format!("{tag:08x}")));
        Self {
            head: head.into_bytes(),
        }
    }

    /// A frame of `kind` with the hexadecimal `payload`.
    #[must_use]
    pub fn frame(&self, kind: Kind, payload: &str) -> Vec<u8> {
        let body: String = char::from_u32(DIGIT_0 + kind.digit())
            .into_iter()
            .chain(units(payload))
            .chain([END])
            .collect();
        [self.head.as_slice(), body.as_bytes()].concat()
    }

    /// A frame of the envelope whose JSON is `json`.
    #[must_use]
    pub fn envelope(&self, json: &[u8]) -> Vec<u8> {
        self.payload(Payload::Json, json)
    }

    /// A frame of the envelope whose compressed form is `stream`.
    pub(super) fn compressed(&self, stream: &[u8]) -> Vec<u8> {
        self.payload(Payload::Compressed, stream)
    }

    fn payload(&self, form: Payload, bytes: &[u8]) -> Vec<u8> {
        let kind: String = char::from_u32(DIGIT_0 + form.digit()).into_iter().collect();
        [
            &self.head,
            kind.as_bytes(),
            &body::packed(bytes),
            END.to_string().as_bytes(),
        ]
        .concat()
    }

    /// Where in the first `limit` bytes of `input` a frame of this channel starts: a whole tag, or what may be the
    /// start of one at the end of `input`.
    #[must_use]
    pub fn find(&self, input: &[u8], limit: usize) -> Option<usize> {
        (0..limit.min(input.len())).find(|&at| {
            let rest = &input[at..];
            rest[0] == self.head[0] && (rest.starts_with(&self.head) || self.head.starts_with(rest))
        })
    }

    /// Whether `input` starts with the whole tag.
    #[must_use]
    pub fn starts(&self, input: &[u8]) -> bool {
        input.starts_with(&self.head)
    }

    /// What `input` starts with, which is a place that [`TextChannel::find`] gave.
    #[must_use]
    pub fn scan(&self, input: &[u8]) -> Scan {
        let whole = input.len()..input.len();
        let Some(body) = input.strip_prefix(self.head.as_slice()) else {
            return Scan::Cut(whole);
        };
        let mut digits = String::new();
        for (index, unit) in body.chunks(UNIT).enumerate() {
            let at = self.head.len() + index * UNIT;
            let digit = digit(unit);
            if index == 0
                && let Some(form) = Payload::ALL.into_iter().find(|form| Some(form.digit()) == digit)
            {
                return Scan::Envelope(form, at + UNIT);
            }
            match digit {
                Some(digit) => digits.extend(char::from_digit(digit, 16)),
                None if unit == END.to_string().as_bytes() => return frame_of(&digits, at + UNIT),
                None if unit.len() < UNIT && END.to_string().as_bytes().starts_with(unit) => break,
                None => return Scan::Broken(at),
            }
        }
        // one digit more than the limit says that the frame is too long
        let kept = self.head.len() + (limit_of(&digits) + 2) * UNIT;
        let units = self.head.len() + digits.len() * UNIT;
        Scan::Cut(if units > kept { kept..units } else { whole })
    }
}

fn kind_of(digits: &str) -> Option<Kind> {
    let kind = digits.chars().next()?.to_digit(16)?;
    Kind::ALL.into_iter().find(|known| known.digit() == kind)
}

fn limit_of(digits: &str) -> usize {
    kind_of(digits).map_or(0, Kind::limit)
}

/// The frame of `length` bytes whose kind and payload are `digits`.
fn frame_of(digits: &str, length: usize) -> Scan {
    match kind_of(digits) {
        Some(kind) if digits.len() - 1 <= kind.limit() => Scan::Frame(kind, digits[1..].to_owned(), length),
        _ => Scan::Broken(length),
    }
}

/// The hexadecimal number `hex` as noncharacters.
fn units(hex: &str) -> impl Iterator<Item = char> + '_ {
    hex.chars()
        .filter_map(|digit| char::from_u32(DIGIT_0 + digit.to_digit(16)?))
}

fn digit(unit: &[u8]) -> Option<u32> {
    let mut chars = std::str::from_utf8(unit).ok()?.chars();
    let value = u32::from(chars.next()?).checked_sub(DIGIT_0)?;
    (value < 16 && chars.next().is_none()).then_some(value)
}

#[cfg(test)]
#[path = "text_tests.rs"]
mod tests;
