//! Reading a terminal's content back as text (`formatter.h`): plain text, VT sequences or HTML, of a region of the
//! active screen or of the selection. The formatter borrows the terminal and reads it live, so it is created, run and
//! freed inside one call that holds the terminal (`&mut`); only owned bytes come out.
//!
//! VT output can carry terminal state around the cells as well ([`FormatExtras`]: the cursor, modes, palette,
//! scrolling region, charsets, keyboard state), so that its bytes written into a fresh terminal of the same size restore
//! that state too. A reader of text alone passes none, the default.

use bitflags::bitflags;

use crate::selection::{Point, PointTag};
use crate::{Error, Handle, Terminal, ffi};

/// The output format.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Format {
    #[default]
    Plain,
    /// VT sequences keeping colors, styles and links.
    Vt,
    Html,
}

impl Format {
    fn raw(self) -> ffi::GhosttyFormatterFormat {
        match self {
            Self::Plain => ffi::GHOSTTY_FORMATTER_FORMAT_PLAIN,
            Self::Vt => ffi::GHOSTTY_FORMATTER_FORMAT_VT,
            Self::Html => ffi::GHOSTTY_FORMATTER_FORMAT_HTML,
        }
    }
}

bitflags! {
    /// The terminal state [`Format::Vt`] output carries besides the cells (`GhosttyFormatterExtras`).
    /// [`Format::Plain`] ignores them all; [`Format::Html`] takes only [`Self::PALETTE`], as a `<style>` block of CSS
    /// variables (`--vt-palette-N`) ahead of the content.
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
    pub struct FormatExtras: ffi::GhosttyFormatterExtras {
        /// The palette, as OSC 4 (in HTML, as CSS variables).
        const PALETTE = ffi::GHOSTTY_FORMATTER_EXTRA_PALETTE;
        /// The modes that differ from their defaults, as `CSI h` and `CSI l`.
        const MODES = ffi::GHOSTTY_FORMATTER_EXTRA_MODES;
        /// The scrolling region, as DECSTBM and DECSLRM.
        const SCROLLING_REGION = ffi::GHOSTTY_FORMATTER_EXTRA_SCROLLING_REGION;
        /// The tab stops, all cleared and then set one by one.
        const TABSTOPS = ffi::GHOSTTY_FORMATTER_EXTRA_TABSTOPS;
        /// The working directory, as OSC 7.
        const PWD = ffi::GHOSTTY_FORMATTER_EXTRA_PWD;
        /// The keyboard modes, such as modifyOtherKeys.
        const KEYBOARD = ffi::GHOSTTY_FORMATTER_EXTRA_KEYBOARD;
        /// The cursor position, as CUP.
        const CURSOR = ffi::GHOSTTY_FORMATTER_EXTRA_CURSOR;
        /// The cursor's current SGR style.
        const STYLE = ffi::GHOSTTY_FORMATTER_EXTRA_STYLE;
        /// The cursor's open hyperlink, as OSC 8. Cell hyperlinks are always included in VT output.
        const HYPERLINK = ffi::GHOSTTY_FORMATTER_EXTRA_HYPERLINK;
        /// Character protection, as DECSCA.
        const PROTECTION = ffi::GHOSTTY_FORMATTER_EXTRA_PROTECTION;
        /// The Kitty keyboard protocol state, as `CSI > u` and `CSI = u`.
        const KITTY_KEYBOARD = ffi::GHOSTTY_FORMATTER_EXTRA_KITTY_KEYBOARD;
        /// The character set designations and invocations.
        const CHARSETS = ffi::GHOSTTY_FORMATTER_EXTRA_CHARSETS;
        /// Every screen-level extra: the cursor and what it carries.
        const SCREEN = Self::CURSOR.bits()
            | Self::STYLE.bits()
            | Self::HYPERLINK.bits()
            | Self::PROTECTION.bits()
            | Self::KITTY_KEYBOARD.bits()
            | Self::CHARSETS.bits();
        /// What restores a session's visible screen in another terminal, as zmx's `serializeTerminalState`
        /// (`src/util.zig` at `8bab1f0`, upstream's `ZMX_REV`) formats it: the modes, the scrolling region, the
        /// keyboard modes and every screen extra. The palette goes as color overrides of their own, and the working
        /// directory without the sentinel the formatter adds. zmx leaves the tab stops out (with the formatter it pins
        /// they moved the cursor after its CUP); this formatter writes them ahead of the cells, so [`Self::TABSTOPS`]
        /// may be added.
        const RESTORE = Self::MODES.bits() | Self::SCROLLING_REGION.bits() | Self::KEYBOARD.bits() | Self::SCREEN.bits();
    }
}

/// How the text is laid out.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct FormatOptions {
    pub format: Format,
    /// Join soft-wrapped rows into one line.
    pub unwrap: bool,
    /// Drop trailing whitespace of non-blank lines. VT output with `trim = false` also keeps trailing blank rows.
    pub trim: bool,
    /// The terminal state VT output carries besides the cells; none by default.
    pub extras: FormatExtras,
}

/// What to read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Region {
    /// The visible rows (viewport), top-left to bottom-right.
    Viewport,
    /// The whole active screen: scrollback, then the active area.
    Screen,
    /// The cells from one point to another, inclusive, as a run of text or a rectangle.
    Range { start: Point, end: Point, rectangle: bool },
    /// The installed selection.
    Selection,
}

impl Terminal {
    /// The text of `region`; `None` for [`Region::Selection`] with no selection. A blank region reads as empty in
    /// plain text; untrimmed VT output keeps its rows, and VT output also carries cells with only a background.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidValue`] for a range point outside its space, or the library's result when formatting fails.
    pub fn format(&mut self, region: Region, options: FormatOptions) -> Result<Option<Vec<u8>>, Error> {
        self.format_with(region, options, <[u8]>::to_vec)
    }

    /// [`Self::format`], with `read` given the library's own output, which a whole scrollback makes too large to copy
    /// for nothing.
    pub(crate) fn format_with<T>(
        &mut self,
        region: Region,
        options: FormatOptions,
        read: impl FnOnce(&[u8]) -> T,
    ) -> Result<Option<T>, Error> {
        let Some(selection) = self.region(region)? else {
            return Ok(None);
        };
        let mut formatter: ffi::GhosttyFormatter = std::ptr::null_mut();
        // SAFETY: the terminal is live and borrowed mutably for the whole call, which frees the formatter (its
        // borrower) before returning; `formatter` is a valid out-pointer.
        Error::check(unsafe {
            ffi::ghostty_formatter_terminal_new(std::ptr::null(), &raw mut formatter, self.as_raw())
        })?;
        let formatter = Handle::new(formatter, ffi::ghostty_formatter_free)?;
        configure(&formatter, options, &selection)?;
        let mut ptr: *mut u8 = std::ptr::null_mut();
        let mut len = 0;
        // SAFETY: the formatter is live and its terminal unchanged; the out-pointers are valid.
        Error::check(unsafe {
            ffi::ghostty_formatter_format_alloc(formatter.ptr(), std::ptr::null(), &raw mut ptr, &raw mut len)
        })?;
        // SAFETY: on success `ptr` holds `len` bytes allocated by the default allocator (or is null for none).
        let read = read(unsafe { crate::raw_slice(ptr, len) });
        // SAFETY: frees exactly what `format_alloc` returned, with the same (default) allocator and length; null is
        // allowed.
        unsafe { ffi::ghostty_free(std::ptr::null(), ptr, len) };
        Ok(Some(read))
    }

    /// The snapshot `region` covers, valid until the next mutating call; `None` for a missing selection.
    fn region(&self, region: Region) -> Result<Option<ffi::GhosttySelection>, Error> {
        let last_col = self.cols().saturating_sub(1);
        let snapshot = match region {
            Region::Viewport => {
                let last_row = u32::from(self.rows().saturating_sub(1));
                self.snapshot(
                    Point::new(PointTag::Viewport, 0, 0),
                    Point::new(PointTag::Viewport, last_col, last_row),
                    false,
                )?
            }
            Region::Screen => {
                let last_row = u32::try_from(self.total_rows().saturating_sub(1)).unwrap_or(u32::MAX);
                self.snapshot(
                    Point::new(PointTag::Screen, 0, 0),
                    Point::new(PointTag::Screen, last_col, last_row),
                    false,
                )?
            }
            Region::Range { start, end, rectangle } => self.snapshot(start, end, rectangle)?,
            Region::Selection => return Ok(self.selection_snapshot()),
        };
        Ok(Some(snapshot))
    }
}

/// Set every option of a new formatter, whose own defaults (plain text, trimmed) are not [`FormatOptions`]'s.
fn configure(
    formatter: &Handle<ffi::GhosttyFormatterImpl>,
    options: FormatOptions,
    selection: &ffi::GhosttySelection,
) -> Result<(), Error> {
    let (emit, extras) = (options.format.raw(), options.extras.bits());
    let values: [(ffi::GhosttyFormatterOption, *const std::ffi::c_void); 5] = [
        (ffi::GHOSTTY_FORMATTER_OPT_EMIT, (&raw const emit).cast()),
        (ffi::GHOSTTY_FORMATTER_OPT_UNWRAP, (&raw const options.unwrap).cast()),
        (ffi::GHOSTTY_FORMATTER_OPT_TRIM, (&raw const options.trim).cast()),
        (
            ffi::GHOSTTY_FORMATTER_OPT_SELECTION,
            std::ptr::from_ref(selection).cast(),
        ),
        (ffi::GHOSTTY_FORMATTER_OPT_EXTRAS, (&raw const extras).cast()),
    ];
    for (option, value) in values {
        // SAFETY: the formatter is live; each value is live, has the type its option documents and is copied during
        // the call; the selection is a snapshot of the formatter's terminal, which nothing has changed since.
        Error::check(unsafe { ffi::ghostty_formatter_set(formatter.ptr(), option, value) })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAIN: FormatOptions = FormatOptions {
        format: Format::Plain,
        unwrap: true,
        trim: false,
        extras: FormatExtras::empty(),
    };

    fn text(terminal: &mut Terminal, region: Region, options: FormatOptions) -> Option<String> {
        terminal
            .format(region, options)
            .unwrap()
            .map(|bytes| String::from_utf8(bytes).unwrap())
    }

    #[test]
    fn the_viewport_and_the_screen_read_back() {
        let mut terminal = Terminal::new(8, 2).unwrap();
        assert_eq!(text(&mut terminal, Region::Viewport, PLAIN).as_deref(), Some(""));
        terminal.vt_write(b"one\r\ntwo\r\nthree");
        assert_eq!(
            text(&mut terminal, Region::Viewport, PLAIN).as_deref(),
            Some("two\nthree")
        );
        assert_eq!(
            text(&mut terminal, Region::Screen, PLAIN).as_deref(),
            Some("one\ntwo\nthree")
        );
    }

    #[test]
    fn wrapped_rows_unwrap_and_wide_characters_keep_their_width() {
        let mut terminal = Terminal::new(4, 3).unwrap();
        terminal.vt_write("abcdef\r\n日本".as_bytes());
        assert_eq!(
            text(&mut terminal, Region::Viewport, PLAIN).as_deref(),
            Some("abcdef\n日本")
        );
        let wrapped = FormatOptions { unwrap: false, ..PLAIN };
        assert_eq!(
            text(&mut terminal, Region::Viewport, wrapped).as_deref(),
            Some("abcd\nef\n日本")
        );
    }

    #[test]
    fn a_range_and_the_selection_read_back() {
        let mut terminal = Terminal::new(10, 2).unwrap();
        terminal.vt_write(b"hello  \r\nworld");
        assert_eq!(text(&mut terminal, Region::Selection, PLAIN), None);
        let start = Point::new(PointTag::Viewport, 1, 0);
        let end = Point::new(PointTag::Viewport, 2, 1);
        let range = Region::Range {
            start,
            end,
            rectangle: false,
        };
        assert_eq!(text(&mut terminal, range, PLAIN).as_deref(), Some("ello  \nwor"));
        let trimmed = FormatOptions { trim: true, ..PLAIN };
        assert_eq!(text(&mut terminal, range, trimmed).as_deref(), Some("ello\nwor"));
        terminal.set_selection(start, end, true).unwrap();
        assert_eq!(text(&mut terminal, Region::Selection, PLAIN).as_deref(), Some("el\nor"));
        let outside = Region::Range {
            start,
            end: Point::new(PointTag::Viewport, 0, 7),
            rectangle: false,
        };
        assert_eq!(terminal.format(outside, PLAIN), Err(Error::InvalidValue));
    }

    #[test]
    fn extras_restore_the_cursor_and_modes_into_a_fresh_terminal() {
        let mut original = Terminal::new(20, 5).unwrap();
        // bracketed paste, application cursor keys, origin mode off, a scrolling region, a styled cursor, the
        // Kitty keyboard flags, DEC special graphics in G0
        original.vt_write(b"one\r\ntwo\x1b[?2004h\x1b[?1h\x1b[2;4r\x1b[4;7H\x1b[1;32m\x1b[>1u\x1b(0");
        let restore = FormatOptions {
            format: Format::Vt,
            unwrap: false,
            trim: false,
            extras: FormatExtras::RESTORE,
        };
        let bytes = original.format(Region::Screen, restore).unwrap().unwrap();

        let mut restored = Terminal::new(20, 5).unwrap();
        restored.vt_write(&bytes);
        assert_eq!(
            restored.cursor(),
            original.cursor(),
            "{:?}",
            String::from_utf8_lossy(&bytes)
        );
        assert_eq!(original.cursor(), (6, 3));
        for mode in [crate::Mode::dec(2004), crate::Mode::dec(1)] {
            assert!(restored.mode(mode), "{mode:?}");
        }
        // what follows lands the same way: in the region, styled, through the charset (`q` is a line in G0's DEC set)
        original.vt_write(b"q\r\n\n\nx");
        restored.vt_write(b"q\r\n\n\nx");
        let plain = FormatOptions {
            format: Format::Vt,
            ..PLAIN
        };
        assert_eq!(
            text(&mut restored, Region::Screen, plain),
            text(&mut original, Region::Screen, plain)
        );
        assert_eq!(restored.cursor(), original.cursor(), "the scrolling region held");

        // without extras, the same read-back restores the cells only
        let cells = original.format(
            Region::Screen,
            FormatOptions {
                extras: FormatExtras::empty(),
                ..restore
            },
        );
        let mut bare = Terminal::new(20, 5).unwrap();
        bare.vt_write(&cells.unwrap().unwrap());
        assert!(!bare.mode(crate::Mode::dec(2004)));
    }

    #[test]
    fn styled_output_keeps_escapes() {
        let mut terminal = Terminal::new(10, 1).unwrap();
        terminal.vt_write(b"\x1b[1mbold");
        let vt = FormatOptions {
            format: Format::Vt,
            ..PLAIN
        };
        let styled = text(&mut terminal, Region::Viewport, vt).unwrap();
        assert!(styled.contains("\x1b[") && styled.contains("bold"), "{styled:?}");
        let html = FormatOptions {
            format: Format::Html,
            ..PLAIN
        };
        assert!(text(&mut terminal, Region::Viewport, html).unwrap().contains("bold"));
    }

    // Ghostty src/terminal/formatter.zig at LIBGHOSTTY_VT_REV: Page VT hyperlink, gap,
    // background-only cell and PageList/Terminal VT untrimmed-row regressions.
    const VT: FormatOptions = FormatOptions {
        format: Format::Vt,
        unwrap: false,
        trim: true,
        extras: FormatExtras::empty(),
    };
    const OPEN: &str = "\x1b]8;;https://example.com\x1b\\";
    const CLOSE: &str = "\x1b]8;;\x1b\\";

    #[test]
    fn cell_hyperlinks_format_without_the_cursor_hyperlink_extra() {
        let explicit = "\x1b]8;id=a;https://example.com\x1b\\";
        let other = "\x1b]8;;https://b.example\x1b\\";
        for (input, expected) in [
            (
                format!("{OPEN}link text{CLOSE} normal"),
                format!("{OPEN}link text{CLOSE} normal"),
            ),
            (format!("{explicit}one{CLOSE}"), format!("{explicit}one{CLOSE}")),
            (format!("{OPEN}ab{other}cd{CLOSE}"), format!("{OPEN}ab{other}cd{CLOSE}")),
            (format!("{OPEN}ab\r\ncd{CLOSE}"), format!("{OPEN}ab\r\ncd{CLOSE}")),
            (format!("{OPEN}ab{CLOSE}\r\ncd"), format!("{OPEN}ab\r\n{CLOSE}cd")),
            (format!("{OPEN}ab"), format!("{OPEN}ab{CLOSE}")),
            (format!("{OPEN}ab\x1b[5Gcd{CLOSE}"), format!("{OPEN}ab\x1b[2Ccd{CLOSE}")),
        ] {
            let mut terminal = Terminal::new(80, 3).unwrap();
            terminal.vt_write(input.as_bytes());
            assert_eq!(
                text(&mut terminal, Region::Viewport, VT).unwrap(),
                expected,
                "{input:?}"
            );
        }
    }

    #[test]
    fn unwrapping_closes_a_link_before_wide_character_padding() {
        let mut terminal = Terminal::new(10, 5).unwrap();
        terminal.vt_write(format!("{OPEN}abc\x1b[10G中{CLOSE}").as_bytes());
        let options = FormatOptions { unwrap: true, ..VT };
        assert_eq!(
            text(&mut terminal, Region::Viewport, options).unwrap(),
            format!("{OPEN}abc{CLOSE}      {OPEN}中{CLOSE}")
        );
    }

    #[test]
    fn gaps_step_without_painting_and_background_only_cells_erase() {
        for (cols, rows, input, expected) in [
            (
                20,
                5,
                "\x1b[41mred\x1b[0m\x1b[10Gplain",
                "\x1b[0m\x1b[48;5;1mred\x1b[6C\x1b[0mplain",
            ),
            (
                10,
                5,
                "CPU:\x1b[41m\x1b[K\x1b[0m",
                "CPU:\x1b[0m\x1b[48;5;1m\x1b[6X\x1b[6C\x1b[0m",
            ),
            (
                5,
                2,
                "\x1b[44m\x1b[2J\x1b[Hab\x1b[0m",
                "\x1b[0m\x1b[48;5;4mab\x1b[3X\x1b[3C\x1b[0m\r\n\x1b[0m\x1b[48;5;4m\x1b[5X\x1b[5C\x1b[0m",
            ),
        ] {
            let mut terminal = Terminal::new(cols, rows).unwrap();
            terminal.vt_write(input.as_bytes());
            assert_eq!(
                text(&mut terminal, Region::Viewport, VT).unwrap(),
                expected,
                "{input:?}"
            );
        }
    }

    #[test]
    fn untrimmed_vt_keeps_trailing_rows_while_trimmed_and_plain_drop_them() {
        assert!(!FormatOptions::default().trim);
        for (rows, input, expected) in [(6, "one\r\ntwo", "one\r\ntwo\r\n\r\n\r\n\r\n"), (4, "", "\r\n\r\n\r\n")] {
            let mut terminal = Terminal::new(10, rows).unwrap();
            terminal.vt_write(input.as_bytes());
            let untrimmed = FormatOptions { trim: false, ..VT };
            assert_eq!(text(&mut terminal, Region::Viewport, untrimmed).unwrap(), expected);
            assert_eq!(text(&mut terminal, Region::Viewport, VT).unwrap(), input);
            assert_eq!(
                text(&mut terminal, Region::Viewport, PLAIN).unwrap(),
                input.replace("\r\n", "\n")
            );
        }
        // A region spanning multiple Ghostty pages retains its blank rows too.
        let mut terminal = Terminal::new(215, 500).unwrap();
        terminal.vt_write(b"one");
        let output = text(&mut terminal, Region::Screen, FormatOptions { trim: false, ..VT }).unwrap();
        assert_eq!(output, format!("one{}", "\r\n".repeat(499)));
    }

    #[test]
    fn trailing_blanks_stay_unless_the_caller_trims_them() {
        let mut terminal = Terminal::new(10, 2).unwrap();
        terminal.vt_write(b"ab  ");
        for (format, untrimmed) in [
            (Format::Plain, "ab  "),
            (Format::Vt, "ab  \r\n"),
            (
                Format::Html,
                "<div style=\"font-family: monospace; white-space: pre;\">ab  </div>",
            ),
        ] {
            let options = FormatOptions { format, ..PLAIN };
            assert_eq!(text(&mut terminal, Region::Viewport, options).unwrap(), untrimmed);
        }
        let trimmed = FormatOptions { trim: true, ..PLAIN };
        assert_eq!(text(&mut terminal, Region::Viewport, trimmed).unwrap(), "ab");
    }

    #[test]
    fn html_links_only_to_a_safe_scheme() {
        for (target, linked) in [("https://example.com/a", true), ("javascript:alert(1)", false)] {
            let mut terminal = Terminal::new(20, 1).unwrap();
            terminal.vt_write(format!("\x1b]8;;{target}\x1b\\label\x1b]8;;\x1b\\").as_bytes());
            let options = FormatOptions {
                format: Format::Html,
                ..PLAIN
            };
            let html = text(&mut terminal, Region::Viewport, options).unwrap();
            assert!(html.contains("label"), "{html}");
            let link = if linked { target } else { "#" };
            assert!(html.contains(&format!("<a href=\"{link}\">label</a>")), "{html}");
            assert_eq!(html.contains(target), linked, "{html}");
        }
    }

    fn assert_cells_match(source: &Terminal, target: &Terminal) {
        assert_eq!(target.total_rows(), source.total_rows());
        for y in 0..source.rows() {
            assert_eq!(
                target.active_row(y).unwrap().cells,
                source.active_row(y).unwrap().cells,
                "row {y}"
            );
            for x in 0..source.cols() {
                let point = Point::new(PointTag::Active, x, u32::from(y));
                assert_eq!(
                    target.hyperlink_uri(point).unwrap(),
                    source.hyperlink_uri(point).unwrap(),
                    "{x},{y}"
                );
            }
        }
    }

    #[test]
    fn vt_restores_each_cells_hyperlink_and_style() {
        let mut source = Terminal::new(20, 3).unwrap();
        source.vt_write(
            concat!(
                "\x1b]8;;https://a.example\x1b\\aa\x1b]8;;\x1b\\ ",
                "\x1b]8;id=x;https://b.example\x1b\\bb\x1b[5Gbb\x1b]8;;\x1b\\\r\n",
                "\x1b]8;;https://a.example\x1b\\\x1b[1mcc\x1b[0m\x1b]8;;\x1b\\ plain",
            )
            .as_bytes(),
        );
        let bytes = source.format(Region::Screen, VT).unwrap().unwrap();
        let mut target = Terminal::new(20, 3).unwrap();
        target.vt_write(&bytes);
        assert_cells_match(&source, &target);
    }

    #[test]
    fn untrimmed_screen_replay_scrolls_the_same_rows_into_history() {
        let mut source = Terminal::new(10, 5).unwrap();
        source.vt_write(b"1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\r\n8\x1b[3;1H\x1b[J");
        let options = FormatOptions {
            trim: false,
            extras: FormatExtras::CURSOR,
            ..VT
        };
        let bytes = source.format(Region::Screen, options).unwrap().unwrap();
        let mut target = Terminal::new(10, 5).unwrap();
        target.vt_write(&bytes);
        assert_cells_match(&source, &target);
        assert_eq!(target.cursor(), source.cursor());
    }
}
