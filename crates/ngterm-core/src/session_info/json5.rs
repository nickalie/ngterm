//! The JSON5 that markup attributes use, read as Foundation's `JSONDecoder` reads it (swift-foundation's
//! `JSON5Scanner.swift`): the whole text must scan, but a string is decoded only when it is used.

/// A scanned value. A text keeps its escapes until [`decoded`] reads them.
#[derive(Clone, Copy)]
pub(super) enum Value<'a> {
    Text(&'a str),
    Bool(bool),
    Other,
}

/// The members of the one object that `source` holds, in order, or `None` where Foundation refuses the text.
pub(super) fn members(source: &str) -> Option<Vec<(String, Value<'_>)>> {
    let mut members = Vec::new();
    let mut scanner = Scanner(source);
    scanner.list("{", "}", |scanner| {
        let (key, value) = scanner.member()?;
        members.push((decoded(key)?, value));
        Some(())
    })?;
    scanner.0.is_empty().then_some(members)
}

struct Scanner<'a>(&'a str);

impl<'a> Scanner<'a> {
    fn take(&mut self, token: &str) -> Option<()> {
        self.0 = self.0.trim_ascii_start().strip_prefix(token)?.trim_ascii_start();
        Some(())
    }

    fn list(&mut self, open: &str, close: &str, mut item: impl FnMut(&mut Self) -> Option<()>) -> Option<()> {
        self.take(open)?;
        while !self.0.starts_with(close) {
            item(self)?;
            if self.take(",").is_none() {
                break;
            }
        }
        self.take(close)
    }

    fn member(&mut self) -> Option<(&'a str, Value<'a>)> {
        let key = if self.0.starts_with(['"', '\'']) {
            self.quoted()?
        } else {
            let key = self.word(|character| character.is_alphanumeric() || "$_".contains(character));
            key.starts_with(|first: char| !first.is_numeric()).then_some(key)?
        };
        self.take(":")?;
        Some((key, self.value()?))
    }

    fn value(&mut self) -> Option<Value<'a>> {
        match self.0.bytes().next()? {
            b'"' | b'\'' => return self.quoted().map(Value::Text),
            b'[' => self.list("[", "]", |scanner| scanner.value().map(drop))?,
            b'{' => self.list("{", "}", |scanner| scanner.member().map(drop))?,
            _ => match self.word(|character| character.is_ascii_alphanumeric() || "+-.".contains(character)) {
                "true" => return Some(Value::Bool(true)),
                "false" => return Some(Value::Bool(false)),
                "null" => {}
                // Foundation examines a number only when it decodes it.
                word => word
                    .starts_with(|first: char| first.is_ascii_digit() || "+-.IN".contains(first))
                    .then_some(())?,
            },
        }
        Some(Value::Other)
    }

    fn word(&mut self, belongs: impl Fn(char) -> bool) -> &'a str {
        let end = self.0.find(|character| !belongs(character)).unwrap_or(self.0.len());
        let (word, rest) = self.0.split_at(end);
        self.0 = rest;
        word
    }

    /// A text without its quotes. The digits of an escape stay unread, but a quote among them ends the text too early.
    fn quoted(&mut self) -> Option<&'a str> {
        let (quote, text) = self.0.as_bytes().split_first()?;
        let mut end = 0;
        while text.get(end)? != quote {
            let size = match text[end..] {
                [b'\\', b'u', ..] => 6,
                [b'\\', b'x', ..] => 4,
                [b'\\', ..] => 2,
                _ => 1,
            };
            if size > 2 && text.get(end + 2..end + size)?.contains(quote) {
                return None;
            }
            end += size;
        }
        let text = &self.0[1..=end];
        self.0 = &self.0[end + 2..];
        Some(text)
    }
}

/// Decodes a scanned text. Foundation takes the escapes of JSON, `\'` and `\x`, and refuses the others and a NUL.
pub(super) fn decoded(raw: &str) -> Option<String> {
    let mut json = String::from('"');
    let mut rest = raw.chars();
    while let Some(character) = rest.next() {
        match character {
            '"' => json.push_str("\\\""),
            '\\' => match rest.next()? {
                '\'' => json.push('\''),
                'x' => json.push_str("\\u00"),
                escaped => json.extend(['\\', escaped]),
            },
            _ => json.push(character),
        }
    }
    json.push('"');
    serde_json::from_str(&json)
        .ok()
        .filter(|text: &String| !text.contains('\0'))
}
