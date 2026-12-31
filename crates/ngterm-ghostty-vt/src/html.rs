//! HTML read-back with its colors resolved, as Ghostty's app copies it: `src/Surface.zig` gives its formatter the
//! current palette (`Options.palette`) and, but for a `mixed` copy, the screen's colors (`Options.background`,
//! `Options.foreground`). The C API has no option for either (`formatter.h`), so they are written into the
//! formatter's markup here, byte for byte as `src/terminal/formatter.zig` and `src/terminal/style.zig` write them.

use std::fmt::Write as _;

use crate::format::{Format, FormatExtras, FormatOptions, Region};
use crate::{Error, Terminal, TerminalColors};

/// The start of each element the formatter styles. Text and link targets have their `<` and `"` escaped, so neither
/// can hold it.
const ELEMENT: &str = "<div style=\"";
/// The style of the element around a page of the screen.
const PAGE: &str = "font-family: monospace; white-space: pre;";
const PALETTE_START: &str = "var(--vt-palette-";

/// How [`Terminal::format_html`] lays the text out and colors it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct HtmlOptions {
    /// Join soft-wrapped rows into one line.
    pub unwrap: bool,
    /// Drop trailing whitespace of non-blank lines.
    pub trim: bool,
    /// Put the terminal's background and foreground on the element around the text.
    pub screen_colors: bool,
}

impl Terminal {
    /// `region` as HTML that needs no style sheet: each palette color is the `rgb()` the terminal has for it now.
    /// `None` for [`Region::Selection`] with no selection.
    ///
    /// # Errors
    ///
    /// As [`Terminal::format`].
    pub fn format_html(&mut self, region: Region, options: HtmlOptions) -> Result<Option<String>, Error> {
        let format = FormatOptions {
            format: Format::Html,
            unwrap: options.unwrap,
            trim: options.trim,
            extras: FormatExtras::empty(),
        };
        let Some(html) = self.format(region, format)? else {
            return Ok(None);
        };
        let html = String::from_utf8_lossy(&html);
        Ok(Some(resolve_colors(&html, &self.colors(), options.screen_colors)))
    }
}

fn resolve_colors(html: &str, colors: &TerminalColors, screen_colors: bool) -> String {
    let mut out = String::with_capacity(html.len());
    let mut elements = html.split(ELEMENT);
    out.push_str(elements.next().unwrap_or_default());
    for element in elements {
        let (style, content) = element.split_at(element.find('"').unwrap_or(element.len()));
        out.push_str(ELEMENT);
        push_style(&mut out, style, colors);
        if screen_colors && style == PAGE {
            push_screen_colors(&mut out, colors);
        }
        out.push_str(content);
    }
    out
}

/// `style` with each palette variable replaced by its color.
fn push_style(out: &mut String, style: &str, colors: &TerminalColors) {
    let mut parts = style.split(PALETTE_START);
    out.push_str(parts.next().unwrap_or_default());
    for part in parts {
        let resolved = part
            .split_once(')')
            .and_then(|(index, rest)| Some((colors.palette[usize::from(index.parse::<u8>().ok()?)], rest)));
        if let Some((color, rest)) = resolved {
            let _ = write!(out, "rgb({}, {}, {}){rest}", color.r, color.g, color.b);
        } else {
            out.push_str(PALETTE_START);
            out.push_str(part);
        }
    }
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
    use crate::Rgb;

    const PLAIN_PAGE: &str = "<div style=\"font-family: monospace; white-space: pre;\">";
    const MIXED: HtmlOptions = HtmlOptions {
        unwrap: true,
        trim: true,
        screen_colors: false,
    };
    const WHOLE: HtmlOptions = HtmlOptions {
        screen_colors: true,
        ..MIXED
    };

    fn html(terminal: &mut Terminal, options: HtmlOptions) -> String {
        terminal.format_html(Region::Screen, options).unwrap().unwrap()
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
            html(&mut terminal, MIXED),
            format!("{PLAIN_PAGE}<div style=\"display: inline;color: rgb(171, 205, 239);\">red</div></div>")
        );
    }

    // The same file: "Page html with background and foreground colors".
    #[test]
    fn the_screen_colors_go_on_the_page_when_asked_for() {
        let mut terminal = written("hello");
        assert_eq!(html(&mut terminal, MIXED), format!("{PLAIN_PAGE}hello</div>"));
        assert_eq!(
            html(&mut terminal, WHOLE),
            format!("{PLAIN_PAGE}hello</div>"),
            "none is set"
        );
        terminal
            .set_default_colors(Some(Rgb::new(0xab, 0xcd, 0xef)), Some(Rgb::new(0x12, 0x34, 0x56)), None)
            .unwrap();
        assert_eq!(
            html(&mut terminal, WHOLE),
            "<div style=\"font-family: monospace; white-space: pre;background-color: #123456;color: #abcdef;\">hello</div>"
        );
        assert_eq!(html(&mut terminal, MIXED), format!("{PLAIN_PAGE}hello</div>"));
        terminal.vt_write(b"\x1b]11;rgb:01/02/03\x1b\\");
        let programs = html(&mut terminal, WHOLE);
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
        let themed = html(&mut terminal, MIXED);
        assert!(
            themed.contains(
                "color: rgb(1, 2, 3);background-color: rgb(4, 5, 6);text-decoration-color: rgb(7, 8, 9);text-decoration-line: underline;"
            ),
            "{themed}"
        );
        terminal.vt_write(b"\x1b]4;208;rgb:0a/0b/0c\x1b\\");
        let programs = html(&mut terminal, MIXED);
        assert!(
            programs.contains("color: rgb(10, 11, 12);background-color: rgb(4, 5, 6);"),
            "{programs}"
        );
        terminal.vt_write(b"\x1b]104;208\x1b\\");
        assert_eq!(html(&mut terminal, MIXED), themed);
    }

    #[test]
    fn text_and_links_that_look_like_a_style_stay_as_they_are() {
        let look = "<div style=\"color: var(--vt-palette-1);\">";
        let mut terminal = written(&format!(
            "{look}\x1b]8;;https://example.com/var(--vt-palette-1)\x1b\\link\x1b]8;;\x1b\\"
        ));
        assert_eq!(
            html(&mut terminal, MIXED),
            format!(
                "{PLAIN_PAGE}&lt;div style=&quot;color: var(--vt-palette-1);&quot;&gt;\
                 <a href=\"https://example.com/var(--vt-palette-1)\">link</a></div>"
            )
        );
    }

    #[test]
    fn a_variable_outside_the_palette_stays_as_it_is() {
        let colors = Terminal::new(1, 1).unwrap().colors();
        for style in ["color: var(--vt-palette-256);", "color: var(--vt-palette-1"] {
            let element = format!("<div style=\"{style}\">x</div>");
            assert_eq!(resolve_colors(&element, &colors, true), element);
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
        let html = html(&mut terminal, WHOLE);
        let pages = html.matches("font-family: monospace").count();
        assert!(pages > 1, "{pages}");
        assert_eq!(
            html.matches("background-color: #020202;color: #010101;\">").count(),
            pages
        );
        assert!(!html.contains("var("));
    }

    #[test]
    fn no_selection_is_no_html() {
        let mut terminal = written("text");
        assert_eq!(terminal.format_html(Region::Selection, MIXED), Ok(None));
    }
}
