//! A JSON Lines file laid out for reading (upstream's `JSONLines.swift`): each line holding a JSON object or array is
//! spread over indented rows built from its own tokens, so key order, duplicate keys, escapes and number literals are
//! kept.

/// The laid-out text and, for each source line from 0, the formatted line it starts on, then the formatted line count,
/// so a gutter numbers source lines (upstream's `Formatted`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Formatted {
    pub text: String,
    pub starts: Vec<usize>,
}

/// `text` laid out within `budget` UTF-8 bytes (upstream's `format`). A line that is not an object or array, fails to
/// parse, or would overrun the budget stays as written; the budget reserves room for the raw lines still to come. CR
/// and CRLF end a line, as they do on any text page.
#[must_use]
pub fn format(text: &str, budget: usize) -> Formatted {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines: Vec<&[u8]> = normalized.as_bytes().split(|byte| *byte == b'\n').collect();
    let trailing = lines.len() > 1 && lines.last().is_some_and(|line| line.is_empty());
    if trailing {
        lines.pop();
    }
    let mut out: Vec<u8> = Vec::with_capacity(normalized.len());
    let mut starts = Vec::with_capacity(lines.len() + 1);
    let mut row = 0;
    let mut rest = normalized.len();
    for (index, line) in lines.iter().enumerate() {
        starts.push(row);
        let separator = usize::from(index < lines.len() - 1 || trailing);
        rest -= line.len() + separator;
        let laid = budget
            .checked_sub(out.len() + rest + separator)
            .and_then(|limit| laid_out(line, limit));
        if let Some((bytes, rows)) = laid {
            out.extend_from_slice(&bytes);
            row += rows;
        } else {
            out.extend_from_slice(line);
            row += 1;
        }
        if separator == 1 {
            out.push(b'\n');
        }
    }
    starts.push(row);
    Formatted {
        text: String::from_utf8_lossy(&out).into_owned(),
        starts,
    }
}

/// `line` reindented from its tokens once [`is_json`] accepted it, so brackets and strings are balanced; `None` once the
/// output passes `limit`, checked as it grows rather than after.
fn laid_out(line: &[u8], limit: usize) -> Option<(Vec<u8>, usize)> {
    let first = line.iter().copied().find(|byte| !is_space(*byte))?;
    if !matches!(first, b'{' | b'[') || !is_json(line) {
        return None;
    }
    let mut out = Vec::new();
    let mut rows = 1;
    let mut depth = 0_usize;
    let (mut in_string, mut escaped) = (false, false);
    let newline = |out: &mut Vec<u8>, depth: usize, rows: &mut usize| {
        out.push(b'\n');
        out.resize(out.len() + depth * 2, b' ');
        *rows += 1;
    };
    let mut index = 0;
    while index < line.len() {
        let byte = line[index];
        index += 1;
        if in_string {
            out.push(byte);
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            continue;
        }
        match byte {
            _ if is_space(byte) => continue,
            b'"' => {
                in_string = true;
                out.push(byte);
            }
            b'{' | b'[' => {
                out.push(byte);
                let close = if byte == b'{' { b'}' } else { b']' };
                match line[index..].iter().position(|next| !is_space(*next)) {
                    Some(skip) if line[index + skip] == close => {
                        out.push(close);
                        index += skip + 1;
                    }
                    _ => {
                        depth += 1;
                        newline(&mut out, depth, &mut rows);
                    }
                }
            }
            b'}' | b']' => {
                depth -= 1;
                newline(&mut out, depth, &mut rows);
                out.push(byte);
            }
            b',' => {
                out.push(byte);
                newline(&mut out, depth, &mut rows);
            }
            b':' => out.extend_from_slice(b": "),
            _ => out.push(byte),
        }
        if out.len() > limit {
            return None;
        }
    }
    (out.len() <= limit).then_some((out, rows))
}

fn is_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r')
}

/// Whether `bytes` hold exactly one JSON value, surrounded by whitespace at most. It walks with its own stack and sets
/// no depth limit, unlike upstream's `JSONSerialization`, which keeps a line nested past 512 levels as written.
fn is_json(bytes: &[u8]) -> bool {
    json_end(bytes).is_some_and(|end| skip_space(bytes, end) == bytes.len())
}

fn json_end(bytes: &[u8]) -> Option<usize> {
    let mut open: Vec<u8> = Vec::new();
    let mut at = 0;
    loop {
        at = skip_space(bytes, at);
        match *bytes.get(at)? {
            container @ (b'{' | b'[') => {
                let close = if container == b'{' { b'}' } else { b']' };
                at = skip_space(bytes, at + 1);
                if bytes.get(at) == Some(&close) {
                    at += 1;
                } else {
                    open.push(container);
                    if container == b'{' {
                        at = key_end(bytes, at)?;
                    }
                    continue;
                }
            }
            b'"' => at = string_end(bytes, at)?,
            b't' => at = literal_end(bytes, at, b"true")?,
            b'f' => at = literal_end(bytes, at, b"false")?,
            b'n' => at = literal_end(bytes, at, b"null")?,
            b'-' | b'0'..=b'9' => at = number_end(bytes, at)?,
            _ => return None,
        }
        loop {
            at = skip_space(bytes, at);
            let Some(&container) = open.last() else {
                return Some(at);
            };
            match (container, bytes.get(at)) {
                (_, Some(b',')) => {
                    at += 1;
                    if container == b'{' {
                        at = key_end(bytes, skip_space(bytes, at))?;
                    }
                    break;
                }
                (b'{', Some(b'}')) | (b'[', Some(b']')) => {
                    open.pop();
                    at += 1;
                }
                _ => return None,
            }
        }
    }
}

fn skip_space(bytes: &[u8], at: usize) -> usize {
    bytes[at.min(bytes.len())..]
        .iter()
        .position(|byte| !is_space(*byte))
        .map_or(bytes.len(), |skip| at + skip)
}

/// The end of an object key and the colon after it.
fn key_end(bytes: &[u8], at: usize) -> Option<usize> {
    let at = skip_space(bytes, string_end(bytes, at)?);
    (bytes.get(at) == Some(&b':')).then_some(at + 1)
}

fn string_end(bytes: &[u8], at: usize) -> Option<usize> {
    if bytes.get(at) != Some(&b'"') {
        return None;
    }
    let mut at = at + 1;
    loop {
        match *bytes.get(at)? {
            b'"' => return Some(at + 1),
            b'\\' => match *bytes.get(at + 1)? {
                b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => at += 2,
                b'u' if bytes.get(at + 2..at + 6)?.iter().all(u8::is_ascii_hexdigit) => at += 6,
                _ => return None,
            },
            control if control < 0x20 => return None,
            _ => at += 1,
        }
    }
}

fn literal_end(bytes: &[u8], at: usize, literal: &[u8]) -> Option<usize> {
    bytes[at..].starts_with(literal).then_some(at + literal.len())
}

fn number_end(bytes: &[u8], at: usize) -> Option<usize> {
    let digits = |from: usize| {
        bytes[from.min(bytes.len())..]
            .iter()
            .take_while(|byte| byte.is_ascii_digit())
            .count()
    };
    let mut at = at + usize::from(bytes[at] == b'-');
    match digits(at) {
        0 => return None,
        _ if bytes[at] == b'0' => at += 1,
        count => at += count,
    }
    if bytes.get(at) == Some(&b'.') {
        let count = digits(at + 1);
        if count == 0 {
            return None;
        }
        at += 1 + count;
    }
    if matches!(bytes.get(at), Some(b'e' | b'E')) {
        at += 1;
        at += usize::from(matches!(bytes.get(at), Some(b'+' | b'-')));
        let count = digits(at);
        if count == 0 {
            return None;
        }
        at += count;
    }
    Some(at)
}

#[cfg(test)]
#[path = "json_lines_tests.rs"]
mod tests;
