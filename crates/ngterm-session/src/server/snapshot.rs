//! A session's snapshot: the bytes that bring a client's terminal to the state of the session's terminal at one output
//! offset, so that the session's output from that offset on continues it exactly as it continues the session's own.
//!
//! zmx: `serializeTerminalState`, `writeColorOverrides` and `writePwd` (`src/util.zig`) at `8bab1f0` (upstream's
//! `ZMX_REV`, `.upstream/agterm/scripts/setup.sh`), licensed under the MIT License (`NOTICE`), modified: ported over
//! libghostty-vt's C API ([`ngterm_ghostty_vt`]'s formatter and stream continuation, which carries the parser's
//! unfinished sequence after the snapshot); the continuation is required, never left out (a snapshot without one is
//! unavailable, [`SnapshotError::Unavailable`]), except in a session's last snapshot ([`Kind::Last`]); the palette the
//! program set is carried too; a client that was already sent some of the session's output is fully reset first
//! ([`RESYNC_RESET`]), rather than reset only for what a short burst of output before a first attach leaves; the
//! primary screen under the alternate one is carried, where zmx carries the shown screen alone (item 2); the
//! visible rows' soft wraps are joined, where zmx writes each row as laid out (item 5); OSC 133 prompt marks are left
//! as the program wrote them (zmx's `redraw=0` rewrite is for an outer terminal, the attach CLI's to make).
//!
//! # The bytes
//!
//! In order:
//!
//! 1. [`RESYNC_RESET`], only for a client that was already sent some of the session's output ([`Kind::Resync`],
//!    [`Kind::Last`]): it ends any sequence that output was cut in and puts the client's terminal back to a fresh
//!    one's state, its scrollback and the colours a program set included, so whatever that output left on and the
//!    session has since turned off (the alternate screen, mouse tracking, a hidden cursor, a colour) goes;
//! 2. on the alternate screen, the primary screen the program returns to: its scrollback and rows (as items 4 and 5),
//!    its cursor with what that holds, and the switch to the alternate screen. Synchronized output (DECSET 2026) is on
//!    from here to the end of item 6, so a client's terminal that knows it does not paint the primary screen;
//! 3. the program's colours (OSC 4 for the palette, OSC 10, 11, 12), where they differ from the terminal's defaults,
//!    and the cursor it chose (DECSCUSR), so the client's own default cursor does not take its place;
//! 4. the scrollback, when there is any: its cells in VT, styles included, with no terminal state around them, then
//!    the pen reset and a line feed for each of its rows still on the client's screen and each visible row, so every
//!    scrollback row scrolls into the client's scrollback and the visible rows start from a blank, homed screen (zmx's
//!    two phases; zmx clears with `ESC [2J` instead, which a Ghostty client erases rather than scrolls away, losing
//!    the scrollback's last screenful);
//! 5. the visible rows, soft wraps joined so the client wraps them again (written with autowrap on), unless the joined
//!    rows would not come back as the session's: then as laid out, as zmx writes them; with the terminal state that
//!    restores them ([`FormatExtras::RESTORE`]: the modes, the scrolling region, the keyboard modes, the cursor with
//!    its style, hyperlink, protection, Kitty keyboard flags and charsets; and [`FormatExtras::TABSTOPS`], which zmx
//!    leaves out because the formatter it pins set them after the cursor, while the pinned one writes them ahead of
//!    the cells), the program's synchronized output (DECSET 2026) left out: replayed, it would hold off a new
//!    client's rendering until its own timeout; the mode that item 2 switched with left out too, as xterm saves the
//!    cursor and clears the screen at each DECSET 1049; on the primary screen each mode of the alternate screen left
//!    out, as a program that set two of them and left by one has the other still set; then, when the program turned autowrap off, DECRST 7 after the
//!    restored cursor, so the rows ahead of it still wrap on the client;
//! 6. the program's wish for the mouse with Shift held (XTSHIFTESCAPE, when it said one), the working directory
//!    (OSC 7) and the title (OSC 2), which the formatter does not write; after the reset the title is written even
//!    when empty;
//! 7. the stream continuation: the unfinished escape sequence or UTF-8 character the session's parser stands in, so
//!    the client's parser takes the next output where the session's does.
//!
//! Skipped cells come back unstyled and empty, as upstream's re-attach writes them: the pinned formatter steps over
//! them with CUF (Ghostty #14725, which replaced the VT half of patch `0004-formatter-unstyled-blanks`). The
//! update handoff replays an attach's snapshot too, where the new server cannot read the library's own encoding.
//!
//! # Where to cut
//!
//! A snapshot needs the continuation, which the session's terminal tracks, from before its first byte, up to a limit
//! ([`CONTINUATION_LIMIT`] by default, `Terminal::set_continuation_limit`). Past that (a long OSC 52 write, a large
//! Kitty image sent inline) the cut is unavailable until the sequence ends: [`cut_available`] says whether a snapshot
//! can be taken now, and the pane waits for one within a deadline.

use ngterm_ghostty_vt::{
    Continuation, CursorStyle, Format, FormatExtras, FormatOptions, KITTY_DELETE_ALL, Mode, Point, PointTag, Region,
    RenderState, Rgb, ScrollbackLimits, SnapshotOptions, Terminal,
};

/// The longest unfinished sequence the session's terminal keeps for a snapshot: the largest default buffer of the
/// library's APC protocols (`apc.Protocol.maxDefaultBytes`, 65 MiB for a Kitty image), the limit the library's own
/// snapshots use.
pub const CONTINUATION_LIMIT: usize = 65 * 1024 * 1024;

/// The most snapshot bytes one `SnapshotChunk` carries.
pub const CHUNK_SIZE: usize = 64 * 1024;

/// What a client already sent some of the session's output gets ahead of a snapshot that replaces it. That output may
/// have left anything on (the alternate screen, mouse tracking, a keyboard mode, a hidden cursor, a colour) and the
/// snapshot writes only what the session has on, so the client's terminal starts over from a fresh one's state. In
/// order: CAN cancels any sequence the output was cut in (Ghostty discards a cut-short APC or OSC without
/// dispatching it); RIS resets the terminal (Ghostty's `Terminal.fullReset`: the
/// primary screen, the alternate one dropped, the screen and its scrollback, the modes, tab stops, palette, cursor and
/// its style, saved cursor, charsets, protection, Kitty keyboard flags and images, title and working directory); ED 3
/// drops the scrollback where a terminal's RIS keeps it (xterm's), so the snapshot's history is not added to what the
/// client had; OSC 104 resets the palette and OSC 110, 111 and 112 the foreground, background and cursor colours,
/// which Ghostty's RIS leaves as a program set them. The snapshot then writes the session's own state.
pub const RESYNC_RESET: &[u8] = b"\x18\x1bc\x1b[3J\x1b]104\x1b\\\x1b]110\x1b\\\x1b]111\x1b\\\x1b]112\x1b\\";

/// Which snapshot a client is sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A client's first, at its attach: it was sent none of the session's output, so its terminal is fresh. The
    /// terminal that takes the session's place in an update handoff starts from it too.
    Attach,
    /// A resync's: the client was sent the session's output up to where it fell behind; led by [`RESYNC_RESET`].
    Resync,
    /// The last of a client that fell behind before the session ended, ahead of its exit: as a resync's, but nothing
    /// follows it, so a continuation that is unavailable is left out rather than failing the snapshot, and the primary
    /// screen under the alternate one with it (the library encodes no terminal without its continuation).
    Last,
}

/// Why no snapshot was taken.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SnapshotError {
    /// The parser stands in a sequence longer than [`CONTINUATION_LIMIT`], or the terminal tracks none: no
    /// consistent cut now.
    #[error("no consistent snapshot can be cut now: the session's terminal is inside a sequence it cannot hand on")]
    Unavailable,
    /// The formatter failed.
    #[error("the session's terminal could not be formatted: {0}")]
    Format(String),
}

/// Whether a snapshot of `terminal` can be taken now: its continuation is known.
#[must_use]
pub fn cut_available(terminal: &Terminal) -> bool {
    // at ground the continuation is empty: no copy of a long one is made to find out
    (terminal.at_ground() && terminal.continuation_limit() > 0)
        || matches!(terminal.continuation(), Ok(Continuation::Bytes(_)))
}

/// The snapshot of `terminal` (module docs), whose default cursor is [`UNCHOSEN_CURSOR`], of the `kind` given. The
/// terminal is left as it was.
///
/// # Errors
///
/// [`SnapshotError::Unavailable`] when no cut is available ([`cut_available`]), except for [`Kind::Last`];
/// [`SnapshotError::Format`] when the formatter fails.
pub fn capture(terminal: &mut Terminal, kind: Kind) -> Result<Vec<u8>, SnapshotError> {
    let continuation = match terminal.continuation() {
        Ok(Continuation::Bytes(bytes)) => Some(bytes),
        Ok(Continuation::Unavailable) | Err(_) if kind == Kind::Last => None,
        Ok(Continuation::Unavailable) | Err(_) => return Err(SnapshotError::Unavailable),
    };
    let reset = kind != Kind::Attach;
    let mut out = Vec::new();
    if reset {
        out.extend_from_slice(RESYNC_RESET);
    }
    let switch = (terminal.alternate_screen() && continuation.is_some()).then(|| alternate_mode(terminal));
    if let Some(mode) = switch {
        out.extend_from_slice(HOLD);
        primary_screen(terminal, mode, &mut out)?;
    }
    color_overrides(terminal, &mut out);
    // ahead of the modes in item 5, which carry a blink a program turned on alone; one turned off alone is lost, as
    // steady is the default of the session's terminal
    match chosen_cursor(terminal)? {
        Some(chosen) => out.extend_from_slice(&chosen),
        // the switch to the alternate screen brought the primary screen's along
        None if switch.is_some() => out.extend_from_slice(b"\x1b[0 q"),
        None => {}
    }
    let mut left_out = vec![Mode::SYNC_OUTPUT];
    match switch {
        Some(mode) => left_out.push(Mode::dec(mode)),
        None if terminal.alternate_screen() => {}
        None => left_out.extend(ALTERNATE_MODES.map(Mode::dec)),
    }
    with_modes(terminal, &left_out, false, |terminal| {
        if switch.is_none() {
            scrollback(terminal, &mut out)?;
        }
        out.extend_from_slice(&visible(terminal, None)?);
        Ok(())
    })?;
    if let Some(asked) = terminal.mouse_shift_capture() {
        out.extend_from_slice(if asked { b"\x1b[>1s" } else { b"\x1b[>0s" });
    }
    let pwd = terminal.pwd();
    if !pwd.is_empty() {
        out.extend_from_slice(format!("\x1b]7;{pwd}\x1b\\").as_bytes());
    }
    let title = terminal.title();
    if reset || !title.is_empty() {
        out.extend_from_slice(format!("\x1b]2;{title}\x07").as_bytes());
    }
    if switch.is_some() {
        out.extend_from_slice(RELEASE);
    }
    out.extend_from_slice(&continuation.unwrap_or_default());
    Ok(out)
}

/// Synchronized output on: the client's terminal keeps the screen it shows while the primary screen is written.
const HOLD: &[u8] = b"\x1b[?2026h";

/// The end of [`HOLD`].
const RELEASE: &[u8] = b"\x1b[?2026l";

/// The origin mode, the style and the protection of a fresh terminal's cursor. The switch to the alternate screen brings
/// the primary screen's along. DECRC cannot reset them: some terminals (tmux) share one saved cursor between the screens.
const FRESH_PEN: &[u8] = b"\x1b[?6l\x1b[0m\x1b[0\"q";

/// ASCII in G0 to G3, G0 in GL and G2 in GR.
const FRESH_CHARSETS: &[u8] = b"\x1b(B\x1b)B\x1b*B\x1b+B\x0f\x1b}";

/// The modes that show the alternate screen, the one most programs use first.
const ALTERNATE_MODES: [u16; 3] = [1049, 1047, 47];

/// The mode `terminal` shows its alternate screen by.
fn alternate_mode(terminal: &Terminal) -> u16 {
    ALTERNATE_MODES
        .into_iter()
        .find(|mode| terminal.mode(Mode::dec(*mode)))
        .unwrap_or(ALTERNATE_MODES[0])
}

/// What brings a fresh terminal to the primary screen under `terminal`'s alternate one, then by `mode` to a blank
/// alternate screen with a fresh one's pen ([`visible`] sets the cursor home). The formatter reads the screen shown
/// alone, so a copy of the terminal leaves its alternate screen for it. The copy leaves as `CSI ?1049l` does: its
/// cursor is then the saved one, the only cursor of the primary screen a program can return to (`CSI ?47l` and
/// `CSI ?1047l` bring the alternate screen's along).
fn primary_screen(terminal: &Terminal, mode: u16, out: &mut Vec<u8>) -> Result<(), SnapshotError> {
    let failed = |err: ngterm_ghostty_vt::Error| SnapshotError::Format(err.to_string());
    let options = SnapshotOptions {
        kitty_image_storage_limit: Some(0),
        ..SnapshotOptions::default()
    };
    let bytes = terminal.encode_snapshot().map_err(failed)?;
    let mut primary = Terminal::restore_snapshot(bytes, options).map_err(failed)?;
    // the decode skips each page of the history that goes above the limit
    primary
        .set_scrollback_limits(ScrollbackLimits::default())
        .map_err(failed)?;
    while primary.restore_history_page().map_err(failed)?.is_some() {}
    // CAN ends the sequence the session's parser stands in
    primary.vt_write(b"\x18\x1b[?1049l");
    scrollback(&mut primary, out)?;
    set_mode(&mut primary, Mode::dec(7), true)?;
    out.extend_from_slice(&joined_or_laid_out(
        &mut primary,
        active(terminal),
        FormatExtras::SCREEN,
    )?);
    if primary.mode(Mode::dec(6)) {
        let (column, row) = primary.cursor();
        out.extend_from_slice(format!("\x1b[?6h\x1b[{};{}H", row + 1, column + 1).as_bytes());
    }
    out.extend_from_slice(&chosen_cursor(&mut primary)?.unwrap_or_default());
    out.extend_from_slice(format!("\x1b7\x1b[?{mode}h").as_bytes());
    out.extend_from_slice(FRESH_PEN);
    if designates_charsets(&mut primary)? {
        out.extend_from_slice(FRESH_CHARSETS);
    }
    out.extend_from_slice(b"\x1b[2J");
    Ok(())
}

/// Resets `terminal` ([`Terminal::reset`]; its parser goes on) and returns what brings the terminal of each client to the
/// same state, whatever it showed and whatever grid it has.
///
/// That is RIS, which every Ghostty performs as the same `fullReset`: the modes go back to the defaults of the client's
/// own configuration, and the colours that OSC 10, 11 and 12 set stay, as on the server. [`RESYNC_RESET`] would drop
/// those. No other sequences reach all of the state (the marks of a prompt, the content of the hidden screen). CAN goes
/// first because the output can stand inside a sequence. RIS leaves the parser at ground, so the continuation then
/// starts that sequence again. The title and the directory go too, which no client reports. The caller puts them back
/// into `terminal` alone, for later snapshots: the terminal of a client that got the reset stays without them.
///
/// # Errors
///
/// [`SnapshotError::Unavailable`], nothing reset, inside a sequence longer than [`CONTINUATION_LIMIT`].
pub fn reset(terminal: &mut Terminal) -> Result<Vec<u8>, SnapshotError> {
    let Ok(Continuation::Bytes(unfinished)) = terminal.continuation() else {
        return Err(SnapshotError::Unavailable);
    };
    terminal.reset();
    Ok([RESET, &unfinished].concat())
}

/// CAN, RIS, and ED 3 for a terminal whose RIS keeps its scrollback (xterm's).
const RESET: &[u8] = b"\x18\x1bc\x1b[3J";

/// What makes a client's terminal show the screen of `terminal`, just cleared ([`Terminal::clear_screen`]) at ground,
/// and drops its scrollback.
///
/// The client got the session's output, so it has the session's modes, pen and colours. Its rows and cursor can be
/// anywhere: it may have drawn that output at a grid of its own, or have started from a snapshot, which carries no
/// prompt marks. Thus nothing here counts on them. There is no reset, which would lose what no snapshot restores (the
/// cursor's shape, the saved cursor). Of the modes only those that [`BLANK`] changes are written: a mode that is set
/// again can act again (1047 shows the alternate screen, 1048 saves the cursor, 2048 reports the size).
///
/// # Errors
///
/// As [`capture`]; [`BLANK`] alone still drops the client's rows.
pub fn repaint(terminal: &mut Terminal) -> Result<Vec<u8>, SnapshotError> {
    let mut out = [BLANK, KITTY_DELETE_ALL].concat();
    if designates_charsets(terminal)? {
        out.extend_from_slice(FRESH_CHARSETS);
    }
    out.extend_from_slice(&visible(terminal, Some(&BLANKED_MODES))?);
    Ok(out)
}

/// A blank screen without scrollback, the cursor home, with what [`visible`] counts on in a fresh terminal: no margins,
/// no origin or insert mode, autowrap, no style, protection or hyperlink. The rows scroll away, then ED 3 drops them:
/// ED 2 keeps the protected cells of a program that used SPA (`ESC V`), whatever DECSCA says after it.
pub const BLANK: &[u8] =
    b"\x1b[?6l\x1b[?69l\x1b[r\x1b[4l\x1b[?7h\x1b[0m\x1b[0\"q\x1b]8;;\x1b\\\x1b[65535S\x1b[3J\x1b[H";

/// The modes [`BLANK`] turns off. It turns autowrap on, which [`visible`] puts back.
const BLANKED_MODES: [(Mode, &[u8]); 3] = [
    (Mode::ansi(4), b"\x1b[4h"),
    (Mode::dec(6), b"\x1b[?6h"),
    (Mode::dec(69), b"\x1b[?69h"),
];

/// Whether the cursor of `terminal` holds character sets other than a fresh terminal's.
fn designates_charsets(terminal: &mut Terminal) -> Result<bool, SnapshotError> {
    Ok(extra_len(terminal, FormatExtras::CHARSETS)? > 0)
}

/// How many bytes the formatter writes for `extra`. It writes the modes ahead of everything else.
fn extra_len(terminal: &mut Terminal, extra: FormatExtras) -> Result<usize, SnapshotError> {
    let home = Point::new(PointTag::Active, 0, 0);
    let cell = Region::Range {
        start: home,
        end: home,
        rectangle: false,
    };
    let without = format(terminal, cell, FormatExtras::empty(), false)?.len();
    Ok(format(terminal, cell, extra, false)?.len() - without)
}

/// `bytes` put into `snapshot` right after its [`RESYNC_RESET`], ahead of everything the snapshot writes, its parser
/// continuation included: what a client that fell behind gets back besides the session's state (the clipboard writes
/// it missed, `super::recovery`). Nothing for an empty `bytes`, or a snapshot that does not start with the reset (a
/// first attach's).
pub fn insert_after_reset(snapshot: &mut Vec<u8>, bytes: &[u8]) {
    if !bytes.is_empty() && snapshot.starts_with(RESYNC_RESET) {
        snapshot.splice(RESYNC_RESET.len()..RESYNC_RESET.len(), bytes.iter().copied());
    }
}

fn set_mode(terminal: &mut Terminal, mode: Mode, value: bool) -> Result<(), SnapshotError> {
    terminal
        .set_mode(mode, value)
        .map_err(|err| SnapshotError::Format(err.to_string()))
}

/// `read` of `terminal` with `modes` at `value`, the program's own values back after it.
fn with_modes<T>(
    terminal: &mut Terminal,
    modes: &[Mode],
    value: bool,
    read: impl FnOnce(&mut Terminal) -> Result<T, SnapshotError>,
) -> Result<T, SnapshotError> {
    let changed: Vec<Mode> = modes
        .iter()
        .copied()
        .filter(|mode| terminal.mode(*mode) != value)
        .collect();
    for mode in &changed {
        set_mode(terminal, *mode, value)?;
    }
    let result = read(terminal);
    for mode in changed {
        set_mode(terminal, mode, !value)?;
    }
    result
}

/// The mode the cursor blinks by, which DECSCUSR sets too.
pub const CURSOR_BLINKING: Mode = Mode::dec(12);

/// The default cursor of a session's terminal, steady: no program can choose this style, so a screen whose cursor has it
/// has no choice of a program, and each viewer shows its own there. The library keeps the style for each screen, but
/// whether it is a choice for the whole terminal alone.
pub const UNCHOSEN_CURSOR: CursorStyle = CursorStyle::BlockHollow;

/// The style of `terminal`'s cursor on the screen it shows.
fn cursor_style(terminal: &mut Terminal) -> Result<CursorStyle, SnapshotError> {
    let failed = |err: ngterm_ghostty_vt::Error| SnapshotError::Format(err.to_string());
    let mut state = RenderState::new().map_err(failed)?;
    state.update(terminal).map_err(failed)?;
    Ok(state.cursor().unwrap_or_default().style)
}

/// What chooses the cursor a program chose on the screen `terminal` shows, if one did.
fn chosen_cursor(terminal: &mut Terminal) -> Result<Option<Vec<u8>>, SnapshotError> {
    let style = cursor_style(terminal)?;
    Ok((style != UNCHOSEN_CURSOR).then(|| decscusr(style, terminal.mode(CURSOR_BLINKING))))
}

/// The DECSCUSR that chooses `style`, blinking or steady.
fn decscusr(style: CursorStyle, blinking: bool) -> Vec<u8> {
    let steady = match style {
        CursorStyle::Block | CursorStyle::BlockHollow => 2,
        CursorStyle::Underline => 4,
        CursorStyle::Bar => 6,
    };
    format!("\x1b[{} q", steady - u8::from(blinking)).into_bytes()
}

/// The palette entries (OSC 4) and the foreground, background and cursor colours (OSC 10, 11, 12) the program set,
/// where they differ from the terminal's defaults; the last three as zmx writes them (zmx carries no palette).
fn color_overrides(terminal: &Terminal, out: &mut Vec<u8>) {
    let current = terminal.colors();
    let defaults = terminal.default_colors();
    for (index, (color, default)) in current.palette.iter().zip(defaults.palette.iter()).enumerate() {
        if color != default {
            let Rgb { r, g, b } = *color;
            out.extend_from_slice(format!("\x1b]4;{index};rgb:{r:02x}/{g:02x}/{b:02x}\x1b\\").as_bytes());
        }
    }
    for (number, color, default) in [
        (10, current.foreground, defaults.foreground),
        (11, current.background, defaults.background),
        (12, current.cursor, defaults.cursor),
    ] {
        if let Some(Rgb { r, g, b }) = color.filter(|color| Some(*color) != default) {
            out.extend_from_slice(format!("\x1b]{number};rgb:{r:02x}/{g:02x}/{b:02x}\x1b\\").as_bytes());
        }
    }
}

/// The scrollback's cells, then what scrolls them all into the client's scrollback and leaves a blank screen with the
/// cursor home; nothing without a scrollback.
fn scrollback(terminal: &mut Terminal, out: &mut Vec<u8>) -> Result<(), SnapshotError> {
    let history = terminal.total_rows().saturating_sub(usize::from(terminal.rows()));
    if history == 0 {
        return Ok(());
    }
    let last_row = u32::try_from(history - 1).unwrap_or(u32::MAX);
    let last_col = terminal.cols().saturating_sub(1);
    let region = Region::Range {
        start: Point::new(PointTag::History, 0, 0),
        end: Point::new(PointTag::History, last_col, last_row),
        rectangle: false,
    };
    let cells = format(terminal, region, FormatExtras::empty(), false)?;
    out.extend_from_slice(&cells);
    out.extend_from_slice(&scroll_away(history, &cells, terminal.rows()));
    Ok(())
}

/// What follows the scrollback's `cells` (its `history` rows, one per line, trailing blank rows trimmed) on a client of
/// `rows` rows: the pen reset (a scrolled-in row takes the pen's background), the trimmed rows, and a line feed per
/// row of the screen, which scrolls exactly the rows written into the scrollback, whether or not they filled the
/// screen, then the cursor home.
fn scroll_away(history: usize, cells: &[u8], rows: u16) -> Vec<u8> {
    let written = cells.windows(2).filter(|pair| pair == b"\r\n").count() + 1;
    let feeds = history.saturating_sub(written) + usize::from(rows);
    let mut out = b"\x1b[0m".to_vec();
    out.extend(std::iter::repeat_n(*b"\r\n", feeds).flatten());
    out.extend_from_slice(b"\x1b[H");
    out
}

/// The visible rows with the state that restores them, the tab stops included: the formatter writes those ahead of the
/// cells and sets the cursor home between the two, and the cursor goes back where it was after them. The rows are
/// written with autowrap on, so joined soft wraps wrap again on the client; autowrap the program turned off goes off
/// (`CSI ?7l`) only after the formatter's bytes, the restored cursor included. With `modes`, only those of them that the
/// program set are written, in place of all.
fn visible(terminal: &mut Terminal, modes: Option<&[(Mode, &[u8])]>) -> Result<Vec<u8>, SnapshotError> {
    let region = active(terminal);
    // Cells can still wrap from before the program disabled autowrap. Replay them with wrapping enabled, then
    // restore the program's mode after the formatter has restored the cursor.
    let wrapping = terminal.mode(Mode::dec(7));
    let mut out = with_modes(terminal, &[Mode::dec(7)], true, |terminal| {
        let mut out = joined_or_laid_out(terminal, region, FormatExtras::RESTORE | FormatExtras::TABSTOPS)?;
        if let Some(modes) = modes {
            // the formatter must know the modes to place the cursor, so they are cut off after it
            let set = modes.iter().filter(|(mode, _)| terminal.mode(*mode));
            let set: Vec<u8> = set.flat_map(|(_, bytes)| bytes.iter().copied()).collect();
            out.splice(..extra_len(terminal, FormatExtras::MODES)?, set);
        }
        Ok(out)
    })?;
    if !wrapping {
        out.extend_from_slice(b"\x1b[?7l");
    }
    Ok(out)
}

/// The visible rows.
fn active(terminal: &Terminal) -> Region {
    Region::Range {
        start: Point::new(PointTag::Active, 0, 0),
        end: Point::new(
            PointTag::Active,
            terminal.cols().saturating_sub(1),
            u32::from(terminal.rows().saturating_sub(1)),
        ),
        rectangle: false,
    }
}

/// `region` in VT with `extras`, soft wraps joined, when a terminal of the session's grid that takes them shows the
/// session's cells; the rows as laid out otherwise. The formatter writes no line break for a wrapped row whose
/// continuation row holds no text (erased since: Ghostty leaves the wrap on), which would move every row below it
/// up one, and a blank where a wrapped row ends in a spacer head whose wide character was erased since.
fn joined_or_laid_out(terminal: &mut Terminal, region: Region, extras: FormatExtras) -> Result<Vec<u8>, SnapshotError> {
    let joined = format(terminal, region, extras, true)?;
    let mut replayed =
        Terminal::new(terminal.cols(), terminal.rows()).map_err(|err| SnapshotError::Format(err.to_string()))?;
    replayed.vt_write(&joined);
    let cells = |terminal: &mut Terminal| format(terminal, region, FormatExtras::empty(), false);
    if cells(&mut replayed)? == cells(terminal)? {
        Ok(joined)
    } else {
        format(terminal, region, extras, false)
    }
}

/// `region` in VT, trailing whitespace trimmed, soft wraps joined (`unwrap`) or each row as laid out: the scrollback's
/// separate pass needs physical rows for its padding.
fn format(
    terminal: &mut Terminal,
    region: Region,
    extras: FormatExtras,
    unwrap: bool,
) -> Result<Vec<u8>, SnapshotError> {
    let options = FormatOptions {
        format: Format::Vt,
        unwrap,
        trim: true,
        extras,
    };
    terminal
        .format(region, options)
        .map_err(|err| SnapshotError::Format(err.to_string()))
        .map(Option::unwrap_or_default)
}

/// `data` in the chunks a snapshot is sent in, each at most [`CHUNK_SIZE`] bytes; none for an empty snapshot.
pub fn chunks(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    data.chunks(CHUNK_SIZE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ngterm_ghostty_vt::{Style, StyleColor};

    const COLS: u16 = 40;
    const ROWS: u16 = 6;

    fn tracked() -> Terminal {
        let mut terminal = Terminal::new(COLS, ROWS).unwrap();
        terminal.set_continuation_limit(CONTINUATION_LIMIT).unwrap();
        terminal.set_default_cursor(UNCHOSEN_CURSOR, false).unwrap();
        terminal
    }

    /// A fresh client terminal of the session's size fed `bytes`.
    fn client(bytes: &[u8]) -> Terminal {
        let mut terminal = Terminal::new(COLS, ROWS).unwrap();
        terminal.vt_write(bytes);
        terminal
    }

    fn plain(terminal: &mut Terminal, region: Region) -> String {
        let options = FormatOptions {
            format: Format::Plain,
            unwrap: false,
            trim: true,
            extras: FormatExtras::empty(),
        };
        String::from_utf8(terminal.format(region, options).unwrap().unwrap_or_default()).unwrap()
    }

    /// The cells with their styles, and the cursor, modes and title around them.
    fn state(terminal: &mut Terminal) -> (String, (u16, u16), bool, String) {
        let options = FormatOptions {
            format: Format::Vt,
            unwrap: false,
            trim: true,
            extras: FormatExtras::RESTORE,
        };
        let screen = terminal.format(Region::Viewport, options).unwrap().unwrap_or_default();
        (
            String::from_utf8_lossy(&screen).into_owned(),
            terminal.cursor(),
            terminal.alternate_screen(),
            terminal.title(),
        )
    }

    fn snapshot(terminal: &mut Terminal) -> Vec<u8> {
        capture(terminal, Kind::Attach).unwrap()
    }

    #[test]
    fn a_repaint_shows_the_cleared_screen_whatever_the_client_showed() {
        let rows = b"old\r\n\x1bVprotected\x1bW\r\n".repeat(10);
        // the output both got, then the grid the client drew it at
        let cases: [(&[u8], (u16, u16)); 6] = [
            (b"\x1b[?69h\x1b[3;20s\x1b[2;4r\x1b[?6h\x1b[2;4Hlast", (COLS, ROWS)),
            (b"last\r\nbelow\x1b[A", (COLS, 30)),
            (b"last\r\nbelow\x1b[A", (COLS, 3)),
            // a resize drops the margins
            (b"\x1b[2;4r\x1b[?6h\x1b[4h\x1b[?7l\x1b[1;44mlast", (COLS, ROWS)),
            (
                b"\x1b[1\"q\x1b]8;;http://a/\x1b\\\x1b)B\x1b*B\x1b+B\x1b(0last\x1b[?2004h",
                (COLS, 30),
            ),
            (b"\x1b]133;A\x07$ \x1b]133;B\x07typed", (COLS, 30)),
        ];
        for (output, (cols, height)) in cases {
            let mut session = tracked();
            let mut client = Terminal::new(cols, height).unwrap();
            for terminal in [&mut session, &mut client] {
                terminal.vt_write(&rows);
                terminal.vt_write(output);
            }
            session.clear_screen().unwrap();
            client.vt_write(&repaint(&mut session).unwrap());
            client.resize(COLS, ROWS, 0, 0).unwrap();
            assert_eq!(state(&mut client), state(&mut session), "{cols}x{height}");
            assert_eq!(plain(&mut client, Region::Screen), plain(&mut session, Region::Screen));
            assert_eq!(client.total_rows(), usize::from(ROWS), "no scrollback");
        }
    }

    #[test]
    fn a_repaint_keeps_the_shape_and_the_saved_cursor_that_a_reset_loses() {
        let mut session = tracked();
        session.vt_write(b"\x1b[2;3H\x1b7\x1b[5 qlast");
        let mut client = client(b"\x1b[2;3H\x1b7\x1b[5 qlast");
        session.clear_screen().unwrap();
        client.vt_write(&repaint(&mut session).unwrap());
        let mut render = ngterm_ghostty_vt::RenderState::new().unwrap();
        render.update(&mut client).unwrap();
        assert_eq!(render.cursor().unwrap().style, ngterm_ghostty_vt::CursorStyle::Bar);
        client.vt_write(b"\x1b8");
        assert_eq!(client.cursor(), (2, 1));
    }

    /// All that a reset changes, and what the terminal then makes of `probe`.
    fn whole_state(terminal: &mut Terminal, probe: &[u8]) -> impl PartialEq + std::fmt::Debug + use<> {
        terminal.vt_write(probe);
        let mut render = ngterm_ghostty_vt::RenderState::new().unwrap();
        render.update(terminal).unwrap();
        (
            state(terminal),
            plain(terminal, Region::Screen),
            terminal.total_rows(),
            terminal.colors().palette,
            (terminal.pwd(), terminal.mouse_shift_capture()),
            render.cursor().unwrap().style,
        )
    }

    #[test]
    fn a_reset_leaves_the_session_and_each_client_as_a_fresh_terminal_in_the_same_sequence() {
        let outputs = [
            "\x1b]2;title\x07\x1b]7;file://h/tmp\x07\x1b[2;4r\x1b[?6h\x1b[4h\x1b[?7l\x1b[1;44m\x1b[1\"q\x1b[5 q\x1b(0\x1b[3g",
            "\x1b[5;5H\x1b7\x1b[?1049h\x1b[Hfull\x1b[?1002h\x1b[?2004h\x1b[?25l\x1b[>5u\x1b[>1s\x1b[?2026h",
            // rows on the hidden alternate screen, and a mark of a prompt
            "\x1b[?47hfull\x1b[?47l\x1b]4;1;rgb:12/34/56\x07\x1b]133;A\x07$ \x1b]133;B\x07typed",
        ];
        // where the output is cut, and its end
        let cuts: [(&[u8], &[u8]); 5] = [
            (b"", b""),
            (b"\x1b[3", b"1mred"),
            (b"\x1b]2;ne", b"w\x07"),
            (b"\xc3", b"\xa9"),
            (b"\x1b", b"[4mline"),
        ];
        let probes: [&[u8]; 3] = [b"", b"\x1b8\tx\x1b[2b", b"\x1b[?47h"];
        for (output, (cut, end), probe) in outputs
            .iter()
            .flat_map(|output| cuts.iter().map(move |cut| (output, *cut)))
            .flat_map(|(output, cut)| probes.iter().map(move |probe| (output, cut, *probe)))
        {
            let written = ["old\r\n".repeat(20).as_bytes(), output.as_bytes(), cut].concat();
            let mut session = tracked();
            session.vt_write(&written);
            let from_a_snapshot = client(&snapshot(&mut session));
            let mut taller = Terminal::new(COLS, 30).unwrap();
            taller.vt_write(&written);

            let bytes = reset(&mut session).unwrap();
            let mut fresh = client(cut);
            fresh.vt_write(end);
            let expected = whole_state(&mut fresh, probe);
            session.vt_write(end);
            assert_eq!(whole_state(&mut session, probe), expected, "{output:?} {cut:?}");
            for mut client in [client(&written), from_a_snapshot, taller] {
                client.vt_write(&bytes);
                client.resize(COLS, ROWS, 0, 0).unwrap();
                client.vt_write(end);
                assert_eq!(whole_state(&mut client, probe), expected, "{output:?} {cut:?}");
            }
        }
    }

    #[test]
    fn a_reset_inside_a_sequence_does_not_run_the_start_of_it_in_a_client() {
        let mut session = tracked();
        let mut client = client(b"");
        let effects = CutEffects::default();
        client.set_effects(Box::new(effects.clone())).unwrap();
        for terminal in [&mut session, &mut client] {
            terminal.vt_write(b"\x1b]2;ne");
        }
        client.vt_write(&reset(&mut session).unwrap());
        client.vt_write(b"w\x07");
        assert_eq!(*effects.titles.lock().unwrap(), ["new"]);
    }

    #[test]
    fn a_reset_keeps_the_colours_and_the_default_modes_that_ghostty_keeps() {
        let output = b"\x1b]10;rgb:11/22/33\x07\x1b]11;rgb:12/34/56\x07\x1b]12;rgb:21/43/65\x07";
        let mut session = tracked();
        session.vt_write(output);
        let mut client = client(b"");
        client.set_mode_default(Mode::GRAPHEME_CLUSTER, true).unwrap();
        client.vt_write(output);
        client.vt_write(&reset(&mut session).unwrap());
        for terminal in [&session, &client] {
            let colors = terminal.colors();
            assert_eq!(colors.foreground, Some(Rgb::new(0x11, 0x22, 0x33)));
            assert_eq!(colors.background, Some(Rgb::new(0x12, 0x34, 0x56)));
            assert_eq!(colors.cursor, Some(Rgb::new(0x21, 0x43, 0x65)));
        }
        assert!(client.mode(Mode::GRAPHEME_CLUSTER), "the client's own configuration");
    }

    /// A program that sets two of the modes of the alternate screen and leaves by one is on the primary screen, with
    /// the other mode still set.
    #[test]
    fn a_mode_of_the_alternate_screen_that_is_left_on_moves_no_client_to_it() {
        let output = b"\x1b[2;3H\x1b[?1048h\x1b[?1049h\x1b[?1047h\x1b[?1049llast";
        let rows = b"old\r\n".repeat(20);
        let mut session = tracked();
        let mut attached = client(b"");
        for terminal in [&mut session, &mut attached] {
            terminal.vt_write(&rows);
            terminal.vt_write(output);
        }
        assert!(session.mode(Mode::dec(1047)) && !session.alternate_screen());
        let mut reattached = client(&snapshot(&mut session));
        assert!(!reattached.alternate_screen());
        assert_eq!(
            plain(&mut reattached, Region::Screen),
            plain(&mut session, Region::Screen)
        );

        session.clear_screen().unwrap();
        let bytes = repaint(&mut session).unwrap();
        assert!(session.mode(Mode::dec(1047)), "the session keeps its modes");
        for client in [&mut attached, &mut reattached] {
            client.vt_write(&bytes);
            assert!(!client.alternate_screen());
            assert_eq!(plain(client, Region::Screen), plain(&mut session, Region::Screen));
        }
        assert_eq!(state(&mut attached), state(&mut session));
        for terminal in [&mut session, &mut attached] {
            terminal.vt_write(b"\x1b8");
        }
        assert_eq!(attached.cursor(), session.cursor(), "the saved cursor");
    }

    #[test]
    fn a_reattach_shows_the_scrollback_then_the_screen_with_the_cursor_in_place() {
        let mut session = tracked();
        for line in 1..=20 {
            session.vt_write(format!("line {line}\r\n").as_bytes());
        }
        session.vt_write(b"\x1b[1;32mprompt\x1b[0m $ ab\x1b[2D");
        let bytes = snapshot(&mut session);
        let mut client = client(&bytes);
        assert_eq!(state(&mut client), state(&mut session));
        assert_eq!(client.cursor(), (9, 5), "{:?}", String::from_utf8_lossy(&bytes));
        assert_eq!(
            plain(&mut client, Region::Screen),
            plain(&mut session, Region::Screen),
            "the scrollback came along"
        );
        assert!(plain(&mut client, Region::Screen).starts_with("line 1\n"));
        // what follows lands the same way
        session.vt_write(b"X\r\nnext");
        client.vt_write(b"X\r\nnext");
        assert_eq!(state(&mut client), state(&mut session));
    }

    #[test]
    fn every_scrollback_row_comes_along_however_many_and_blank_or_not() {
        // one row, fewer than a screen, more, and blank rows at the scrollback's end
        for written in [
            b"a\r\nb\r\nc\r\nd\r\ne\r\nf\r\ng".to_vec(),
            b"1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\r\n8\r\n9".to_vec(),
            [b"x".as_slice(), &b"\r\n".repeat(13), b"y"].concat(),
            [b"\x1b[44mblue".as_slice(), &b"\r\n".repeat(9), b"z"].concat(),
        ] {
            let mut session = tracked();
            session.vt_write(&written);
            let mut client = client(&snapshot(&mut session));
            assert_eq!(client.total_rows(), session.total_rows(), "{written:?}");
            assert_eq!(
                plain(&mut client, Region::Screen),
                plain(&mut session, Region::Screen),
                "{written:?}"
            );
            assert_eq!(state(&mut client), state(&mut session), "{written:?}");
        }
    }

    #[test]
    fn a_screen_without_scrollback_carries_no_line_feeds_of_its_own() {
        let mut session = tracked();
        session.vt_write(b"one\r\ntwo");
        let bytes = snapshot(&mut session);
        assert!(!bytes.windows(2).any(|pair| pair == b"\r\n\r\n"), "{bytes:?}");
        let mut client = client(&bytes);
        assert_eq!(state(&mut client), state(&mut session));
    }

    #[test]
    fn an_alternate_screen_app_comes_back_on_its_screen() {
        let mut session = tracked();
        session.vt_write(
            b"shell line\r\n$ vim\r\n\x1b[?1049h\x1b[H\x1b[2Jfile text\x1b[3;5H\x1b[7mstatus\x1b[0m\x1b[2;2H",
        );
        let bytes = snapshot(&mut session);
        let mut client = client(&bytes);
        assert!(client.alternate_screen());
        assert_eq!(state(&mut client), state(&mut session));
        assert_eq!(client.cursor(), (1, 1));
        // the app's next output lands the same way on its screen
        session.vt_write(b"typed");
        client.vt_write(b"typed");
        assert_eq!(state(&mut client), state(&mut session));
        // its exit leaves it, to the primary screen as the session's
        for terminal in [&mut session, &mut client] {
            terminal.vt_write(b"\x1b[?1049l");
        }
        assert!(!client.alternate_screen());
        assert_eq!(state(&mut client), state(&mut session));
        assert!(plain(&mut client, Region::Screen).starts_with("shell line\n$ vim"));
    }

    /// A session on its alternate screen restored from its snapshot: both screens, then `leave` in both terminals.
    /// The two agree on the screen shown and on everything after the program left it, the scrollback included.
    fn assert_both_screens_come_back(shell: &str, enter: &str, leave: &str) {
        let case = format!("{shell:?}, {enter:?}, {leave:?}");
        let mut session = tracked();
        session.vt_write(shell.as_bytes());
        session.vt_write(enter.as_bytes());
        session.vt_write(b"\x1b[2;5r\x1b[?1002h\x1b[?2004h\x1b[>5u\x1b[H\x1b[7mfile\x1b[0m\r\ntext\x1b[3;5H\x1b[31m");
        let bytes = snapshot(&mut session);
        assert!(
            session.alternate_screen(),
            "{case}: the session's own terminal is untouched"
        );
        let mut taken = client(&bytes);
        assert!(taken.alternate_screen(), "{case}");
        assert_eq!(state(&mut taken), state(&mut session), "{case}");
        for terminal in [&mut session, &mut taken] {
            terminal.vt_write(b"typed\x1b[<u\x1b[r");
            terminal.vt_write(leave.as_bytes());
        }
        assert!(!taken.alternate_screen(), "{case}");
        assert_eq!(state(&mut taken), state(&mut session), "left: {case}");
        assert_eq!(taken.total_rows(), session.total_rows(), "left: {case}");
        assert_replayed_cells(&mut session, &mut taken);
        for terminal in [&mut session, &mut taken] {
            terminal.vt_write("next界\r\n$ ".as_bytes());
        }
        assert_eq!(state(&mut taken), state(&mut session), "continued: {case}");
        assert_eq!(
            plain(&mut taken, Region::Screen),
            plain(&mut session, Region::Screen),
            "continued: {case}"
        );
    }

    #[test]
    fn a_snapshot_carries_the_primary_screen_under_the_alternate_one() {
        let lines = (1..=20)
            .map(|line| format!("\x1b[3{}mline {line}\x1b[0m\r\n", line % 8))
            .collect::<Vec<_>>()
            .concat();
        let shells = [
            String::new(),
            "$ vim".to_owned(),
            format!("{lines}\x1b[1;32mprompt\x1b[0m $ vim"),
            // the pen, a wrapped line, a cursor in the middle, and one with a wrap due
            format!("{lines}\x1b[44m{}\x1b[3;7H\x1b[1;35m", "wrapped".repeat(12)),
            format!("{lines}{}", "f".repeat(usize::from(COLS))),
        ];
        for shell in &shells {
            for (enter, leave) in [
                ("\x1b[?1049h", "\x1b[?1049l"),
                ("\x1b7\x1b[?47h", "\x1b[2J\x1b[?47l\x1b8"),
                ("\x1b[?1047h", "\x1b[?1047l"),
                ("\x1b[?1049h\x1b[?1047h", "\x1b[?1049l"),
            ] {
                assert_both_screens_come_back(shell, enter, leave);
            }
        }
    }

    /// Links and styles fill the pages of the history long before its rows do.
    #[test]
    fn the_history_under_a_full_screen_program_has_each_row_of_the_primary_screen() {
        let mut session = tracked();
        for line in 0..2500 {
            session.vt_write(
                format!(
                    "\x1b]8;;https://example.com/{line}\x1b\\link {line}\x1b]8;;\x1b\\ \x1b[38;5;{}m{}\x1b[0m\r\n",
                    line % 256,
                    "wrapped ".repeat(line % 9)
                )
                .as_bytes(),
            );
        }
        let attached = |session: &mut Terminal| {
            let mut client = Terminal::new(COLS, ROWS).unwrap();
            client.set_scrollback_limits(ScrollbackLimits::default()).unwrap();
            client.vt_write(&snapshot(session));
            client
        };
        let mut shell = attached(&mut session);
        assert_eq!(shell.total_rows(), session.total_rows());

        session.vt_write(b"\x1b[?1049hfull screen");
        let mut under = attached(&mut session);
        under.vt_write(b"\x1b[?1049l");
        assert_eq!(under.total_rows(), shell.total_rows());
        assert_eq!(plain(&mut under, Region::Screen), plain(&mut shell, Region::Screen));
    }

    /// The cursor the program saved on the primary screen keeps its origin mode, protection and character set.
    #[test]
    fn a_snapshot_carries_what_the_primary_screens_saved_cursor_holds() {
        for state_of in [
            "\x1b[?6h\x1b[4;9H",
            "\x1b(0",
            "\x1b[1\"q",
            "\x1b[1;3;4;38;5;99m",
            "\x1b[>5u",
        ] {
            let mut session = tracked();
            session.vt_write(b"one\r\ntwo\r\n");
            session.vt_write(state_of.as_bytes());
            session.vt_write(b"\x1b[?1049h\x1b[?6l\x1b(B\x1b[0\"q\x1b[mfull screen");
            let mut taken = client(&snapshot(&mut session));
            for terminal in [&mut session, &mut taken] {
                terminal.vt_write(b"\x1b[?1049lqqq\x1b[1;1H\x1b[?2J");
            }
            assert_eq!(state(&mut taken), state(&mut session), "{state_of:?}");
            assert_eq!(taken.mode(Mode::dec(6)), session.mode(Mode::dec(6)), "{state_of:?}");
        }
    }

    /// After the switch, a terminal can have the primary screen's pen, whatever DECRC restores (tmux shares one saved
    /// cursor between the screens), and the cells of an earlier program (DECSET 47 and 1047 do not clear).
    #[test]
    fn the_full_screen_program_is_written_on_a_blank_screen_with_a_fresh_pen_on_every_terminal() {
        for pen in ["\x1b[1;31;44m", "\x1b(0", "\x1b)0\x0e", "\x1b[1\"q", "\x1b[?6h"] {
            let mut session = tracked();
            session.vt_write(format!("$ vim{pen}").as_bytes());
            session.vt_write(b"\x1b[?1049h\x1b[?6l\x1b(B\x1b)B\x1b*B\x1b+B\x0f\x1b[0\"q\x1b[m\x1b[Hqqq");
            let bytes = String::from_utf8(snapshot(&mut session)).unwrap();
            let (_, program) = bytes.split_once("\x1b[?1049h").unwrap();
            assert!(!program.contains("\x1b8"), "{pen:?}: {program:?}");
            let mut used = client(b"\x1b[?1049h\x1b[42m\x1b[2J\x1b[Hearlier program\x1b[4;1Hearlier program\x1b[m");
            used.vt_write(format!("{pen}\x1b[3;3H").as_bytes());
            used.vt_write(program.as_bytes());
            assert_eq!(state(&mut used), state(&mut session), "{pen:?}");
            assert_replayed_cells(&mut session, &mut used);
        }
    }

    /// A snapshot in the middle of a sequence the program writes to its alternate screen.
    #[test]
    fn a_snapshot_carries_both_screens_from_inside_a_sequence() {
        let mut session = tracked();
        session.vt_write(b"$ vim\x1b[?1049h\x1b[Hfile\x1b]2;ti");
        let mut taken = client(&snapshot(&mut session));
        for terminal in [&mut session, &mut taken] {
            terminal.vt_write(b"tle\x07text");
        }
        assert_eq!(taken.title(), "title");
        assert_eq!(state(&mut taken), state(&mut session));
        for terminal in [&mut session, &mut taken] {
            terminal.vt_write(b"\x1b[?1049l");
        }
        assert_eq!(state(&mut taken), state(&mut session));
        assert!(plain(&mut taken, Region::Screen).starts_with("$ vim"));
    }

    /// A client that missed output starts over: what it showed, on either screen, is gone.
    #[test]
    fn a_resync_and_the_last_snapshot_carry_both_screens() {
        for kind in [Kind::Resync, Kind::Last] {
            for behind in ["old\r\n".repeat(9), "old\x1b[?1049hold full screen".to_owned()] {
                let mut session = tracked();
                session.vt_write(b"1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\r\n$ vim\x1b[?1049h\x1b[Hfile");
                let mut client = client(behind.as_bytes());
                client.vt_write(&capture(&mut session, kind).unwrap());
                assert_eq!(state(&mut client), state(&mut session), "{kind:?}");
                for terminal in [&mut session, &mut client] {
                    terminal.vt_write(b"\x1b[?1049l");
                }
                assert_eq!(state(&mut client), state(&mut session), "{kind:?}");
                assert_eq!(
                    plain(&mut client, Region::Screen),
                    plain(&mut session, Region::Screen),
                    "{kind:?}"
                );
            }
        }
    }

    /// With no cut, a session's last snapshot still shows the screen the session ended on.
    #[test]
    fn a_last_snapshot_without_a_cut_shows_the_alternate_screen() {
        let mut session = Terminal::new(COLS, ROWS).unwrap();
        session.vt_write(b"$ vim\x1b[?1049h\x1b[Hfile\x1b]2;ti");
        assert!(!cut_available(&session));
        let mut client = client(&capture(&mut session, Kind::Last).unwrap());
        assert!(client.alternate_screen());
        assert_eq!(plain(&mut client, Region::Viewport), "file");
    }

    /// Terminals other than Ghostty save the cursor and clear the screen at each DECSET 1049, and paint what no
    /// synchronized output holds back.
    #[test]
    fn the_primary_screen_is_written_inside_one_hold_and_left_once() {
        let mut session = tracked();
        session.vt_write(b"shell\x1b[?1049h\x1b[Hfile\x1b[?2026h");
        let bytes = String::from_utf8(snapshot(&mut session)).unwrap();
        assert!(session.mode(Mode::SYNC_OUTPUT) && session.mode(Mode::dec(1049)));
        let found = ["\x1b[?2026h", "shell", "\x1b[?1049h", "file", "\x1b[?2026l"].map(|needle| {
            let places: Vec<_> = bytes.match_indices(needle).map(|(at, _)| at).collect();
            assert_eq!(places.len(), 1, "{needle:?} in {bytes:?}");
            places[0]
        });
        assert!(found.is_sorted(), "{bytes:?}");
        assert!(!client(bytes.as_bytes()).mode(Mode::SYNC_OUTPUT));

        let mut primary = tracked();
        primary.vt_write(b"shell");
        assert!(!String::from_utf8(snapshot(&mut primary)).unwrap().contains("2026"));
    }

    /// Whether each row of the active area soft-wraps.
    fn wraps(terminal: &Terminal) -> Vec<bool> {
        (0..ROWS).map(|y| terminal.active_row(y).unwrap().wrapped).collect()
    }

    /// A session that wrote `content` on the screen given, autowrap then left on or turned off; a client restored
    /// from its snapshot shows its rows as the session lays them out, keeps the program's autowrap and continues as
    /// the session does. The session's soft wraps, when `wrapped` says the client keeps them.
    fn assert_rows_come_back(content: &str, alternate: bool, wrapping: bool, wrapped: bool) {
        let case = format!("{content:?}, alternate {alternate}, autowrap {wrapping}");
        let mut session = tracked();
        if alternate {
            session.vt_write(b"\x1b[?1049h");
        }
        session.vt_write(content.as_bytes());
        if !wrapping {
            session.vt_write(b"\x1b[?7l");
        }
        let bytes = snapshot(&mut session);
        let mut client = client(&bytes);
        assert_eq!(state(&mut client), state(&mut session), "{case}");
        assert_eq!(
            plain(&mut client, Region::Screen),
            plain(&mut session, Region::Screen),
            "{case}"
        );
        if wrapped {
            assert!(wraps(&session).contains(&true), "{case}");
            assert_eq!(wraps(&client), wraps(&session), "{case}");
        }
        assert_eq!(client.mode(Mode::dec(7)), wrapping, "{case}");
        assert_eq!(
            session.mode(Mode::dec(7)),
            wrapping,
            "{case}: the session's own mode is untouched"
        );
        session.vt_write("!\r\nnext界".as_bytes());
        client.vt_write("!\r\nnext界".as_bytes());
        assert_eq!(state(&mut client), state(&mut session), "continued: {case}");
        assert_eq!(
            plain(&mut client, Region::Screen),
            plain(&mut session, Region::Screen),
            "continued: {case}"
        );
    }

    const SCREENS_AND_AUTOWRAP: [(bool, bool); 4] = [(false, false), (false, true), (true, false), (true, true)];

    #[test]
    fn a_reattach_keeps_soft_wrapped_lines_wrapped() {
        let cols = usize::from(COLS);
        let contents = [
            "wrapped".repeat(12),
            format!("{}\r\n{}", "w".repeat(cols), "x".repeat(cols + 3)),
            "wide界 ".repeat(12),
            // the wide character does not fit in the last column: a spacer head stands there
            format!("{}界界", "w".repeat(cols - 1)),
            // the wrapped row ends in spaces: they keep the continuation in place
            format!("ends{}in spaces", " ".repeat(cols - 4)),
        ];
        for (alternate, wrapping) in SCREENS_AND_AUTOWRAP {
            for content in &contents {
                assert_rows_come_back(content, alternate, wrapping, true);
            }
        }
    }

    #[test]
    fn a_full_row_keeps_its_pending_wrap() {
        let full = "f".repeat(usize::from(COLS));
        let mut session = tracked();
        session.vt_write(full.as_bytes());
        let mut client = client(&snapshot(&mut session));
        client.vt_write(b"!");
        assert_eq!(client.cursor(), (1, 1));
        assert_eq!(plain(&mut client, Region::Screen), format!("{full}\n!"));
        for (alternate, wrapping) in SCREENS_AND_AUTOWRAP {
            assert_rows_come_back(&full, alternate, wrapping, false);
            assert_rows_come_back(&format!("above\r\n\x1b[31m{full}"), alternate, wrapping, false);
            // full up to the right margin (DECLRMM, DECSLRM), not to the last column
            assert_rows_come_back("\x1b[?69h\x1b[3;6s\x1b[2;3Hfull", alternate, wrapping, false);
        }
    }

    #[test]
    fn a_wrapped_row_whose_continuation_was_erased_keeps_its_rows() {
        let cols = usize::from(COLS);
        let contents = [
            // the continuation row erased (Ghostty leaves the wrap on), a line printed below it
            format!("{}\x08\x1b[K\r\nbelow", "a".repeat(cols + 1)),
            format!("{}\x1b[2;1H\x1b[2K\x1b[4;1Hlater", "b".repeat(cols * 2 + 1)),
            // the wide character wrapped past a spacer head erased, text after it
            format!("{}界\x1b[2;1H\x1b[2X\x1b[2;3Hxyz", "w".repeat(cols - 1)),
        ];
        for (alternate, wrapping) in SCREENS_AND_AUTOWRAP {
            for content in &contents {
                assert_rows_come_back(content, alternate, wrapping, false);
            }
        }
    }

    #[test]
    fn color_overrides_are_kept_and_defaults_are_not_written() {
        let mut session = tracked();
        session.vt_write(b"\x1b]11;rgb:12/34/56\x07\x1b]12;#abcdef\x07text");
        let bytes = snapshot(&mut session);
        let text = String::from_utf8_lossy(&bytes);
        assert!(
            text.starts_with("\x1b]11;rgb:12/34/56\x1b\\\x1b]12;rgb:ab/cd/ef\x1b\\"),
            "{text:?}"
        );
        assert!(!text.contains("\x1b]10;"), "{text:?}");
        let client = client(&bytes);
        assert_eq!(client.colors().background, session.colors().background);
        assert_eq!(client.colors().cursor, session.colors().cursor);
        // a theme default is the client's to set, not the snapshot's
        let mut themed = tracked();
        themed
            .set_default_colors(Some(Rgb::new(1, 1, 1)), Some(Rgb::new(2, 2, 2)), None)
            .unwrap();
        themed.vt_write(b"\x1b]10;rgb:09/09/09\x07");
        let text = String::from_utf8_lossy(&snapshot(&mut themed)).into_owned();
        assert!(text.starts_with("\x1b]10;rgb:09/09/09\x1b\\"), "{text:?}");
        assert!(!text.contains("\x1b]11;"), "{text:?}");
    }

    #[test]
    fn synchronized_output_is_not_replayed_and_stays_on_in_the_session() {
        let mut session = tracked();
        session.vt_write(b"\x1b[?2004h\x1b[?2026hhello");
        let bytes = snapshot(&mut session);
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.contains("\x1b[?2004h"), "{text:?}");
        assert!(!text.contains("2026"), "{text:?}");
        assert!(session.mode(Mode::SYNC_OUTPUT), "the session's own mode is untouched");
        let client = client(&bytes);
        assert!(!client.mode(Mode::SYNC_OUTPUT));
        assert!(client.mode(Mode::dec(2004)));
    }

    #[test]
    fn blank_runs_come_back_unstyled() {
        let mut session = tracked();
        session.vt_write(b"\x1b[41mAB\x1b[3CX\x1b[0m");
        let bytes = snapshot(&mut session);
        let text = String::from_utf8_lossy(&bytes).into_owned();
        assert!(!text.contains("AB   "), "{text:?}");
        let row = client(&bytes).active_row(0).unwrap();
        let red = StyleColor::Palette(1);
        for x in [0, 1, 5] {
            assert_eq!(row.cells[x].style.background, red, "cell {x}: {text:?}");
        }
        for (x, cell) in row.cells.iter().enumerate().take(5).skip(2) {
            assert!(cell.text.is_empty(), "gap cell {x}: {text:?}");
            assert_eq!(cell.style, Style::default(), "gap cell {x}: {text:?}");
        }
    }

    /// Read the colors a renderer sees as well: a background-only cell has no text style.
    fn backgrounds(terminal: &mut Terminal) -> Vec<Vec<Option<Rgb>>> {
        let mut state = ngterm_ghostty_vt::RenderState::new().unwrap();
        state.update(terminal).unwrap();
        let mut rows = state.rows().unwrap();
        let mut result = Vec::new();
        while let Some(mut row) = rows.next_row() {
            let mut colors = Vec::new();
            let mut cells = row.cells().unwrap();
            while let Some(cell) = cells.next_cell() {
                colors.push(cell.unwrap().background());
            }
            result.push(colors);
        }
        result
    }

    fn assert_replayed_cells(source: &mut Terminal, replayed: &mut Terminal) {
        assert_eq!(backgrounds(replayed), backgrounds(source));
        assert_eq!(replayed.total_rows(), source.total_rows());
        assert_eq!(replayed.cursor(), source.cursor());
        for y in 0..ROWS {
            assert_eq!(
                replayed.active_row(y).unwrap().cells,
                source.active_row(y).unwrap().cells,
                "row {y}"
            );
            for x in 0..COLS {
                let point = Point::new(PointTag::Active, x, u32::from(y));
                assert_eq!(
                    replayed.hyperlink_uri(point).unwrap(),
                    source.hyperlink_uri(point).unwrap(),
                    "{x},{y}"
                );
            }
        }
    }

    #[test]
    fn attach_and_resync_replay_links_gaps_background_rows_rgb_and_wrapped_wide_cells() {
        // Ghostty formatter.zig: Terminal vt restores hyperlinks of cells / gaps and
        // cells that only have a background. Include a wrapped wide character too.
        let content = format!(
            "\x1b[41mred\x1b[0m\x1b[10G\x1b]8;id=a;https://example.com\x1b\\link\x1b]8;;\x1b\\ plain\r\n\
             \x1b[44m\x1b[K\x1b[0m\r\n\
             CPU:\x1b[42m\x1b[K\x1b[48;2;1;2;3m\x1b[15G\x1b[3X\x1b[0m\x1b[19Gx\r\n\
             {}中\r\nunlinked",
            "w".repeat(usize::from(COLS) - 1),
        );
        for kind in [Kind::Attach, Kind::Resync] {
            let mut source = tracked();
            source.vt_write(content.as_bytes());
            let bytes = capture(&mut source, kind).unwrap();
            let mut replayed = tracked();
            if kind == Kind::Resync {
                replayed.vt_write(b"\x1b[45m\x1b[2Jold\r\nstate\x1b]8;;https://stale.example\x1b\\");
            }
            replayed.vt_write(&bytes);
            assert_replayed_cells(&mut source, &mut replayed);
            let colors = backgrounds(&mut replayed);
            assert_eq!(colors[0][3], None, "the gap remains unpainted");
            assert_eq!(colors[1], vec![Some(source.colors().palette[4]); usize::from(COLS)]);
            assert_eq!(colors[2][14..17], [Some(Rgb::new(1, 2, 3)); 3]);
            assert!(replayed.active_row(3).unwrap().wrapped);
            assert_eq!(replayed.active_row(4).unwrap().cells[0].text, "中");
            assert_eq!(
                replayed
                    .hyperlink_uri(Point::new(PointTag::Active, 9, 0))
                    .unwrap()
                    .as_deref(),
                Some("https://example.com")
            );
            // The cursor pen is unlinked after replay, despite the earlier cell links.
            source.vt_write(b"!");
            replayed.vt_write(b"!");
            assert_replayed_cells(&mut source, &mut replayed);
        }
    }

    #[test]
    fn the_title_and_working_directory_come_along() {
        let mut session = tracked();
        session.vt_write(b"\x1b]2;my title\x07\x1b]7;file://host/tmp/dir\x07text");
        let bytes = snapshot(&mut session);
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.contains("\x1b]2;my title\x07"), "{text:?}");
        assert!(text.contains("\x1b]7;file://host/tmp/dir\x1b\\"), "{text:?}");
        assert!(!bytes.contains(&0), "no NUL sentinel");
        let client = client(&bytes);
        assert_eq!(client.title(), "my title");
        assert_eq!(client.pwd(), session.pwd());
        // none set, none written
        let mut bare = tracked();
        bare.vt_write(b"text");
        let text = String::from_utf8_lossy(&snapshot(&mut bare)).into_owned();
        assert!(!text.contains("\x1b]2;") && !text.contains("\x1b]7;"), "{text:?}");
    }

    /// The session wrote `prefix`; a client restored from its snapshot and the session both take `suffix`: they end
    /// in the same state.
    fn assert_cut_resumes(prefix: &[u8], suffix: &[u8]) {
        let mut session = tracked();
        session.vt_write(prefix);
        let bytes = snapshot(&mut session);
        let mut client = client(&bytes);
        session.vt_write(suffix);
        client.vt_write(suffix);
        assert_eq!(
            state(&mut client),
            state(&mut session),
            "prefix {prefix:?}, suffix {suffix:?}"
        );
    }

    #[test]
    fn a_cut_mid_sequence_is_restored() {
        assert_cut_resumes(b"plain \x1b[3", b"1mRED\x1b[0m $ ");
        assert_cut_resumes(b"\x1b]2;my ti", b"tle\x07READY $ ");
        assert_cut_resumes(b"price \xe2\x82", b"\xac $ ");
        assert_cut_resumes(b"dcs \x1bP$q", b"m\x1b\\ $ ");
        assert_cut_resumes(b"x\x1b[2\n", b"Cy");
        let mut session = tracked();
        session.vt_write(b"plain \x1b[3");
        assert!(snapshot(&mut session).ends_with(b"\x1b[3"));
    }

    #[test]
    fn an_overlong_sequence_leaves_no_cut_until_it_ends() {
        let mut session = Terminal::new(COLS, ROWS).unwrap();
        session.set_continuation_limit(16).unwrap();
        session.vt_write(b"\x1b]2;");
        session.vt_write(&[b'x'; 64]);
        assert!(!cut_available(&session));
        assert_eq!(capture(&mut session, Kind::Attach), Err(SnapshotError::Unavailable));
        session.vt_write(b"\x07after");
        assert!(cut_available(&session));
        assert!(capture(&mut session, Kind::Attach).is_ok());
        // a terminal that tracks nothing has no cut either
        let mut untracked = Terminal::new(COLS, ROWS).unwrap();
        assert!(!cut_available(&untracked));
        assert_eq!(capture(&mut untracked, Kind::Attach), Err(SnapshotError::Unavailable));
    }

    /// Everything of a terminal a client shows or acts on: the screen and its scrollback with the terminal state
    /// around them, the cursor, the screen in use, the title, the working directory, the colours and the modes a
    /// client's input and rendering depend on.
    #[derive(Debug, PartialEq, Eq)]
    struct Full {
        screen: String,
        rows: usize,
        cursor: (u16, u16),
        alternate: bool,
        title: String,
        pwd: String,
        colors: ngterm_ghostty_vt::TerminalColors,
        modes: Vec<(u16, bool)>,
    }

    fn full(terminal: &mut Terminal) -> Full {
        let options = FormatOptions {
            format: Format::Vt,
            unwrap: false,
            trim: true,
            extras: FormatExtras::RESTORE,
        };
        let screen = terminal.format(Region::Screen, options).unwrap().unwrap_or_default();
        Full {
            screen: String::from_utf8_lossy(&screen).into_owned(),
            rows: terminal.total_rows(),
            cursor: terminal.cursor(),
            alternate: terminal.alternate_screen(),
            title: terminal.title(),
            pwd: terminal.pwd(),
            colors: terminal.colors(),
            // cursor keys, cursor visible, the mouse's, focus events, bracketed paste
            modes: [1, 25, 1000, 1002, 1003, 1006, 1004, 2004]
                .into_iter()
                .map(|mode| (mode, terminal.mode(Mode::dec(mode))))
                .collect(),
        }
    }

    #[test]
    fn a_resync_resets_what_the_client_was_sent_before_its_snapshot() {
        // the client was sent output up to a cut inside styled text, an open hyperlink and a CSI; then its snapshot
        let sent: &[u8] = b"line\r\n\x1b[1;44m\x1b]8;;http://example.com\x1b\\link\x1b[4h\x1b[3";
        let mut session = tracked();
        session.vt_write(sent);
        session.vt_write(b"2mmore\x1b[0m\x1b]8;;\x1b\\\x1b[4l $ ");
        let mut resynced = client(sent);
        let bytes = capture(&mut session, Kind::Resync).unwrap();
        assert!(bytes.starts_with(RESYNC_RESET));
        resynced.vt_write(&bytes);
        let mut fresh = client(&capture(&mut session, Kind::Attach).unwrap());
        assert_eq!(full(&mut resynced), full(&mut fresh));
        assert_eq!(full(&mut resynced), full(&mut session));
        session.vt_write(b"next");
        resynced.vt_write(b"next");
        assert_eq!(full(&mut resynced), full(&mut session));
    }

    /// `count` lines, `<word> 1` on.
    fn numbered(word: &str, count: usize) -> Vec<u8> {
        (1..=count)
            .flat_map(|line| format!("{word} {line}\r\n").into_bytes())
            .collect()
    }

    #[test]
    fn a_resync_undoes_what_the_session_turned_off_after_the_client_fell_behind() {
        // the client was sent a scrollback, a title, colours, input modes and an app on the alternate screen, its
        // keyboard and cursor changed, up to a cut mid-CSI
        let sent = [
            numbered("old", 12).as_slice(),
            b"\x1b]2;old title\x07\x1b]7;file://host/old\x07\x1b]11;rgb:10/20/30\x07\x1b]4;1;rgb:01/02/03\x07",
            b"\x1b[?1h\x1b[?1000h\x1b[?1002h\x1b[?1006h\x1b[?1004h\x1b[?2004h",
            b"\x1b[?1049h\x1b[H\x1b[2J\x1b[>1u\x1b[?25l\x1b[5 q editor\x1b[3",
        ]
        .concat();
        let mut session = tracked();
        session.vt_write(&sent);
        // what the client was not sent: the app leaves and the session turns all of that off again
        session.vt_write(b"1m!\x1b[0m\x1b[<u\x1b[?25h\x1b[0 q\x1b[?1049l");
        session.vt_write(b"\x1b[?1l\x1b[?1000l\x1b[?1002l\x1b[?1006l\x1b[?1004l\x1b[?2004l");
        session.vt_write(b"\x1b]111\x07\x1b]104;1\x07\x1b]2;new title\x07");
        // and sets its own tab stops: only one, at column 5
        session.vt_write(b"\x1b[3g\x1b[5G\x1bH\r");
        session.vt_write(&numbered("new", 3));
        session.vt_write(b"$ ");
        let mut resynced = client(&sent);
        assert!(resynced.alternate_screen() && resynced.mode(Mode::dec(1000)));
        resynced.vt_write(&capture(&mut session, Kind::Resync).unwrap());
        let expected = full(&mut session);
        assert!(!expected.alternate_screen_or_modes_on(), "{expected:?}");
        assert_eq!(full(&mut resynced), expected);
        // the scrollback is the session's, not the client's with the session's added
        assert_eq!(resynced.total_rows(), session.total_rows());
        // the tab stops are the session's, and a first attach gets them too
        let mut attached = client(&capture(&mut session, Kind::Attach).unwrap());
        for terminal in [&mut session, &mut resynced, &mut attached] {
            terminal.vt_write(b"\x1b[H\t");
        }
        assert_eq!(session.cursor(), (4, 0));
        assert_eq!(resynced.cursor(), session.cursor());
        assert_eq!(attached.cursor(), session.cursor());
        session.vt_write(b"typed\r\n");
        resynced.vt_write(b"typed\r\n");
        assert_eq!(full(&mut resynced), full(&mut session));
    }

    impl Full {
        fn alternate_screen_or_modes_on(&self) -> bool {
            self.alternate || self.modes.iter().any(|&(mode, on)| on != (mode == 25))
        }
    }

    #[test]
    fn a_resync_carries_the_programs_colours_and_title_over_the_reset() {
        let mut session = tracked();
        session.vt_write(b"\x1b]4;3;rgb:0a/0b/0c\x07\x1b]10;rgb:aa/bb/cc\x07\x1b]2;kept\x07text");
        let mut resynced = client(b"\x1b]4;5;rgb:01/01/01\x07\x1b]12;rgb:02/02/02\x07\x1b]2;stale\x07");
        let bytes = capture(&mut session, Kind::Resync).unwrap();
        resynced.vt_write(&bytes);
        assert_eq!(full(&mut resynced), full(&mut session));
        assert_eq!(resynced.title(), "kept");
        // a first attach's terminal is fresh: a palette entry the program set comes along too
        let text = String::from_utf8_lossy(&snapshot(&mut session)).into_owned();
        assert!(
            text.starts_with("\x1b]4;3;rgb:0a/0b/0c\x1b\\\x1b]10;rgb:aa/bb/cc\x1b\\"),
            "{text:?}"
        );
        assert_eq!(full(&mut client(&snapshot(&mut session))), full(&mut session));
    }

    /// The style and the blink the cursor of `terminal` is drawn with.
    fn drawn_cursor(terminal: &mut Terminal) -> (CursorStyle, bool) {
        (cursor_style(terminal).unwrap(), terminal.mode(CURSOR_BLINKING))
    }

    /// A client whose own default cursor is a blinking underline, sent `before`, then a snapshot of `session`.
    fn themed_client(session: &mut Terminal, kind: Kind, before: &[u8]) -> Terminal {
        let mut client = Terminal::new(COLS, ROWS).unwrap();
        client.set_default_cursor(CursorStyle::Underline, true).unwrap();
        client.vt_write(before);
        client.vt_write(&capture(session, kind).unwrap());
        client
    }

    #[test]
    fn a_programs_cursor_wins_over_the_clients_default_and_no_choice_leaves_it() {
        let own = (CursorStyle::Underline, true);
        for (chosen, drawn) in [
            (b"".as_slice(), own),
            (b"\x1b[1 q", (CursorStyle::Block, true)),
            (b"\x1b[2 q", (CursorStyle::Block, false)),
            (b"\x1b[4 q", (CursorStyle::Underline, false)),
            (b"\x1b[5 q", (CursorStyle::Bar, true)),
            (b"\x1b[6 q", (CursorStyle::Bar, false)),
            (b"\x1b[6 q\x1b[?12h", (CursorStyle::Bar, true)),
            (b"\x1b[6 q\x1b[0 q", own),
        ] {
            for (kind, before) in [(Kind::Attach, b"".as_slice()), (Kind::Resync, b"\x1b[3 q")] {
                let mut session = tracked();
                session.vt_write(b"$ ");
                session.vt_write(chosen);
                let shown = drawn_cursor(&mut session);
                let mut client = themed_client(&mut session, kind, before);
                assert_eq!(drawn_cursor(&mut client), drawn, "{kind:?} {chosen:?}");
                assert_eq!(drawn_cursor(&mut session), shown, "the session's own stays: {chosen:?}");
                client.vt_write(b"\x1b[0 q");
                assert_eq!(drawn_cursor(&mut client), own, "a reset goes back to the client's");
            }
        }
    }

    #[test]
    fn a_blink_a_program_set_alone_comes_along_and_stays_in_the_session() {
        let mut session = tracked();
        session.vt_write(b"\x1b[?12h");
        let bytes = snapshot(&mut session);
        assert_eq!(drawn_cursor(&mut session), (UNCHOSEN_CURSOR, true));
        let mut client = Terminal::new(COLS, ROWS).unwrap();
        client.set_default_cursor(CursorStyle::Underline, false).unwrap();
        client.vt_write(&bytes);
        assert_eq!(drawn_cursor(&mut client), (CursorStyle::Underline, true));
    }

    #[test]
    fn each_screen_keeps_the_cursor_chosen_on_it() {
        let own = (CursorStyle::Underline, true);
        for (written, alternate, primary) in [
            (
                b"\x1b[6 q\x1b[?1049h\x1b[2 q".as_slice(),
                (CursorStyle::Block, false),
                CursorStyle::Bar,
            ),
            (b"\x1b[6 q\x1b[?1049h\x1b[0 q", own, CursorStyle::Bar),
            (
                b"\x1b[2 q\x1b[?1049h\x1b[6 q",
                (CursorStyle::Bar, false),
                CursorStyle::Block,
            ),
            (b"\x1b[2 q\x1b[?1049h\x1b[0 q", own, CursorStyle::Block),
            (b"\x1b[?1049h\x1b[6 q", (CursorStyle::Bar, false), own.0),
            (b"\x1b[?1049h\x1b[2 q", (CursorStyle::Block, false), own.0),
            (b"\x1b[?1049h", own, own.0),
        ] {
            let mut session = tracked();
            session.vt_write(written);
            let mut client = themed_client(&mut session, Kind::Attach, b"");
            assert_eq!(drawn_cursor(&mut client), alternate, "{written:?}");
            client.vt_write(b"\x1b[?1049l");
            assert_eq!(drawn_cursor(&mut client).0, primary, "{written:?}");
        }
    }

    #[test]
    fn a_cursor_chosen_on_the_alternate_screen_is_no_choice_on_the_primary_one() {
        let own = (CursorStyle::Underline, true);
        for chosen in ["\x1b[6 q", "\x1b[2 q", "\x1b[6 q\x1b[2 q"] {
            for (kind, before) in [(Kind::Attach, b"".as_slice()), (Kind::Resync, b"\x1b[3 q")] {
                let mut session = tracked();
                session.vt_write(format!("$ \x1b[?1049h{chosen}\x1b[?1049l").as_bytes());
                let mut client = themed_client(&mut session, kind, before);
                assert_eq!(drawn_cursor(&mut client), own, "{kind:?} {chosen:?}");
                client.set_default_cursor(CursorStyle::Bar, false).unwrap();
                assert_eq!(
                    drawn_cursor(&mut client),
                    (CursorStyle::Bar, false),
                    "it follows the client's next default"
                );
            }
        }
    }

    #[test]
    fn a_snapshot_carries_the_programs_wish_for_shift() {
        for (request, asked) in [
            (b"".as_slice(), None),
            (b"\x1b[>0s", Some(false)),
            (b"\x1b[>1s", Some(true)),
        ] {
            let mut session = tracked();
            session.vt_write(b"\x1b[?1000h");
            session.vt_write(request);
            let attached = client(&capture(&mut session, Kind::Attach).unwrap());
            assert_eq!(attached.mouse_shift_capture(), asked);
            // what the client was sent before it fell behind goes
            let mut resynced = client(b"\x1b[>1s");
            resynced.vt_write(&capture(&mut session, Kind::Resync).unwrap());
            assert_eq!(resynced.mouse_shift_capture(), asked);
        }
    }

    #[test]
    fn a_full_screen_programs_wish_for_shift_comes_along_with_the_screen_under_it() {
        for (request, asked) in [("\x1b[>0s", false), ("\x1b[>1s", true)] {
            for (kind, behind) in [(Kind::Attach, ""), (Kind::Resync, "old\x1b[?1049hold full screen")] {
                let mut session = tracked();
                session.vt_write(b"1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\r\n$ vim\x1b[?1049h\x1b[?1000h\x1b[Hfile");
                session.vt_write(request.as_bytes());
                let bytes = String::from_utf8(capture(&mut session, kind).unwrap()).unwrap();
                let (held, _) = bytes.split_once("\x1b[?2026l").unwrap();
                let (_, after_cells) = held.split_once("file").unwrap();
                assert!(after_cells.contains(request), "{kind:?}: {bytes:?}");
                assert_eq!(bytes.matches(request).count(), 1, "{kind:?}: {bytes:?}");

                let mut client = client(behind.as_bytes());
                client.vt_write(bytes.as_bytes());
                assert_eq!(client.mouse_shift_capture(), Some(asked), "{kind:?}");
                assert_eq!(state(&mut client), state(&mut session), "{kind:?}");
                for terminal in [&mut session, &mut client] {
                    terminal.vt_write(b"\x1b[?1049l");
                }
                assert_eq!(state(&mut client), state(&mut session), "{kind:?}");
                assert!(plain(&mut client, Region::Screen).ends_with("7\n$ vim"), "{kind:?}");
            }
        }
    }

    #[test]
    fn a_sessions_last_snapshot_needs_no_cut() {
        let mut session = Terminal::new(COLS, ROWS).unwrap();
        session.set_continuation_limit(16).unwrap();
        session.vt_write(b"done\x1b]2;");
        session.vt_write(&[b'x'; 64]);
        assert_eq!(capture(&mut session, Kind::Resync), Err(SnapshotError::Unavailable));
        let last = capture(&mut session, Kind::Last).unwrap();
        assert!(last.starts_with(RESYNC_RESET));
        let mut client = client(b"\x1b[?1049hstale");
        client.vt_write(&last);
        assert_eq!(full(&mut client), full(&mut session));
    }

    #[test]
    fn chunks_are_bounded() {
        let data = vec![b'x'; CHUNK_SIZE * 2 + 1];
        let sizes: Vec<usize> = chunks(&data).map(<[u8]>::len).collect();
        assert_eq!(sizes, [CHUNK_SIZE, CHUNK_SIZE, 1]);
        assert_eq!(chunks(&[]).count(), 0);
    }

    #[test]
    fn recovery_bytes_follow_the_reset_and_preserve_the_parser_continuation() {
        let mut session = tracked();
        session.vt_write(b"text\x1b[3");
        let attach = capture(&mut session, Kind::Attach).unwrap();
        let mut unchanged = attach.clone();
        insert_after_reset(&mut unchanged, b"clipboard");
        assert_eq!(unchanged, attach);
        let original = capture(&mut session, Kind::Resync).unwrap();
        let mut resync = original.clone();
        insert_after_reset(&mut resync, &[]);
        assert_eq!(resync, original);
        let recovery = b"\x1b]52;c;YQ==\x1b\\";
        insert_after_reset(&mut resync, recovery);
        assert_eq!(&resync[..RESYNC_RESET.len()], RESYNC_RESET);
        assert_eq!(
            &resync[RESYNC_RESET.len()..RESYNC_RESET.len() + recovery.len()],
            recovery
        );
        assert_eq!(
            &resync[RESYNC_RESET.len() + recovery.len()..],
            &original[RESYNC_RESET.len()..]
        );
        assert!(resync.ends_with(b"\x1b[3"));
    }

    #[test]
    fn snapshot_errors_explain_why_a_client_could_not_be_resynced() {
        assert_eq!(
            SnapshotError::Unavailable.to_string(),
            "no consistent snapshot can be cut now: the session's terminal is inside a sequence it cannot hand on"
        );
        assert_eq!(
            SnapshotError::Format("out of memory".to_owned()).to_string(),
            "the session's terminal could not be formatted: out of memory"
        );
    }

    #[test]
    fn a_formatter_error_is_reported_without_changing_the_terminal() {
        let mut terminal = tracked();
        terminal.vt_write(b"preserved");
        let before = state(&mut terminal);
        let outside = Region::Range {
            start: Point::new(PointTag::Viewport, 0, 0),
            end: Point::new(PointTag::Viewport, 0, u32::from(ROWS)),
            rectangle: false,
        };
        let error = format(&mut terminal, outside, FormatExtras::empty(), true).unwrap_err();
        assert_eq!(
            error.to_string(),
            "the session's terminal could not be formatted: libghostty-vt refused an invalid value"
        );
        assert_eq!(state(&mut terminal), before);
    }

    #[derive(Clone, Default)]
    struct CutEffects {
        replies: std::sync::Arc<std::sync::Mutex<Vec<Vec<u8>>>>,
        titles: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    }

    impl ngterm_ghostty_vt::Effects for CutEffects {
        fn write_pty(&mut self, bytes: &[u8]) {
            self.replies.lock().unwrap().push(bytes.to_vec());
        }
        fn title_changed(&mut self, title: &str) {
            self.titles.lock().unwrap().push(title.to_owned());
        }
    }

    #[test]
    fn every_c1_restart_cut_restores_without_repeated_effects() {
        for corpus in [
            b"\x1b_hello\x9b31mtext".as_slice(),
            b"\x1b_Ga=q\x90$qm\x1b\\text",
            b"\x1b_hello\x9d2;title\x07text",
        ] {
            for cut in 0..=corpus.len() {
                for kind in [Kind::Attach, Kind::Resync] {
                    assert_c1_cut(corpus, cut, kind);
                }
            }
        }
    }

    fn assert_c1_cut(corpus: &[u8], cut: usize, kind: Kind) {
        let mut session = tracked();
        let original = CutEffects::default();
        session.set_effects(Box::new(original.clone())).unwrap();
        session.vt_write(&corpus[..cut]);
        let bytes = capture(&mut session, kind).unwrap();
        let mut restored = tracked();
        let effects = CutEffects::default();
        restored.set_effects(Box::new(effects.clone())).unwrap();
        restored.vt_write(&bytes);
        assert!(
            effects.replies.lock().unwrap().is_empty(),
            "restoring must not repeat a query"
        );
        let expected_titles = if session.title().is_empty() && kind == Kind::Attach {
            Vec::new()
        } else {
            vec![session.title()]
        };
        assert_eq!(*effects.titles.lock().unwrap(), expected_titles);
        original.replies.lock().unwrap().clear();
        original.titles.lock().unwrap().clear();
        effects.titles.lock().unwrap().clear();
        session.vt_write(&corpus[cut..]);
        restored.vt_write(&corpus[cut..]);
        assert_eq!(state(&mut restored), state(&mut session), "{corpus:?} cut {cut}");
        assert_replayed_cells(&mut session, &mut restored);
        assert_eq!(*effects.replies.lock().unwrap(), *original.replies.lock().unwrap());
        assert_eq!(*effects.titles.lock().unwrap(), *original.titles.lock().unwrap());
    }
}
