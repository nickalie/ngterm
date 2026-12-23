//! The JSON5 reading of Foundation's `JSONDecoder` (swift-foundation's `JSON5Scanner.swift`). It scans the whole text
//! first and decodes a string only when it is used, so what it takes is neither the JSON5 grammar nor a subset of it.

use std::str::Chars;

use unicode_properties::{GeneralCategory, UnicodeGeneralCategory as _};

/// A scanned value. A text keeps its escapes until [`decoded`] reads them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Value<'a> {
    Text(&'a str),
    Bool(bool),
    Other,
}

enum Key<'a> {
    Quoted(&'a str),
    Bare(&'a str),
}

/// The members of the one object that `source` holds, in order, or `None` where Foundation refuses the text.
pub(super) fn members(source: &str) -> Option<Vec<(String, Value<'_>)>> {
    let mut scanner = Scanner { rest: source };
    let members = scanner.object()?;
    scanner.skip_blank()?;
    if !scanner.rest.is_empty() {
        return None;
    }
    members
        .into_iter()
        .map(|(key, value)| {
            let name = match key {
                Key::Quoted(raw) => decoded(raw)?,
                // Foundation compares a bare key as it is written, with its escapes.
                Key::Bare(raw) => raw.to_owned(),
            };
            Some((name, value))
        })
        .collect()
}

struct Scanner<'a> {
    rest: &'a str,
}

impl<'a> Scanner<'a> {
    /// `None` is a block comment with no end.
    fn skip_blank(&mut self) -> Option<()> {
        loop {
            self.rest = self.rest.trim_start_matches([' ', '\t', '\n', '\x0b', '\x0c', '\r']);
            if let Some(comment) = self.rest.strip_prefix("//") {
                self.rest = comment.split_once(['\n', '\r']).map_or("", |(_, after)| after);
            } else if let Some(comment) = self.rest.strip_prefix("/*") {
                self.rest = comment.split_once("*/")?.1;
            } else {
                return Some(());
            }
        }
    }

    fn next_byte(&mut self) -> Option<u8> {
        self.skip_blank()?;
        self.rest.bytes().next()
    }

    fn take(&mut self, token: &str) -> Option<()> {
        self.skip_blank()?;
        self.rest = self.rest.strip_prefix(token)?;
        Some(())
    }

    fn object(&mut self) -> Option<Vec<(Key<'a>, Value<'a>)>> {
        let mut members = Vec::new();
        self.take("{")?;
        while self.next_byte()? != b'}' {
            let key = self.key()?;
            self.take(":")?;
            members.push((key, self.value()?));
            if self.take(",").is_none() {
                break;
            }
        }
        self.take("}")?;
        Some(members)
    }

    fn array(&mut self) -> Option<()> {
        self.take("[")?;
        while self.next_byte()? != b']' {
            self.value()?;
            if self.take(",").is_none() {
                break;
            }
        }
        self.take("]")
    }

    fn value(&mut self) -> Option<Value<'a>> {
        match self.next_byte()? {
            b'"' | b'\'' => return self.quoted().map(Value::Text),
            b't' => return self.take("true").map(|()| Value::Bool(true)),
            b'f' => return self.take("false").map(|()| Value::Bool(false)),
            b'n' => self.take("null")?,
            b'{' => drop(self.object()?),
            b'[' => self.array()?,
            // Foundation examines a number only when it decodes it.
            b'0'..=b'9' | b'+' | b'-' | b'.' | b'I' | b'N' => {
                self.rest = self.rest.trim_start_matches(|character: char| {
                    character.is_ascii_alphanumeric() || matches!(character, '.' | '+' | '-')
                });
            }
            _ => return None,
        }
        Some(Value::Other)
    }

    fn key(&mut self) -> Option<Key<'a>> {
        if matches!(self.next_byte()?, b'"' | b'\'') {
            return self.quoted().map(Key::Quoted);
        }
        let start = self.rest;
        let first = start.chars().next()?;
        if !is_letter(first) && !matches!(first, '$' | '_' | '\\') {
            return None;
        }
        loop {
            let mut after = self.rest.chars();
            let character = match after.next()? {
                '\\' => {
                    let digits = match after.next()? {
                        'u' => 4,
                        'x' => 2,
                        _ => return None,
                    };
                    char::from_u32(hex_digits(&mut after, digits)?.into())?
                }
                character => character,
            };
            if !is_key_character(character) {
                return Some(Key::Bare(&start[..start.len() - self.rest.len()]));
            }
            self.rest = after.as_str();
        }
    }

    /// A text without its quotes. The digits of an escape stay unread, but a quote among them ends the text too early.
    fn quoted(&mut self) -> Option<&'a str> {
        let quote = self.rest.bytes().next()?;
        let source = &self.rest[1..];
        let text = source.as_bytes();
        let mut index = 0;
        while *text.get(index)? != quote {
            let digits = match text[index..] {
                [b'\\', b'u', ..] => 4,
                [b'\\', b'x', ..] => 2,
                [b'\\', ..] => 0,
                _ => {
                    index += 1;
                    continue;
                }
            };
            index += 2;
            if text.get(index..index + digits)?.contains(&quote) {
                return None;
            }
            index += digits;
        }
        self.rest = &source[index + 1..];
        Some(&source[..index])
    }
}

fn is_letter(character: char) -> bool {
    use GeneralCategory as G;
    matches!(
        character.general_category(),
        G::UppercaseLetter
            | G::LowercaseLetter
            | G::TitlecaseLetter
            | G::ModifierLetter
            | G::OtherLetter
            | G::LetterNumber
    )
}

fn is_key_character(character: char) -> bool {
    use GeneralCategory as G;
    is_letter(character)
        || matches!(character, '$' | '\\' | '\u{200c}' | '\u{200d}')
        || matches!(
            character.general_category(),
            G::NonspacingMark | G::SpacingMark | G::DecimalNumber | G::ConnectorPunctuation
        )
}

pub(super) fn decoded(raw: &str) -> Option<String> {
    let mut value = String::new();
    let mut rest = raw.chars();
    while let Some(character) = rest.next() {
        match character {
            '\\' => {
                // One backslash escapes a whole CR LF.
                if let Some(after) = rest.as_str().strip_prefix("\r\n") {
                    value.push_str("\r\n");
                    rest = after.chars();
                } else {
                    value.push(escaped(&mut rest)?);
                }
            }
            '\0'..='\x1f' => return None,
            _ => value.push(character),
        }
    }
    Some(value)
}

/// The character of an escape, read after its backslash. Foundation refuses each escape that is not listed here, where
/// the JSON5 grammar gives the character itself.
fn escaped(rest: &mut Chars<'_>) -> Option<char> {
    let character = match rest.next()? {
        itself @ ('"' | '\'' | '\\' | '/' | '\n' | '\r') => itself,
        'b' => '\x08',
        'f' => '\x0c',
        'n' => '\n',
        'r' => '\r',
        't' => '\t',
        'x' => char::from_u32(hex_digits(rest, 2)?.into())?,
        'u' => utf16_escape(rest)?,
        _ => return None,
    };
    (character != '\0').then_some(character)
}

/// The character of a UTF-16 escape, whose high surrogate takes a second escape.
fn utf16_escape(rest: &mut Chars<'_>) -> Option<char> {
    let mut units = vec![hex_digits(rest, 4)?];
    if (0xd800..0xdc00).contains(&units[0]) {
        *rest = rest.as_str().strip_prefix("\\u")?.chars();
        units.push(hex_digits(rest, 4)?);
    }
    char::decode_utf16(units).next()?.ok()
}

fn hex_digits(rest: &mut Chars<'_>, count: usize) -> Option<u16> {
    let mut value = 0;
    for _ in 0..count {
        value = value * 16 + rest.next()?.to_digit(16)?;
    }
    u16::try_from(value).ok()
}
