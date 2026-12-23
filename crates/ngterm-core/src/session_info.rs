//! Runtime sidebar info and its inline spans, ported from upstream `SessionInfoMarkup.swift`.
//! Foundation's inline-only markdown maps to pulldown-cmark inline events; custom color/dim attributes are
//! represented as private inline tags during parsing. Links contribute their labels, never clickable targets.

use std::fmt::Write as _;
use std::str::Chars;
use std::time::Duration;

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use uuid::Uuid;

use crate::Core;
use crate::hud::HudSpec;
use crate::model::TintColor;

/// One styled run (upstream's `SessionInfoSpan`), independent of the UI toolkit.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "upstream's independent font/color traits combine freely, not a state machine"
)]
pub struct SessionInfoSpan {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
    pub dim: bool,
    pub color: Option<TintColor>,
}

/// A caller's source, configured lifetime and parsed visible runs. Never persisted or duplicated.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionInfo {
    pub source: String,
    pub markdown: bool,
    pub hide_after: f64,
    pub spans: Vec<SessionInfoSpan>,
}

impl SessionInfo {
    pub const MAX_SOURCE_BYTES: usize = 512;

    /// Validates in upstream's order: source byte cap, lifetime, then decoded visible markup.
    ///
    /// # Errors
    /// Returns upstream's rejection text for an oversized source, invalid lifetime or invalid visible markup.
    pub fn make(source: &str, markdown: bool, hide_after: f64) -> Result<Self, String> {
        if source.len() > Self::MAX_SOURCE_BYTES {
            return Err("info text is over 512 bytes".to_owned());
        }
        if !HudSpec::is_valid_hide_after(hide_after) {
            return Err("--hide-after must be 0...86400 seconds".to_owned());
        }
        let spans = if markdown {
            parse(source)?
        } else {
            vec![SessionInfoSpan {
                text: source.to_owned(),
                ..SessionInfoSpan::default()
            }]
        };
        validate(&spans.iter().map(|span| span.text.as_str()).collect::<String>())?;
        Ok(Self {
            source: source.to_owned(),
            markdown,
            hide_after,
            spans,
        })
    }
}

const INVALID_MARKDOWN: &str = "invalid info markdown; quote attribute values: ^[text](color: \"green\")";

fn validate(text: &str) -> Result<(), String> {
    for character in text.chars() {
        if matches!(character, '\n' | '\r' | '\u{2028}' | '\u{2029}' | '\u{85}') {
            return Err("info text must be one line".to_owned());
        }
        if character.is_control() {
            return Err("info text contains a control character".to_owned());
        }
    }
    if text.trim_matches(char::is_whitespace).is_empty() {
        return Err("info text is empty".to_owned());
    }
    Ok(())
}

/// One queued hide; its revision becomes inert when the value is replaced or discarded.
#[derive(Debug, Clone, Copy)]
pub struct InfoHideTimer {
    pub session: Uuid,
    pub delay: Duration,
    pub(crate) revision: Uuid,
}

impl Core {
    /// Takes newly armed local expiries for the frontend to schedule on its main loop.
    pub fn take_info_timers(&mut self) -> Vec<InfoHideTimer> {
        std::mem::take(&mut self.info_timers)
    }

    /// Fires only the currently armed local value; callers commit after a successful clear.
    pub fn fire_info_hide(&mut self, timer: InfoHideTimer) -> bool {
        let Some(store) = self.library_mut().store_for_session_mut(timer.session) else {
            return false;
        };
        if store
            .session(timer.session)
            .is_none_or(|session| session.info_revision != Some(timer.revision))
        {
            return false;
        }
        store.set_info(None, timer.session)
    }

    pub(crate) fn set_session_info(&mut self, info: Option<SessionInfo>, id: Uuid) {
        let revision = Uuid::new_v4();
        let seconds = info.as_ref().map_or(0.0, |info| info.hide_after);
        if let Some(store) = self.library_mut().store_for_session_mut(id) {
            store.set_info(info, id);
            if let Some(session) = store.session_mut(id) {
                session.info_revision = (seconds > 0.0).then_some(revision);
            }
        }
        if seconds > 0.0 {
            self.info_timers.push(InfoHideTimer {
                session: id,
                delay: Duration::from_secs_f64(seconds),
                revision,
            });
        }
    }
}

fn push(spans: &mut Vec<SessionInfoSpan>, text: &str, style: &SessionInfoSpan) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = spans.last_mut()
        && last.bold == style.bold
        && last.italic == style.italic
        && last.code == style.code
        && last.dim == style.dim
        && last.color == style.color
    {
        last.text.push_str(text);
    } else {
        spans.push(SessionInfoSpan {
            text: text.to_owned(),
            ..style.clone()
        });
    }
}

fn parse(source: &str) -> Result<Vec<SessionInfoSpan>, String> {
    let marker = format!("ngterm-info-{}-", Uuid::new_v4());
    let mut attributes = Vec::new();
    let source = attribute_source(source, &mut attributes, &marker)?;
    // Keep raw line separators in inline events instead of letting the block parser consume blank paragraphs.
    let line_break = format!("{marker}line-break");
    let carriage_return = format!("{marker}carriage-return");
    let source = source.replace('\n', &line_break).replace('\r', &carriage_return);
    // A non-markup prefix keeps the one line in a paragraph, preserving literal heading/list prefixes.
    let source = format!("x {source} x");
    let mut spans = Vec::new();
    let mut styles = vec![SessionInfoSpan::default()];
    let mut prefix = true;
    for (event, range) in Parser::new_ext(&source, Options::ENABLE_STRIKETHROUGH).into_offset_iter() {
        let style = styles.last().cloned().unwrap_or_default();
        match event {
            Event::Start(Tag::Strong | Tag::Emphasis | Tag::Strikethrough | Tag::Link { .. }) => {
                let mut next = style;
                match event {
                    Event::Start(Tag::Strong) => next.bold = true,
                    Event::Start(Tag::Emphasis) => next.italic = true,
                    _ => {}
                }
                styles.push(next);
            }
            Event::End(TagEnd::Strong | TagEnd::Emphasis | TagEnd::Strikethrough | TagEnd::Link) => {
                styles.pop();
            }
            Event::InlineHtml(html) if attribute_event(&html, &mut styles, &attributes, &marker) => {}
            Event::Text(text) | Event::Html(text) | Event::InlineHtml(text) => {
                numeric_controls(&source[range])?;
                let text = if prefix {
                    prefix = false;
                    text.strip_prefix("x ").unwrap_or(&text)
                } else {
                    &text
                };
                let text = text.replace(&line_break, "\n").replace(&carriage_return, "\r");
                push(&mut spans, &text, &style);
            }
            Event::Code(text) => {
                let text = text.replace(&line_break, "\n").replace(&carriage_return, "\r");
                push(&mut spans, &text, &SessionInfoSpan { code: true, ..style });
            }
            Event::SoftBreak | Event::HardBreak => push(&mut spans, "\n", &style),
            _ => {}
        }
    }
    if let Some(last) = spans.last_mut() {
        last.text.truncate(last.text.len().saturating_sub(2));
    }
    spans.retain(|span| !span.text.is_empty());
    Ok(spans)
}

/// `CommonMark` remaps some numeric controls to Windows glyphs; Foundation validates the decoded scalar instead.
fn numeric_controls(source: &str) -> Result<(), String> {
    for part in source.split("&#").skip(1) {
        let Some((number, _)) = part.split_once(';') else {
            continue;
        };
        let value = if let Some(hex) = number.strip_prefix('x').or_else(|| number.strip_prefix('X')) {
            u32::from_str_radix(hex, 16).ok()
        } else {
            number.parse::<u32>().ok()
        };
        if let Some(character) = value.and_then(char::from_u32)
            && (character.is_control() || matches!(character, '\u{2028}' | '\u{2029}'))
        {
            validate(&character.to_string())?;
        }
    }
    Ok(())
}

/// Converts visible Foundation attribute runs to private inline tags, leaving code and link metadata literal.
fn attribute_source(source: &str, attributes: &mut Vec<InfoAttributes>, marker: &str) -> Result<String, String> {
    let mut out = String::new();
    let mut rest = source;
    let mut code_ticks = 0;
    while !rest.is_empty() {
        if code_ticks == 0 && rest.starts_with('\\') {
            let size = rest.chars().take(2).map(char::len_utf8).sum::<usize>();
            out.push_str(&rest[..size]);
            rest = &rest[size..];
            continue;
        }
        if rest.starts_with('`') {
            let ticks = rest.bytes().take_while(|byte| *byte == b'`').count();
            if code_ticks == 0 && has_closing_ticks(&rest[ticks..], ticks) {
                code_ticks = ticks;
            } else if code_ticks == ticks {
                code_ticks = 0;
            }
            out.push_str(&rest[..ticks]);
            rest = &rest[ticks..];
            continue;
        }
        if code_ticks == 0
            && let Some((label, end)) = link_bounds(rest)
        {
            out.push_str(&rest[..label.start]);
            out.push_str(&attribute_source(&rest[label.clone()], attributes, marker)?);
            out.push_str(&rest[label.end..end]);
            rest = &rest[end..];
            continue;
        }
        if code_ticks == 0
            && rest.starts_with("^[")
            && let Some((label_end, end)) = attribute_bounds(rest)
        {
            let style = parse_attributes(&rest[label_end + 2..end])?;
            let label = attribute_source(&rest[2..label_end], attributes, marker)?;
            let index = attributes.len();
            attributes.push(style);
            let _ = write!(out, "<{marker}{index}>{label}</{marker}{index}>");
            rest = &rest[end + 1..];
            continue;
        }
        let character = rest.chars().next().unwrap_or_default();
        out.push(character);
        rest = &rest[character.len_utf8()..];
    }
    Ok(out)
}

fn has_closing_ticks(mut source: &str, count: usize) -> bool {
    while let Some(index) = source.find('`') {
        source = &source[index..];
        let ticks = source.bytes().take_while(|byte| *byte == b'`').count();
        if ticks == count {
            return true;
        }
        source = &source[ticks..];
    }
    false
}

/// Parses a link with a plain temporary label so custom attributes in its actual label cannot hide its target.
fn link_bounds(source: &str) -> Option<(std::ops::Range<usize>, usize)> {
    if source.starts_with('<') {
        return Parser::new(source).into_offset_iter().find_map(|(event, range)| {
            matches!(event, Event::Start(Tag::Link { .. }))
                .then_some(range)
                .filter(|range| range.start == 0)
                .map(|range| (0..0, range.end))
        });
    }
    if !source.starts_with('[') {
        return None;
    }
    let end = label_end(source, 0)?;
    let candidate = format!("[x{}", &source[end..]);
    Parser::new(&candidate).into_offset_iter().find_map(|(event, range)| {
        matches!(event, Event::Start(Tag::Link { .. }))
            .then_some(range)
            .filter(|range| range.start == 0)
            .map(|range| (1..end, end + range.end - 2))
    })
}

fn label_end(source: &str, opening: usize) -> Option<usize> {
    let mut depth = 1;
    let mut escaped = false;
    let mut code_ticks = 0;
    let mut rest = &source[opening + 1..];
    while !rest.is_empty() {
        let index = source.len() - rest.len();
        let character = rest.chars().next()?;
        rest = &rest[character.len_utf8()..];
        if escaped {
            escaped = false;
            continue;
        }
        if character == '\\' && code_ticks == 0 {
            escaped = true;
            continue;
        }
        if character == '`' {
            let ticks = 1 + rest.bytes().take_while(|byte| *byte == b'`').count();
            rest = &rest[ticks - 1..];
            if code_ticks == 0 && has_closing_ticks(rest, ticks) {
                code_ticks = ticks;
            } else if code_ticks == ticks {
                code_ticks = 0;
            }
            continue;
        }
        if code_ticks != 0 {
            continue;
        }
        if character == '[' {
            depth += 1;
        }
        if character == ']' {
            depth -= 1;
        }
        if depth == 0 {
            return Some(index);
        }
    }
    None
}

fn attribute_bounds(source: &str) -> Option<(usize, usize)> {
    let index = label_end(source, 1)?;
    if !source[index..].starts_with("](") {
        return None;
    }
    let mut quote = None;
    let mut escaped = false;
    for (offset, character) in source[index + 2..].char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if character == '\\' {
            escaped = true;
            continue;
        }
        if quote == Some(character) {
            quote = None;
        } else if quote.is_none() && matches!(character, '\'' | '"') {
            quote = Some(character);
        } else if quote.is_none() && character == ')' {
            return Some((index, index + 2 + offset));
        }
    }
    None
}

#[derive(Debug, Default)]
struct InfoAttributes {
    color: Option<TintColor>,
    dim: Option<bool>,
}

fn attribute_event(html: &str, styles: &mut Vec<SessionInfoSpan>, attributes: &[InfoAttributes], marker: &str) -> bool {
    if html
        .strip_prefix("</")
        .and_then(|raw| raw.strip_suffix('>'))
        .is_some_and(|raw| raw.starts_with(marker))
    {
        styles.pop();
        return true;
    }
    let Some(attributes) = html
        .strip_prefix('<')
        .and_then(|raw| raw.strip_suffix('>'))
        .and_then(|raw| raw.strip_prefix(marker))
        .and_then(|raw| raw.parse::<usize>().ok())
        .and_then(|index| attributes.get(index))
    else {
        return false;
    };
    let mut style = styles.last().cloned().unwrap_or_default();
    style.color = attributes.color.or(style.color);
    style.dim = attributes.dim.unwrap_or(style.dim);
    styles.push(style);
    true
}

/// One value as the scan leaves it: a quoted text keeps its escapes.
#[derive(Clone, Copy)]
enum AttributeValue<'a> {
    Quoted(&'a str),
    Bare(&'a str),
}

/// Foundation scans every attribute before it decodes the ones it knows, so an unknown key's escapes are never read.
fn parse_attributes(source: &str) -> Result<InfoAttributes, String> {
    let mut color = None;
    let mut dim = None;
    let mut rest = source.trim();
    while !rest.is_empty() {
        let (key, value) = rest.split_once(':').ok_or(INVALID_MARKDOWN)?;
        let (value, remaining) = attribute_value(value.trim_start())?;
        match key.trim() {
            "color" => {
                color.get_or_insert(value);
            }
            "dim" => {
                dim.get_or_insert(value);
            }
            _ => {}
        }
        rest = remaining.trim_start();
        if rest.is_empty() {
            break;
        }
        rest = rest.strip_prefix(',').ok_or(INVALID_MARKDOWN)?.trim_start();
    }
    let dim = match dim {
        None => None,
        Some(AttributeValue::Bare("true")) => Some(true),
        Some(AttributeValue::Bare("false")) => Some(false),
        Some(_) => return Err(INVALID_MARKDOWN.to_owned()),
    };
    let color = match color {
        None => None,
        Some(AttributeValue::Quoted(raw)) => Some(color_named(&decoded(raw)?)?),
        Some(AttributeValue::Bare(_)) => return Err(INVALID_MARKDOWN.to_owned()),
    };
    Ok(InfoAttributes { color, dim })
}

fn color_named(name: &str) -> Result<TintColor, String> {
    TintColor::from_wire(&name.to_lowercase())
        .ok_or_else(|| format!("unknown info color: {name} ({})", TintColor::valid_names_list()))
}

fn attribute_value(source: &str) -> Result<(AttributeValue<'_>, &str), String> {
    let quote = *source.as_bytes().first().ok_or(INVALID_MARKDOWN)?;
    if matches!(quote, b'\'' | b'"') {
        let text = &source[1..];
        let end = quoted_end(text.as_bytes(), quote).ok_or(INVALID_MARKDOWN)?;
        return Ok((AttributeValue::Quoted(&text[..end]), &text[end + 1..]));
    }
    let length = source.find(',').unwrap_or(source.len());
    Ok((AttributeValue::Bare(source[..length].trim()), &source[length..]))
}

/// The offset of the closing quote. An escape's digits stay unread, but a quote among them ends the text too early.
fn quoted_end(text: &[u8], quote: u8) -> Option<usize> {
    let mut index = 0;
    loop {
        let byte = *text.get(index)?;
        if byte == quote {
            return Some(index);
        }
        index += 1;
        if byte == b'\\' {
            let digits = match text.get(index)? {
                b'u' => 4,
                b'x' => 2,
                _ => 0,
            };
            index += 1;
            if text.get(index..index + digits)?.contains(&quote) {
                return None;
            }
            index += digits;
        }
    }
}

fn decoded(raw: &str) -> Result<String, String> {
    let mut value = String::new();
    let mut rest = raw.chars();
    while let Some(character) = rest.next() {
        value.push(match character {
            '\\' => escaped(&mut rest)?,
            '\0'..='\x1f' => return Err(INVALID_MARKDOWN.to_owned()),
            _ => character,
        });
    }
    Ok(value)
}

/// The character of a JSON5 escape, read after its backslash. Foundation's decoder refuses each escape that is not listed
/// here, where the JSON5 grammar gives the character itself.
fn escaped(rest: &mut Chars<'_>) -> Result<char, String> {
    let character = match rest.next().ok_or(INVALID_MARKDOWN)? {
        itself @ ('"' | '\'' | '\\' | '/' | '\n' | '\r') => itself,
        'b' => '\x08',
        'f' => '\x0c',
        'n' => '\n',
        'r' => '\r',
        't' => '\t',
        'x' => char::from_u32(hex_digits(rest, 2)?.into()).ok_or(INVALID_MARKDOWN)?,
        'u' => utf16_escape(rest)?,
        _ => return Err(INVALID_MARKDOWN.to_owned()),
    };
    if character == '\0' {
        return Err(INVALID_MARKDOWN.to_owned());
    }
    Ok(character)
}

/// The character of a UTF-16 escape, whose high surrogate takes a second escape.
fn utf16_escape(rest: &mut Chars<'_>) -> Result<char, String> {
    let mut units = vec![hex_digits(rest, 4)?];
    if (0xd800..0xdc00).contains(&units[0]) {
        *rest = rest.as_str().strip_prefix("\\u").ok_or(INVALID_MARKDOWN)?.chars();
        units.push(hex_digits(rest, 4)?);
    }
    let decoded = char::decode_utf16(units).next().and_then(Result::ok);
    Ok(decoded.ok_or(INVALID_MARKDOWN)?)
}

fn hex_digits(rest: &mut Chars<'_>, count: usize) -> Result<u16, String> {
    let mut value = 0;
    for _ in 0..count {
        let digit = rest.next().and_then(|character| character.to_digit(16));
        value = value * 16 + digit.ok_or(INVALID_MARKDOWN)?;
    }
    u16::try_from(value).map_err(|_| INVALID_MARKDOWN.to_owned())
}

#[cfg(test)]
mod tests;
