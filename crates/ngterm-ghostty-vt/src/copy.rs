//! Read-back as Ghostty's app copies it: `src/Surface.zig` gives its formatter the current palette
//! (`Options.palette`), the screen's colors (`Options.background`, `Options.foreground`; not for the HTML of a `mixed`
//! copy) and `clipboard-codepoint-map` (`Options.codepoint_map`). The C API has no option for any of them
//! (`formatter.h`), so they are written into the formatter's output here, in one pass and in the form of
//! `src/terminal/formatter.zig` and `src/terminal/style.zig`.
//!
//! Two differences stay, as the output does not show what they need. Ghostty repeats OSC 10 and OSC 11, with the same
//! colors, at each page of its memory; here they come once, first. An entry for U+0020 also takes cells without
//! text where the formatter writes them as spaces: a gap the program skipped over (HTML, untrimmed plain text, a gap at
//! a soft wrap in VT), and cells it erased with a background color (HTML).

use std::fmt::Write as _;

use crate::format::{Format, FormatExtras, FormatOptions, Region};
use crate::{Error, Rgb, Terminal, TerminalColors};

/// The start of each element the formatter styles.
const ELEMENT: &str = "<div style=\"";
/// The style of the element around a page of the screen.
const PAGE: &str = "font-family: monospace; white-space: pre;";
/// A palette color of the formatter is `var(--vt-palette-N)`.
const VARIABLE: &str = "var";
const PALETTE_INDEX: &str = "(--vt-palette-";
const ESCAPE: char = '\x1b';
const STRING_END: &str = "\x1b\\";

/// What a codepoint is copied as.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Replacement {
    /// Another codepoint; one that is no Unicode scalar value reads U+FFFD in plain and VT text.
    Codepoint(u32),
    Text(String),
}

/// Codepoints to replace in a copy (Ghostty's `clipboard-codepoint-map`). For a codepoint in more than one range, the
/// range added last counts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct CodepointMap {
    entries: Vec<(u32, u32, Replacement)>,
}

impl CodepointMap {
    /// Replaces each codepoint from `first` to `last`, both included.
    pub fn add(&mut self, first: u32, last: u32, replacement: Replacement) {
        self.entries.push((first, last, replacement));
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn get(&self, codepoint: u32) -> Option<&Replacement> {
        self.entries
            .iter()
            .rev()
            .find(|(first, last, _)| (*first..=*last).contains(&codepoint))
            .map(|(_, _, replacement)| replacement)
    }
}

/// How [`Terminal::format_copy`] lays the text out and colors it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CopyOptions<'a> {
    pub format: Format,
    /// Join soft-wrapped rows into one line.
    pub unwrap: bool,
    /// Drop trailing whitespace of non-blank lines.
    pub trim: bool,
    /// Give styled text the terminal's background and foreground: OSC 10 and OSC 11 ahead of VT text, the style of the
    /// element around HTML.
    pub screen_colors: bool,
    /// The codepoints of the text to replace; links stay as they are.
    pub codepoints: &'a CodepointMap,
}

impl Terminal {
    /// `region` as text that needs nothing of this terminal: each palette color is the RGB the terminal has for it now.
    /// `None` for [`Region::Selection`] with no selection.
    ///
    /// # Errors
    ///
    /// As [`Terminal::format`].
    pub fn format_copy(&mut self, region: Region, options: CopyOptions<'_>) -> Result<Option<String>, Error> {
        let format = FormatOptions {
            format: options.format,
            unwrap: options.unwrap,
            trim: options.trim,
            extras: FormatExtras::empty(),
        };
        let colors = self.colors();
        let map = options.codepoints;
        self.format_with(region, format, |output| {
            let output = String::from_utf8_lossy(output);
            match options.format {
                // the spaces a trimmed copy keeps are gaps to the formatter, which it does not map
                Format::Plain if map.is_empty() => output.into_owned(),
                Format::Plain => replaced(&output, map, options.trim),
                Format::Vt => vt(&output, &colors, options.screen_colors, map),
                Format::Html => html(&output, &colors, options.screen_colors, map),
            }
        })
    }
}

fn replaced(text: &str, map: &CodepointMap, keep_spaces: bool) -> String {
    let mut out = String::with_capacity(text.len());
    push_text(&mut out, text, map, keep_spaces);
    out
}

/// `text` of the formatter's plain or VT output, mapped; its line ends are no text of a cell.
fn push_text(out: &mut String, text: &str, map: &CodepointMap, keep_spaces: bool) {
    if map.is_empty() {
        out.push_str(text);
        return;
    }
    for character in text.chars() {
        let kept = matches!(character, '\r' | '\n') || (keep_spaces && character == ' ');
        match map.get(u32::from(character)).filter(|_| !kept) {
            None => out.push(character),
            Some(Replacement::Codepoint(codepoint)) => {
                out.push(char::from_u32(*codepoint).unwrap_or(char::REPLACEMENT_CHARACTER));
            }
            Some(Replacement::Text(text)) => out.push_str(text),
        }
    }
}

/// The formatter's VT `output`, colored and mapped. A cell holds no ESC, so each one starts a sequence of the
/// formatter: an SGR, a cursor step or erase, or the OSC 8 of a link, which only its string terminator ends.
fn vt(output: &str, colors: &TerminalColors, screen_colors: bool, map: &CodepointMap) -> String {
    let mut out = String::with_capacity(output.len() + 64);
    if screen_colors {
        for (command, color) in [(10, colors.foreground), (11, colors.background)] {
            if let Some(Rgb { r, g, b }) = color {
                let _ = write!(out, "\x1b]{command};rgb:{r:02x}/{g:02x}/{b:02x}{STRING_END}");
            }
        }
    }
    let mut rest = output;
    while let Some(start) = rest.find(ESCAPE) {
        let (text, sequences) = rest.split_at(start);
        push_text(&mut out, text, map, false);
        let (sequence, after) = sequences.split_at(sequence_len(sequences));
        push_sequence(&mut out, sequence, colors);
        rest = after;
    }
    push_text(&mut out, rest, map, false);
    out
}

/// The length of the escape sequence `text` starts with.
fn sequence_len(text: &str) -> usize {
    let body = &text[ESCAPE.len_utf8()..];
    let end = if body.starts_with(']') {
        body.find(STRING_END).map(|end| end + STRING_END.len())
    } else {
        body.find(|character: char| character.is_ascii_alphabetic())
            .map(|end| end + 1)
    };
    end.map_or(text.len(), |end| ESCAPE.len_utf8() + end)
}

/// `sequence`, with the RGB of the color when it is an SGR that names one by its index.
fn push_sequence(out: &mut String, sequence: &str, colors: &TerminalColors) {
    let color = sequence
        .strip_prefix("\x1b[")
        .and_then(|body| body.strip_suffix('m'))
        .and_then(|body| body.split_once(";5;"))
        .filter(|(target, _)| matches!(*target, "38" | "48" | "58"))
        .and_then(|(target, index)| Some((target, colors.palette[usize::from(index.parse::<u8>().ok()?)])));
    match color {
        Some((target, Rgb { r, g, b })) => {
            let _ = write!(out, "\x1b[{target};2;{r};{g};{b}m");
        }
        None => out.push_str(sequence),
    }
}

/// The formatter's HTML `output`, colored and mapped. Text and link targets have their `<`, `>` and `"` escaped, so
/// each `<` starts an element of the formatter and the next `>` ends it.
fn html(output: &str, colors: &TerminalColors, screen_colors: bool, map: &CodepointMap) -> String {
    let palette = colors.palette.map(|Rgb { r, g, b }| format!("rgb({r}, {g}, {b})"));
    let mut out = String::with_capacity(output.len());
    let mut rest = output;
    while let Some(start) = rest.find('<') {
        let (text, elements) = rest.split_at(start);
        push_html_text(&mut out, text, map);
        let (element, after) = elements.split_at(elements.find('>').map_or(elements.len(), |end| end + 1));
        push_element(&mut out, element, &palette, colors, screen_colors);
        rest = after;
    }
    push_html_text(&mut out, rest, map);
    out
}

fn push_element(
    out: &mut String,
    element: &str,
    palette: &[String; 256],
    colors: &TerminalColors,
    screen_colors: bool,
) {
    let styled = element
        .strip_prefix(ELEMENT)
        .and_then(|element| element.split_once('"'));
    let Some((style, end)) = styled else {
        out.push_str(element);
        return;
    };
    out.push_str(ELEMENT);
    push_style(out, style, palette);
    if screen_colors && style == PAGE {
        push_screen_colors(out, colors);
    }
    out.push('"');
    out.push_str(end);
}

/// Text between elements, mapped by the characters it stands for and escaped again as the formatter escapes.
fn push_html_text(out: &mut String, text: &str, map: &CodepointMap) {
    if map.is_empty() {
        out.push_str(text);
        return;
    }
    let mut rest = text;
    while let Some(character) = rest.chars().next() {
        let len = match character {
            '&' => rest.find(';').map_or(rest.len(), |end| end + 1),
            _ => character.len_utf8(),
        };
        let (written, after) = rest.split_at(len);
        let replacement = html_codepoint(written)
            .filter(|_| character != '\n')
            .and_then(|codepoint| map.get(codepoint));
        match replacement {
            None => out.push_str(written),
            Some(Replacement::Codepoint(codepoint)) => push_escaped(out, *codepoint),
            Some(Replacement::Text(text)) => text.chars().for_each(|c| push_escaped(out, u32::from(c))),
        }
        rest = after;
    }
}

/// The codepoint `written` stands for: a character, or one of the formatter's entities.
fn html_codepoint(written: &str) -> Option<u32> {
    match written {
        "&lt;" => Some(u32::from('<')),
        "&gt;" => Some(u32::from('>')),
        "&amp;" => Some(u32::from('&')),
        "&quot;" => Some(u32::from('"')),
        _ => match written.strip_prefix("&#") {
            Some(number) => number.strip_suffix(';')?.parse().ok(),
            None => written.chars().next().map(u32::from),
        },
    }
}

/// `codepoint` as the formatter writes it into HTML (`writeCodepoint`).
fn push_escaped(out: &mut String, codepoint: u32) {
    match char::from_u32(codepoint) {
        Some('<') => out.push_str("&lt;"),
        Some('>') => out.push_str("&gt;"),
        Some('&') => out.push_str("&amp;"),
        Some('"') => out.push_str("&quot;"),
        Some('\'') => out.push_str("&#39;"),
        Some(ascii) if ascii.is_ascii() => out.push(ascii),
        _ => {
            let _ = write!(out, "&#{codepoint};");
        }
    }
}

/// `style` with each palette variable replaced by its color. A whole scrollback has a style for each colored word, so
/// this looks for one character and not for the name of the variable, which costs a new search each time.
fn push_style(out: &mut String, style: &str, palette: &[String; 256]) {
    let mut rest = style;
    while let Some(open) = rest.find('(') {
        let (before, value) = rest.split_at(open);
        let resolved = before
            .strip_suffix(VARIABLE)
            .and_then(|before| Some((before, value.strip_prefix(PALETTE_INDEX)?.split_once(')')?)))
            .and_then(|(before, (index, after))| {
                Some((before, &palette[usize::from(index.parse::<u8>().ok()?)], after))
            });
        if let Some((before, color, after)) = resolved {
            out.push_str(before);
            out.push_str(color);
            rest = after;
        } else {
            out.push_str(&rest[..=open]);
            rest = &rest[open + 1..];
        }
    }
    out.push_str(rest);
}

fn push_screen_colors(out: &mut String, colors: &TerminalColors) {
    for (property, color) in [("background-color", colors.background), ("color", colors.foreground)] {
        if let Some(color) = color {
            let _ = write!(out, "{property}: #{:02x}{:02x}{:02x};", color.r, color.g, color.b);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAIN_PAGE: &str = "<div style=\"font-family: monospace; white-space: pre;\">";
    static NO_MAP: CodepointMap = CodepointMap { entries: Vec::new() };
    const MIXED: CopyOptions<'static> = CopyOptions {
        format: Format::Html,
        unwrap: true,
        trim: true,
        screen_colors: false,
        codepoints: &NO_MAP,
    };
    const WHOLE: CopyOptions<'static> = CopyOptions {
        screen_colors: true,
        ..MIXED
    };
    const VT: CopyOptions<'static> = CopyOptions {
        format: Format::Vt,
        ..WHOLE
    };
    const PLAIN: CopyOptions<'static> = CopyOptions {
        format: Format::Plain,
        ..WHOLE
    };

    fn copy(terminal: &mut Terminal, options: CopyOptions<'_>) -> String {
        terminal.format_copy(Region::Screen, options).unwrap().unwrap()
    }

    fn map(entries: &[(u32, u32, Replacement)]) -> CodepointMap {
        let mut map = CodepointMap::default();
        for (first, last, replacement) in entries {
            map.add(*first, *last, replacement.clone());
        }
        map
    }

    fn text(text: &str) -> Replacement {
        Replacement::Text(text.to_owned())
    }

    fn written(input: &str) -> Terminal {
        let mut terminal = Terminal::new(80, 4).unwrap();
        terminal.vt_write(input.as_bytes());
        terminal
    }

    // Ghostty src/terminal/formatter.zig at LIBGHOSTTY_VT_REV: "Page html with palette option emits RGB".
    #[test]
    fn a_palette_color_is_ghosttys_rgb() {
        let mut terminal = written("\x1b]4;1;rgb:ab/cd/ef\x1b\\\x1b[31mred");
        assert_eq!(
            copy(&mut terminal, MIXED),
            format!("{PLAIN_PAGE}<div style=\"display: inline;color: rgb(171, 205, 239);\">red</div></div>")
        );
    }

    // The same file: "Page html with background and foreground colors".
    #[test]
    fn the_screen_colors_go_on_the_page_when_asked_for() {
        let mut terminal = written("hello");
        assert_eq!(copy(&mut terminal, MIXED), format!("{PLAIN_PAGE}hello</div>"));
        assert_eq!(
            copy(&mut terminal, WHOLE),
            format!("{PLAIN_PAGE}hello</div>"),
            "none is set"
        );
        terminal
            .set_default_colors(Some(Rgb::new(0xab, 0xcd, 0xef)), Some(Rgb::new(0x12, 0x34, 0x56)), None)
            .unwrap();
        assert_eq!(
            copy(&mut terminal, WHOLE),
            "<div style=\"font-family: monospace; white-space: pre;background-color: #123456;color: #abcdef;\">hello</div>"
        );
        assert_eq!(copy(&mut terminal, MIXED), format!("{PLAIN_PAGE}hello</div>"));
        terminal.vt_write(b"\x1b]11;rgb:01/02/03\x1b\\");
        let programs = copy(&mut terminal, WHOLE);
        assert!(
            programs.contains("background-color: #010203;color: #abcdef;"),
            "{programs}"
        );
    }

    #[test]
    fn every_colored_part_takes_the_palette_of_the_moment() {
        let mut terminal = written("\x1b[38;5;208;48;5;17;4;58;5;255mx");
        let mut palette = *terminal.default_palette();
        (palette[208], palette[17], palette[255]) = (Rgb::new(1, 2, 3), Rgb::new(4, 5, 6), Rgb::new(7, 8, 9));
        terminal.set_default_palette(Some(&palette)).unwrap();
        let themed = copy(&mut terminal, MIXED);
        assert!(
            themed.contains(
                "color: rgb(1, 2, 3);background-color: rgb(4, 5, 6);text-decoration-color: rgb(7, 8, 9);text-decoration-line: underline;"
            ),
            "{themed}"
        );
        terminal.vt_write(b"\x1b]4;208;rgb:0a/0b/0c\x1b\\");
        let programs = copy(&mut terminal, MIXED);
        assert!(
            programs.contains("color: rgb(10, 11, 12);background-color: rgb(4, 5, 6);"),
            "{programs}"
        );
        terminal.vt_write(b"\x1b]104;208\x1b\\");
        assert_eq!(copy(&mut terminal, MIXED), themed);
    }

    #[test]
    fn text_and_links_that_look_like_a_style_stay_as_they_are() {
        let look = "<div style=\"color: var(--vt-palette-1);\">";
        let mut terminal = written(&format!(
            "{look}\x1b]8;;https://example.com/var(--vt-palette-1)\x1b\\link\x1b]8;;\x1b\\"
        ));
        assert_eq!(
            copy(&mut terminal, MIXED),
            format!(
                "{PLAIN_PAGE}&lt;div style=&quot;color: var(--vt-palette-1);&quot;&gt;\
                 <a href=\"https://example.com/var(--vt-palette-1)\">link</a></div>"
            )
        );
    }

    #[test]
    fn a_palette_color_beside_other_values_in_parentheses_is_replaced() {
        let mut terminal = written("\x1b]4;1;rgb:ab/cd/ef\x1b\\\x1b[7;38;2;1;2;3;48;5;1mx");
        assert_eq!(
            copy(&mut terminal, MIXED),
            format!(
                "{PLAIN_PAGE}<div style=\"display: inline;color: rgb(1, 2, 3);background-color: rgb(171, 205, 239);\
                 filter: invert(100%);\">x</div></div>"
            )
        );
    }

    #[test]
    fn a_variable_outside_the_palette_stays_as_it_is() {
        let colors = Terminal::new(1, 1).unwrap().colors();
        for style in ["color: var(--vt-palette-256);", "color: var(--vt-palette-1"] {
            let element = format!("<div style=\"{style}\">x</div>");
            assert_eq!(html(&element, &colors, true, &NO_MAP), element);
        }
    }

    // The formatter closes and reopens the page's element at each page of its memory.
    #[test]
    fn every_page_of_a_long_scrollback_has_the_screen_colors() {
        let mut terminal = Terminal::new(215, 500).unwrap();
        terminal
            .set_default_colors(Some(Rgb::new(1, 1, 1)), Some(Rgb::new(2, 2, 2)), None)
            .unwrap();
        terminal.vt_write("\x1b[31mred\r\n".repeat(499).as_bytes());
        let html = copy(&mut terminal, WHOLE);
        let vt = copy(&mut terminal, VT);
        assert_eq!((vt.matches("\x1b]10;").count(), vt.matches("\x1b]11;").count()), (1, 1));
        let pages = html.matches("font-family: monospace").count();
        assert!(pages > 1, "{pages}");
        assert_eq!(
            html.matches("background-color: #020202;color: #010101;\">").count(),
            pages
        );
        assert!(!html.contains("var("));
    }

    #[test]
    fn no_selection_is_no_copy() {
        let mut terminal = written("text");
        assert_eq!(terminal.format_copy(Region::Selection, MIXED), Ok(None));
    }

    // The same file: "Page VT with palette option emits RGB" and "Page VT with background and foreground colors".
    #[test]
    fn vt_text_has_ghosttys_colors() {
        let mut terminal = written("\x1b]4;1;rgb:ab/cd/ef\x1b\\\x1b[31mred");
        assert_eq!(
            copy(&mut terminal, VT),
            "\x1b[0m\x1b[38;2;171;205;239mred\x1b[0m",
            "no screen color is set"
        );
        terminal
            .set_default_colors(Some(Rgb::new(0xab, 0xcd, 0xef)), Some(Rgb::new(0x12, 0x34, 0x56)), None)
            .unwrap();
        let colored = "\x1b]10;rgb:ab/cd/ef\x1b\\\x1b]11;rgb:12/34/56\x1b\\\x1b[0m\x1b[38;2;171;205;239mred\x1b[0m";
        assert_eq!(copy(&mut terminal, VT), colored);
        terminal.vt_write(b"\x1b]11;rgb:01/02/03\x1b\\");
        assert_eq!(copy(&mut terminal, VT), colored.replace("12/34/56", "01/02/03"));
    }

    #[test]
    fn every_indexed_color_of_vt_text_is_rgb_and_the_rest_stays() {
        let mut terminal = written(
            "\x1b[1;4:3;38;5;208;48;5;17;58;5;255mx\x1b[0;38;2;5;5;5my\x1b[0m\x1b[5Cz\r\n\x1b[44m\x1b[3X\x1b[0m\r\nend",
        );
        let mut palette = *terminal.default_palette();
        for (index, color) in [(208, 1), (17, 2), (255, 3), (4, 4)] {
            palette[index] = Rgb::new(color, color, color);
        }
        terminal.set_default_palette(Some(&palette)).unwrap();
        assert_eq!(
            copy(&mut terminal, VT),
            "\x1b[0m\x1b[1m\x1b[4:3m\x1b[38;2;1;1;1m\x1b[48;2;2;2;2m\x1b[58;2;3;3;3mx\
             \x1b[0m\x1b[38;2;5;5;5my\x1b[5C\x1b[0mz\r\n\
             \x1b[0m\x1b[48;2;4;4;4m\x1b[3X\x1b[3C\x1b[0m\r\nend"
        );
    }

    #[test]
    fn text_and_links_that_look_like_a_sequence_stay_as_they_are() {
        let look = "[38;5;1m]10;rgb:ff/ff/ff\u{241b}[38;5;1m";
        let link = "https://example.com/[38;5;1m]11;m";
        let mut terminal = written(&format!("{look}\x1b]8;id=[38;5;2m;{link}\x1b\\link\x1b]8;;\x1b\\"));
        assert_eq!(
            copy(&mut terminal, VT),
            format!("{look}\x1b]8;id=[38;5;2m;{link}\x1b\\link\x1b]8;;\x1b\\")
        );
        let replace = map(&[(u32::from('m'), u32::from('m'), text("M"))]);
        let mapped = CopyOptions {
            codepoints: &replace,
            ..VT
        };
        assert_eq!(
            copy(&mut terminal, mapped),
            format!(
                "{}\x1b]8;id=[38;5;2m;{link}\x1b\\link\x1b]8;;\x1b\\",
                look.replace('m', "M")
            ),
            "the map changes the text alone"
        );
    }

    // The same file: the "Page codepoint_map" tests.
    #[test]
    fn a_map_replaces_ranges_and_its_last_entry_counts() {
        let mut terminal = written("hello world");
        for (entries, expected) in [
            (vec![(0x6f, 0x6f, Replacement::Codepoint(0x78))], "hellx wxrld"),
            (
                vec![
                    (0x6f, 0x6f, Replacement::Codepoint(0x78)),
                    (0x6f, 0x6f, Replacement::Codepoint(0x79)),
                ],
                "helly wyrld",
            ),
            (vec![(0x6f, 0x6f, text("XYZ"))], "hellXYZ wXYZrld"),
            (vec![(0x6c, 0x6f, text(""))], "he wrd"),
            (
                vec![(0x61, 0x7a, text("-")), (0x6c, 0x6c, Replacement::Codepoint(0x4c))],
                "--LL- ---L-",
            ),
            (vec![(0x68, 0x68, Replacement::Codepoint(0xd800))], "\u{fffd}ello world"),
        ] {
            let codepoints = map(&entries);
            let options = CopyOptions {
                codepoints: &codepoints,
                ..PLAIN
            };
            assert_eq!(copy(&mut terminal, options), expected, "{entries:?}");
        }
        assert_eq!(copy(&mut terminal, PLAIN), "hello world");
    }

    #[test]
    fn a_map_reaches_the_text_of_each_format_and_each_codepoint_of_a_cluster() {
        let mut terminal = written("\x1b[1m\u{2500}<e\u{301}\x1b[0m\r\nnext");
        let codepoints = map(&[
            (0x2500, 0x2500, text("<a & 'b'>\u{2502}")),
            (0x3c, 0x3c, Replacement::Codepoint(0x26)),
            (0x301, 0x301, Replacement::Codepoint(0x300)),
            // a line end and a character of the markup
            (0x0a, 0x0d, text("!")),
            (0x64, 0x64, text("!")),
        ]);
        let copied = |terminal: &mut Terminal, format| {
            let options = CopyOptions {
                format,
                codepoints: &codepoints,
                ..MIXED
            };
            copy(terminal, options)
        };
        assert_eq!(copied(&mut terminal, Format::Plain), "<a & 'b'>\u{2502}&e\u{300}\nnext");
        assert_eq!(
            copied(&mut terminal, Format::Vt),
            "\x1b[0m\x1b[1m<a & 'b'>\u{2502}&e\u{300}\x1b[0m\r\nnext"
        );
        assert_eq!(
            copied(&mut terminal, Format::Html),
            format!(
                "{PLAIN_PAGE}<div style=\"display: inline;font-weight: bold;\">\
                 &lt;a &amp; &#39;b&#39;&gt;&#9474;&amp;e&#768;</div>\nnext</div>"
            )
        );
    }

    #[test]
    fn each_character_html_escapes_is_mapped_by_what_it_stands_for() {
        let mut terminal = written("<>&\"'\u{e9}\x1b]8;;https://example.com/?a&b\x1b\\&\x1b]8;;\x1b\\");
        let codepoints = map(&[
            (0x3c, 0x3c, text("1")),
            (0x3e, 0x3e, text("2")),
            (0x26, 0x26, text("3")),
            (0x22, 0x22, text("4")),
            (0x27, 0x27, text("5")),
            (0xe9, 0xe9, text("6")),
        ]);
        let options = CopyOptions {
            codepoints: &codepoints,
            ..MIXED
        };
        assert_eq!(
            copy(&mut terminal, options),
            format!("{PLAIN_PAGE}123456<a href=\"https://example.com/?a&amp;b\">3</a></div>")
        );
    }

    #[test]
    fn a_map_of_the_space_leaves_a_trimmed_plain_copy_alone() {
        let mut terminal = written("a b");
        let codepoints = map(&[(0x20, 0x20, text("_"))]);
        let trimmed = CopyOptions {
            codepoints: &codepoints,
            ..PLAIN
        };
        assert_eq!(copy(&mut terminal, trimmed), "a b");
        let untrimmed = CopyOptions { trim: false, ..trimmed };
        assert_eq!(copy(&mut terminal, untrimmed), "a_b");
        let vt = CopyOptions {
            format: Format::Vt,
            ..trimmed
        };
        assert_eq!(copy(&mut terminal, vt), "a_b");
    }
}
