//! [`Terminal`]: an owned `GhosttyTerminal`.

use std::ffi::c_void;

use crate::effects::{CALLBACKS, EffectsSlot};
use crate::memory::{Allocated, Bounded, largest_block};
use crate::scan::blink::{BlinkTracker, ProgramBlink};
use crate::snapshot::PendingHistory;
use crate::write::{Boundaries, WriteStop};
use crate::{
    Continuation, CursorStyle, Effects, Error, Handle, Mode, MouseShape, Rgb, ScrollbackLimits, TerminalColors, ffi,
    string_bytes,
};

/// A viewport scroll.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Scroll {
    /// To the top of the scrollback.
    Top,
    /// To the active area.
    Bottom,
    /// By rows; negative is up.
    Rows(isize),
    /// By shell prompts (needs the shell's semantic prompt marks); negative is back.
    Prompts(isize),
    /// To the absolute row (0 is the top of the scrollback), which becomes the first visible row; clamped to the
    /// active area.
    Row(usize),
}

/// Form feed: the shell repaints its prompt after a clear at the prompt.
const FORM_FEED: &[u8] = b"\x0c";
/// Kitty graphics: delete every image and placement, quietly.
pub const KITTY_DELETE_ALL: &[u8] = b"\x1b_Ga=d,d=A,q=2\x1b\\";

/// The C callback for what the library writes to the program.
pub(crate) type WritePty = unsafe extern "C" fn(ffi::GhosttyTerminal, *mut c_void, *const u8, usize);

/// One VT: parser, screens and scrollback, owned and freed on drop.
///
/// Mutating calls take `&mut self`, which serializes them as the C API asks; the handle is `Send` and not `Sync`
/// (crate docs). Installed [`Effects`] run inside those calls.
#[derive(Debug)]
pub struct Terminal {
    // Fields drop in declaration order: a snapshot decoder still restoring history (it borrows the terminal) goes
    // first, then the terminal (which can call the effects), then the effects.
    pub(crate) history: Option<PendingHistory>,
    raw: Handle<ffi::GhosttyTerminalImpl>,
    effects: Option<EffectsSlot>,
    grants: std::sync::Arc<std::sync::Mutex<crate::ClipboardGrants>>,
    // after the terminal, which frees its memory through it
    pub(crate) memory: Option<Bounded>,
    blink: BlinkTracker,
    /// The user's `cursor-style-blink`, which mode 12 does not change.
    configured_blink: Option<bool>,
}

/// How far [`Terminal::vt_write_more_until`] first looks for a mode 12. A look that finds none makes the next one 8 times
/// as long. So a stop leaves at most this and 8 times the consumed bytes to be read again.
const FIRST_LOOK: usize = 64;
/// The longest look, which stays in the cache of the CPU for the terminal.
const LONGEST_LOOK: usize = 32 * 1024;

/// The mode of a cursor that blinks.
const BLINK: Mode = Mode::dec(12);

// SAFETY: libghostty-vt creates no threads and keeps no thread-local state (`grep threadlocal src/terminal` is empty
// at LIBGHOSTTY_VT_REV; its process-global sys hooks are plain variables), and a terminal may be used from any thread
// as long as calls are serialized (`render.h`, `terminal.h`); the same holds for a snapshot decoder, which is reached
// only through the terminal it restores. Moving the owned handles to another thread is therefore sound. It is
// deliberately not `Sync`: `&Terminal` reads must not race the `&mut` calls of another thread.
unsafe impl Send for Terminal {}

impl Terminal {
    /// A terminal of `cols` x `rows` cells with the library's defaults (scrollback limits and the rest).
    ///
    /// # Errors
    ///
    /// [`Error::InvalidValue`] for a zero dimension, [`Error::OutOfMemory`] when the allocation fails.
    pub fn new(cols: u16, rows: u16) -> Result<Self, Error> {
        Self::create(cols, rows, None)
    }

    /// As [`Terminal::new`], with `images` bytes of Kitty image storage per screen, for a program that is not trusted
    /// with the memory of this process: the library gets no block much larger than one image of the whole storage, so
    /// what would need one (an image that a program sends, before the library reads its storage limit) fails with
    /// `ENOMEM`, or `EINVAL` for a PNG, whose hook can only report that it failed. So does each image of one write
    /// ([`Terminal::start_write`]) past those that take two such blocks together, where a block of 64 KiB or less is
    /// not counted. [`Terminal::allocated`] tells what the library holds, and [`Terminal::bound_images`] bounds it
    /// after a write. The text's pages are in none of these.
    ///
    /// # Errors
    ///
    /// As [`Terminal::new`].
    pub fn bounded(cols: u16, rows: u16, images: u64) -> Result<Self, Error> {
        let mut terminal = Self::create(cols, rows, Some(Bounded::new(largest_block(images))))?;
        terminal.set_kitty_image_storage_limit(images)?;
        Ok(terminal)
    }

    /// What a [`Terminal::bounded`] holds; `None` for any other.
    #[must_use]
    pub fn allocated(&self) -> Option<Allocated> {
        self.memory.as_ref().map(Bounded::allocated)
    }

    pub(crate) fn create(cols: u16, rows: u16, memory: Option<Bounded>) -> Result<Self, Error> {
        // the process-global hooks must be final before any terminal can read them (`sys` docs)
        crate::sys::seal();
        let mut raw: ffi::GhosttyTerminal = std::ptr::null_mut();
        let allocator = memory.as_ref().map_or(std::ptr::null(), Bounded::as_ptr);
        // SAFETY: a null allocator selects the library's default one, and a bounded one outlives the terminal (field
        // order); `raw` is a valid out-pointer that the call fills on success only.
        let result = unsafe { ffi::ghostty_terminal_new(allocator, &raw mut raw, cols, rows) };
        Error::check(result)?;
        Ok(Self {
            history: None,
            raw: Handle::new(raw, ffi::ghostty_terminal_free)?,
            effects: None,
            grants: std::sync::Arc::default(),
            memory,
            blink: BlinkTracker::default(),
            configured_blink: None,
        })
    }

    /// Install `effects`: every callback of [`Effects`] is registered, replacing any earlier handler (dropped after
    /// the switch).
    ///
    /// # Errors
    ///
    /// The library's result when an option is refused (a library without one of the bound options).
    pub fn set_effects(&mut self, effects: Box<dyn Effects>) -> Result<(), Error> {
        let slot = EffectsSlot::with_grants(effects, std::sync::Arc::clone(&self.grants));
        // SAFETY: `self.raw` is live and `&mut self` serializes the call; the userdata is the slot's heap pointer,
        // which stays valid until the slot is replaced or dropped after the terminal (field order).
        let result =
            unsafe { ffi::ghostty_terminal_set(self.raw.ptr(), ffi::GHOSTTY_TERMINAL_OPT_USERDATA, slot.userdata()) };
        Error::check(result)?;
        let previous = self.effects.replace(slot);
        for &(option, callback) in CALLBACKS {
            // SAFETY: each option takes its callback's function pointer itself, and `CALLBACKS` pairs every option
            // with a trampoline of exactly that option's C signature.
            Error::check(unsafe { ffi::ghostty_terminal_set(self.raw.ptr(), option, callback) })?;
        }
        drop(previous);
        Ok(())
    }

    /// This terminal's grant table. Serialize paste queueing and token registration under the terminal lock.
    #[must_use]
    pub fn clipboard_grants(&self) -> std::sync::Arc<std::sync::Mutex<crate::ClipboardGrants>> {
        std::sync::Arc::clone(&self.grants)
    }

    /// Set the scrollback limits; lowering one prunes history right away.
    ///
    /// # Errors
    ///
    /// The library's result when a value is refused.
    pub fn set_scrollback_limits(&mut self, limits: ScrollbackLimits) -> Result<(), Error> {
        for (option, limit) in [
            (ffi::GHOSTTY_TERMINAL_OPT_SCROLLBACK_MAX_BYTES, limits.max_bytes),
            (ffi::GHOSTTY_TERMINAL_OPT_SCROLLBACK_MAX_LINES, limits.max_lines),
        ] {
            // null is the library's default, for the bytes 10,000 of them: only the maximum is no limit
            let value = limit.unwrap_or(usize::MAX);
            // SAFETY: `self.raw` is live; both options read a `size_t` during the call.
            Error::check(unsafe { ffi::ghostty_terminal_set(self.raw.ptr(), option, (&raw const value).cast()) })?;
        }
        Ok(())
    }

    /// Set the Kitty image storage limit in bytes on every screen; zero disables the Kitty graphics protocol and
    /// deletes every image.
    ///
    /// # Errors
    ///
    /// The library's result when the value is refused.
    pub fn set_kitty_image_storage_limit(&mut self, bytes: u64) -> Result<(), Error> {
        // SAFETY: `self.raw` is live; the option takes a `uint64_t *` read during the call.
        let result = unsafe {
            ffi::ghostty_terminal_set(
                self.raw.ptr(),
                ffi::GHOSTTY_TERMINAL_OPT_KITTY_IMAGE_STORAGE_LIMIT,
                (&raw const bytes).cast(),
            )
        };
        Error::check(result)
    }

    /// The Kitty image storage limit in bytes; zero when the protocol is off.
    #[must_use]
    pub fn kitty_image_storage_limit(&self) -> u64 {
        let mut bytes: u64 = 0;
        // SAFETY: `self.raw` is live; the key writes a `uint64_t`, and nothing when it has no value.
        unsafe {
            ffi::ghostty_terminal_get(
                self.raw.ptr(),
                ffi::GHOSTTY_TERMINAL_DATA_KITTY_IMAGE_STORAGE_LIMIT,
                (&raw mut bytes).cast(),
            )
        };
        bytes
    }

    /// The Kitty placements stored on all screens, where [`Terminal::kitty_graphics`] has those of the active one.
    #[must_use]
    pub fn kitty_placements(&self) -> usize {
        // SAFETY: `self.raw` is live; the key writes a `size_t`, and nothing without Kitty graphics.
        unsafe { crate::effects::terminal_number(self.raw.ptr(), ffi::GHOSTTY_TERMINAL_DATA_KITTY_PLACEMENTS) }
    }

    /// The current scrollback limits.
    #[must_use]
    pub fn scrollback_limits(&self) -> ScrollbackLimits {
        let limit = |data| {
            let mut value: usize = 0;
            // SAFETY: `self.raw` is live; both keys write a `size_t`, and fail with `NO_VALUE` when unlimited.
            let result = unsafe { ffi::ghostty_terminal_get(self.raw.ptr(), data, (&raw mut value).cast()) };
            (result == ffi::GHOSTTY_SUCCESS).then_some(value)
        };
        ScrollbackLimits {
            max_bytes: limit(ffi::GHOSTTY_TERMINAL_DATA_SCROLLBACK_MAX_BYTES),
            max_lines: limit(ffi::GHOSTTY_TERMINAL_DATA_SCROLLBACK_MAX_LINES),
        }
    }

    /// Set or reset a mode directly (no render-hold callback runs for [`Mode::SYNC_OUTPUT`]).
    ///
    /// # Errors
    ///
    /// [`Error::InvalidValue`] for a mode the library does not know.
    pub fn set_mode(&mut self, mode: Mode, value: bool) -> Result<(), Error> {
        let config = ffi::GhosttyTerminalModeConfig { mode: mode.0, value };
        // SAFETY: `self.raw` is live; `OPT_MODE` takes a `GhosttyTerminalModeConfig *` read during the call.
        let result = unsafe {
            ffi::ghostty_terminal_set(
                self.raw.ptr(),
                ffi::GHOSTTY_TERMINAL_OPT_MODE,
                (&raw const config).cast(),
            )
        };
        Error::check(result)
    }

    /// Set a mode's reset default: the current value and the one a reset (RIS; DECSTR for its subset) restores, as
    /// Ghostty's termio sets its `default_modes` from the config.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidValue`] for a mode the library does not know or whose default cannot be configured (one that
    /// mirrors other terminal state, as the alternate screen).
    pub fn set_mode_default(&mut self, mode: Mode, value: bool) -> Result<(), Error> {
        let config = ffi::GhosttyTerminalModeConfig { mode: mode.0, value };
        // SAFETY: `self.raw` is live; `OPT_MODE_DEFAULT` takes a `GhosttyTerminalModeConfig *` read during the call.
        let result = unsafe {
            ffi::ghostty_terminal_set(
                self.raw.ptr(),
                ffi::GHOSTTY_TERMINAL_OPT_MODE_DEFAULT,
                (&raw const config).cast(),
            )
        };
        Error::check(result)
    }

    /// Whether a mode is set (`false` for a mode the library does not know).
    #[must_use]
    pub fn mode(&self, mode: Mode) -> bool {
        let mut config = ffi::GhosttyTerminalModeConfig {
            mode: mode.0,
            value: false,
        };
        // SAFETY: `self.raw` is live; `DATA_MODE` reads `mode` and writes `value` of the config.
        unsafe {
            ffi::ghostty_terminal_get(
                self.raw.ptr(),
                ffi::GHOSTTY_TERMINAL_DATA_MODE,
                (&raw mut config).cast(),
            )
        };
        config.value
    }

    /// The window title (OSC 0/2), empty when none was set.
    #[must_use]
    pub fn title(&self) -> String {
        self.get_string(ffi::GHOSTTY_TERMINAL_DATA_TITLE)
    }

    /// The working directory a program reported (OSC 7/9/1337), raw; empty when none.
    #[must_use]
    pub fn pwd(&self) -> String {
        self.get_string(ffi::GHOSTTY_TERMINAL_DATA_PWD)
    }

    /// The effective colors.
    #[must_use]
    pub fn colors(&self) -> TerminalColors {
        let mut palette = [ffi::GhosttyColorRgb { r: 0, g: 0, b: 0 }; 256];
        // SAFETY: `self.raw` is live; `DATA_COLOR_PALETTE` writes 256 `GhosttyColorRgb` (it always has a value).
        unsafe {
            ffi::ghostty_terminal_get(
                self.raw.ptr(),
                ffi::GHOSTTY_TERMINAL_DATA_COLOR_PALETTE,
                palette.as_mut_ptr().cast(),
            )
        };
        TerminalColors {
            foreground: self.color(ffi::GHOSTTY_TERMINAL_DATA_COLOR_FOREGROUND),
            background: self.color(ffi::GHOSTTY_TERMINAL_DATA_COLOR_BACKGROUND),
            cursor: self.color(ffi::GHOSTTY_TERMINAL_DATA_COLOR_CURSOR),
            palette: Box::new(palette.map(Rgb::from)),
        }
    }

    /// The default colors, the overrides programs set (OSC 4/10/11/12) left out: the theme
    /// ([`Terminal::set_default_colors`], [`Terminal::set_default_palette`]).
    #[must_use]
    pub fn default_colors(&self) -> TerminalColors {
        TerminalColors {
            foreground: self.color(ffi::GHOSTTY_TERMINAL_DATA_COLOR_FOREGROUND_DEFAULT),
            background: self.color(ffi::GHOSTTY_TERMINAL_DATA_COLOR_BACKGROUND_DEFAULT),
            cursor: self.color(ffi::GHOSTTY_TERMINAL_DATA_COLOR_CURSOR_DEFAULT),
            palette: self.default_palette(),
        }
    }

    /// The color `data` names (one of the foreground, background and cursor keys, current or default); `None` when
    /// unset.
    fn color(&self, data: ffi::GhosttyTerminalData) -> Option<Rgb> {
        let mut value = ffi::GhosttyColorRgb { r: 0, g: 0, b: 0 };
        // SAFETY: `self.raw` is live; the color keys write a `GhosttyColorRgb`, or fail when unset.
        let result = unsafe { ffi::ghostty_terminal_get(self.raw.ptr(), data, (&raw mut value).cast()) };
        (result == ffi::GHOSTTY_SUCCESS).then(|| Rgb::from(value))
    }

    /// Set the default foreground, background and cursor colors (the theme; programs override them with OSC 10/11/12).
    /// `None` unsets one. A render state reports its default colors only while both foreground and background are set.
    ///
    /// # Errors
    ///
    /// The library's result when a value is refused.
    pub fn set_default_colors(
        &mut self,
        foreground: Option<Rgb>,
        background: Option<Rgb>,
        cursor: Option<Rgb>,
    ) -> Result<(), Error> {
        for (option, color) in [
            (ffi::GHOSTTY_TERMINAL_OPT_COLOR_FOREGROUND, foreground),
            (ffi::GHOSTTY_TERMINAL_OPT_COLOR_BACKGROUND, background),
            (ffi::GHOSTTY_TERMINAL_OPT_COLOR_CURSOR, cursor),
        ] {
            let color = color.map(|color| ffi::GhosttyColorRgb {
                r: color.r,
                g: color.g,
                b: color.b,
            });
            let value = color
                .as_ref()
                .map_or(std::ptr::null(), |color| std::ptr::from_ref(color).cast());
            // SAFETY: `self.raw` is live; the color options take a `GhosttyColorRgb *` read during the call, or null.
            Error::check(unsafe { ffi::ghostty_terminal_set(self.raw.ptr(), option, value) })?;
        }
        Ok(())
    }

    /// Set the default 256-color palette, keeping the slots programs overrode (OSC 4); `None` restores the library's
    /// built-in palette.
    ///
    /// # Errors
    ///
    /// The library's result when the value is refused.
    pub fn set_default_palette(&mut self, palette: Option<&[Rgb; 256]>) -> Result<(), Error> {
        let raw = palette.map(|palette| {
            palette.map(|color| ffi::GhosttyColorRgb {
                r: color.r,
                g: color.g,
                b: color.b,
            })
        });
        let value = raw.as_ref().map_or(std::ptr::null(), |raw| raw.as_ptr().cast());
        // SAFETY: `self.raw` is live; `OPT_COLOR_PALETTE` takes a pointer to 256 `GhosttyColorRgb` read during the
        // call, or null.
        let result =
            unsafe { ffi::ghostty_terminal_set(self.raw.ptr(), ffi::GHOSTTY_TERMINAL_OPT_COLOR_PALETTE, value) };
        Error::check(result)
    }

    /// Set the cursor the terminal starts with and returns to on `CSI 0 q` (Ghostty's `cursor-style` and
    /// `cursor-style-blink`, which Ghostty's termio applies to every terminal); the current cursor takes it too while
    /// no program chose one. With a `blink`, DEC mode 12 no longer changes the cursor and DECSCUSR still does, as
    /// Ghostty's termio has it; with none the cursor blinks until a program says otherwise. The library's own default
    /// is a steady block.
    ///
    /// # Errors
    ///
    /// The library's result when a value is refused.
    pub fn set_default_cursor(&mut self, style: CursorStyle, blink: Option<bool>) -> Result<(), Error> {
        self.configured_blink = blink;
        self.blink.config_reloaded();
        let blink = blink.unwrap_or(true);
        let style: ffi::GhosttyCursorStyle = match style {
            CursorStyle::Bar => ffi::GHOSTTY_CURSOR_STYLE_BAR,
            CursorStyle::Block => ffi::GHOSTTY_CURSOR_STYLE_BLOCK,
            CursorStyle::Underline => ffi::GHOSTTY_CURSOR_STYLE_UNDERLINE,
            CursorStyle::BlockHollow => ffi::GHOSTTY_CURSOR_STYLE_BLOCK_HOLLOW,
        };
        // SAFETY: `self.raw` is live; `OPT_DEFAULT_CURSOR_STYLE` takes a `GhosttyCursorStyle *` read during the
        // call.
        let result = unsafe {
            ffi::ghostty_terminal_set(
                self.raw.ptr(),
                ffi::GHOSTTY_TERMINAL_OPT_DEFAULT_CURSOR_STYLE,
                (&raw const style).cast(),
            )
        };
        Error::check(result)?;
        // SAFETY: `self.raw` is live; `OPT_DEFAULT_CURSOR_BLINK` takes a `bool *` read during the call.
        let result = unsafe {
            ffi::ghostty_terminal_set(
                self.raw.ptr(),
                ffi::GHOSTTY_TERMINAL_OPT_DEFAULT_CURSOR_BLINK,
                (&raw const blink).cast(),
            )
        };
        Error::check(result)
    }

    /// The default palette (the built-in one unless [`Terminal::set_default_palette`] replaced it), OSC 4 overrides
    /// ignored.
    #[must_use]
    pub fn default_palette(&self) -> Box<[Rgb; 256]> {
        let mut palette = [ffi::GhosttyColorRgb { r: 0, g: 0, b: 0 }; 256];
        // SAFETY: `self.raw` is live; `DATA_COLOR_PALETTE_DEFAULT` writes 256 `GhosttyColorRgb` (it always has one).
        unsafe {
            ffi::ghostty_terminal_get(
                self.raw.ptr(),
                ffi::GHOSTTY_TERMINAL_DATA_COLOR_PALETTE_DEFAULT,
                palette.as_mut_ptr().cast(),
            )
        };
        Box::new(palette.map(Rgb::from))
    }

    /// The mouse pointer shape the program asked for (OSC 22).
    #[must_use]
    pub fn mouse_shape(&self) -> MouseShape {
        let mut value: ffi::GhosttyMouseShape = ffi::GHOSTTY_MOUSE_SHAPE_DEFAULT;
        // SAFETY: `self.raw` is live; `DATA_MOUSE_SHAPE` writes a `GhosttyMouseShape`.
        unsafe {
            ffi::ghostty_terminal_get(
                self.raw.ptr(),
                ffi::GHOSTTY_TERMINAL_DATA_MOUSE_SHAPE,
                (&raw mut value).cast(),
            )
        };
        MouseShape::from_raw(value)
    }

    /// Full reset (RIS) from the embedder's side. Only the render-hold callback runs (when a hold was on): unlike a
    /// program's RIS, this reports no [`Effects::reset`], progress removal or status clear. The title and pwd become
    /// empty in the terminal alone: as in Ghostty, the embedder does not report them.
    pub fn reset(&mut self) {
        // SAFETY: `self.raw` is live and `&mut self` serializes the call.
        unsafe { ffi::ghostty_terminal_reset(self.raw.ptr()) };
        self.blink = BlinkTracker::default();
        if let Some(blinks) = self.configured_blink {
            self.hold_blink(blinks);
        }
    }

    /// Makes the blink of the cursor the one that a user with `configured` as `cursor-style-blink` sees, from here on
    /// and for what the program reads back, for a terminal that answers for the terminals of its viewers. The shape and
    /// its default stay. With `reload`, that user applied a config.
    ///
    /// # Errors
    ///
    /// As [`Terminal::set_mode`].
    pub fn follow_blink(&mut self, configured: Option<bool>, reload: bool) -> Result<(), Error> {
        self.configured_blink = configured;
        if reload {
            self.blink.config_reloaded();
        }
        self.set_mode(BLINK, self.program_blink().shown(configured))
    }

    /// What the program chose for the blink of the cursor, whatever the user set.
    #[must_use]
    pub fn program_blink(&self) -> ProgramBlink {
        self.blink.program()
    }

    /// Gives a restored terminal the [`Terminal::program_blink`] of the one it came from, which the library's snapshot
    /// does not hold, and shows it. An unfinished sequence of the snapshot is read again.
    pub fn restore_program_blink(&mut self, program: ProgramBlink) {
        self.blink = BlinkTracker::with(program);
        self.hold_blink(program.shown(self.configured_blink));
        if let Ok(Continuation::Bytes(bytes)) = self.continuation() {
            self.blink.read(&bytes);
        }
    }

    /// [`Terminal::reset`] of a terminal behind Windows' console host. The host asks for key records
    /// ([`Mode::WIN32_INPUT`]) and focus reports ([`Mode::FOCUS_REPORT`]) only at its start and does not see this reset,
    /// so what it asked for stays on. Without key records no console host asked, and both modes go off.
    ///
    /// # Errors
    ///
    /// As [`Terminal::set_mode`]; the terminal is reset.
    pub fn reset_behind_console_host(&mut self) -> Result<(), Error> {
        let records = self.mode(Mode::WIN32_INPUT);
        let focus = records && self.mode(Mode::FOCUS_REPORT);
        self.reset();
        self.set_mode(Mode::WIN32_INPUT, records)?;
        self.set_mode(Mode::FOCUS_REPORT, focus)
    }

    /// A `GhosttyString` datum, copied (lossy UTF-8).
    fn get_string(&self, data: ffi::GhosttyTerminalData) -> String {
        let mut value = ffi::GhosttyString {
            ptr: std::ptr::null(),
            len: 0,
        };
        // SAFETY: `self.raw` is live; the keys passed here write a `GhosttyString`. On failure it stays empty.
        unsafe { ffi::ghostty_terminal_get(self.raw.ptr(), data, (&raw mut value).cast()) };
        // SAFETY: the bytes stay valid until the next mutating call, and `&self` excludes one during this copy.
        String::from_utf8_lossy(unsafe { string_bytes(value) }).into_owned()
    }

    /// Feed bytes from the PTY through the VT parser. Malformed input never fails: the library logs it and keeps the
    /// terminal consistent.
    pub fn vt_write(&mut self, bytes: &[u8]) {
        self.start_write();
        let mut rest = bytes;
        if self.configured_blink.is_some() {
            while let Some(last) = self.blink.find(rest) {
                self.write(&rest[..last]);
                let (command, after) = rest[last..].split_at(1);
                self.holding_blink(command, |terminal| terminal.write(command));
                rest = after;
            }
        } else {
            self.blink.read(rest);
        }
        self.write(rest);
    }

    /// Runs `write` of the end of a command that [`BlinkTracker::find`] found: a mode 12 then changes nothing, and the
    /// default cursor has the configured blink.
    fn holding_blink<T>(&mut self, command: &[u8], write: impl FnOnce(&mut Self) -> T) -> T {
        self.blink.read(command);
        let program = self.program_blink();
        let blinks = match self.configured_blink {
            Some(configured) if program.shape.is_none() && program.mode.is_none() => configured,
            _ => self.mode(BLINK),
        };
        let result = write(self);
        self.hold_blink(blinks);
        result
    }

    fn hold_blink(&mut self, blinks: bool) {
        let held = self.set_mode(BLINK, blinks);
        debug_assert!(held.is_ok(), "the library knows mode 12");
    }

    fn write(&mut self, bytes: &[u8]) {
        // SAFETY: `self.raw` is a live terminal owned by `self`, `&mut self` makes this the only call on it, and the
        // pointer and length describe the borrowed slice for the duration of the call.
        unsafe { ffi::ghostty_terminal_vt_write(self.raw.ptr(), bytes.as_ptr(), bytes.len()) };
    }

    /// Writes `bytes`, which are no output of a program, and gives `write_pty` with `userdata` what the library answers.
    /// No other callback must run for them: each gets this `userdata`.
    pub(crate) fn write_with(&mut self, write_pty: WritePty, userdata: *mut c_void, bytes: &[u8]) {
        let raw = self.raw.ptr();
        let set = |option, value| {
            // SAFETY: `self.raw` is live and `&mut self` serializes the call; each option takes the pointer itself.
            let result = unsafe { ffi::ghostty_terminal_set(raw, option, value) };
            debug_assert_eq!(result, ffi::GHOSTTY_SUCCESS);
        };
        set(ffi::GHOSTTY_TERMINAL_OPT_USERDATA, userdata.cast_const());
        set(ffi::GHOSTTY_TERMINAL_OPT_WRITE_PTY, write_pty as *const c_void);
        self.write(bytes);
        let (slot, callback) = match &self.effects {
            Some(slot) => (slot.userdata(), crate::effects::write_pty as *const c_void),
            None => (std::ptr::null(), std::ptr::null()),
        };
        set(ffi::GHOSTTY_TERMINAL_OPT_WRITE_PTY, callback);
        set(ffi::GHOSTTY_TERMINAL_OPT_USERDATA, slot);
    }

    /// A new write starts, whose images may take memory again ([`Terminal::bounded`]); nothing for any other terminal.
    /// [`Terminal::vt_write`] and [`Terminal::vt_write_until`] start one each. Output fed in parts under one hold of a
    /// lock is one write: this starts it, and [`Terminal::vt_write_more_until`] feeds the parts.
    pub fn start_write(&self) {
        if let Some(memory) = &self.memory {
            memory.start_write();
        }
    }

    /// Feed through the first requested parser boundary (`terminal.h`'s `vt_write_until`). Only the consumed
    /// prefix runs callbacks. Exhaustion consumes the whole slice and returns empty `reached` flags.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidValue`] for an empty boundary set; no bytes are consumed.
    pub fn vt_write_until(&mut self, bytes: &[u8], boundaries: Boundaries) -> Result<WriteStop, Error> {
        self.start_write();
        self.vt_write_more_until(bytes, boundaries)
    }

    /// [`Terminal::vt_write_until`] as a part of the write that [`Terminal::start_write`] started.
    ///
    /// # Errors
    ///
    /// As [`Terminal::vt_write_until`].
    pub fn vt_write_more_until(&mut self, bytes: &[u8], boundaries: Boundaries) -> Result<WriteStop, Error> {
        let mut consumed = 0;
        let mut look = FIRST_LOOK;
        loop {
            let rest = &bytes[consumed..];
            let holds = self.configured_blink.is_some();
            let near = if holds { &rest[..rest.len().min(look)] } else { rest };
            let mut ahead = self.blink;
            let command = if holds { ahead.find(near) } else { None };
            let mut stop = self.write_until(&near[..command.unwrap_or(near.len())], boundaries)?;
            if holds && stop.reached.is_empty() {
                self.blink = ahead;
            } else {
                self.blink.read(&near[..stop.consumed]);
            }
            consumed += stop.consumed;
            if !stop.reached.is_empty() {
                return Ok(WriteStop { consumed, ..stop });
            }
            if let Some(last) = command {
                let command = &near[last..=last];
                stop = self.holding_blink(command, |terminal| terminal.write_until(command, boundaries))?;
                consumed += stop.consumed;
            } else {
                look = LONGEST_LOOK.min(look * 8);
            }
            if !stop.reached.is_empty() || consumed == bytes.len() {
                return Ok(WriteStop { consumed, ..stop });
            }
        }
    }

    fn write_until(&mut self, bytes: &[u8], boundaries: Boundaries) -> Result<WriteStop, Error> {
        // SAFETY: the out-struct contains integers and C enums; zero is valid for each field.
        let mut stop: ffi::GhosttyTerminalWriteStop = unsafe { std::mem::zeroed() };
        stop.size = std::mem::size_of::<ffi::GhosttyTerminalWriteStop>();
        // SAFETY: the terminal is live and exclusively borrowed; the slice and sized out-struct live through the call.
        let result = unsafe {
            ffi::ghostty_terminal_vt_write_until(
                self.raw.ptr(),
                bytes.as_ptr(),
                bytes.len(),
                boundaries.bits(),
                &raw mut stop,
            )
        };
        if result != ffi::GHOSTTY_NO_VALUE {
            Error::check(result)?;
        }
        Ok(WriteStop::from_raw(stop))
    }

    /// Feed the shortest prefix bringing the parser to ground (no sequence or partial UTF-8 character).
    /// Already at ground returns `Some(0)`; exhaustion consumes the slice and returns `None`.
    pub fn vt_write_until_ground(&mut self, bytes: &[u8]) -> Option<usize> {
        // This fixed, nonempty flag set and the owned handle satisfy every argument requirement.
        self.vt_write_until(bytes, Boundaries::GROUND)
            .ok()
            .filter(|stop| stop.reached.contains(Boundaries::GROUND))
            .map(|stop| stop.consumed)
    }

    /// Whether the parser is at ground (see [`Terminal::vt_write_until_ground`]).
    #[must_use]
    pub fn at_ground(&self) -> bool {
        self.get_bool(ffi::GHOSTTY_TERMINAL_DATA_VT_GROUND, true)
    }

    /// Whether the cursor is at a shell prompt or its input (semantic prompt marks, OSC 133); false on the alternate
    /// screen or without marks.
    #[must_use]
    pub fn cursor_at_prompt(&self) -> bool {
        self.get_bool(ffi::GHOSTTY_TERMINAL_DATA_CURSOR_AT_PROMPT, false)
    }

    /// Clears the screen and its scrollback as Ghostty's `Termio.clearScreen` does, with the parser at ground
    /// ([`Terminal::at_ground`]); what to send the program, empty for nothing. `None`, nothing done, on the alternate
    /// screen.
    ///
    /// The C API has no call for it, so it is VT sequences. Not at a prompt Ghostty removes the rows above the cursor
    /// (`eraseActive`, the cursor following its row to the top); here `CSI n S` moves them up (`scrollUp` keeps the
    /// cursor's place and pending wrap), `CSI 3 J` drops them with the scrollback, and `CSI n A` takes the cursor back
    /// to its row. An approximation: the cursor move ends a pending wrap, a scroll region the program set limits the
    /// scroll, and the new rows take the pen's background.
    pub fn clear_screen(&mut self) -> Option<&'static [u8]> {
        if self.alternate_screen() {
            return None;
        }
        if self.cursor_at_prompt() {
            // at a prompt ED 2 moves the screen into the scrollback, so the scrollback goes last
            self.vt_write(b"\x1b[2J\x1b[3J");
            return Some(FORM_FEED);
        }
        let (_, row) = self.cursor();
        if row > 0 {
            self.vt_write(format!("\x1b[{row}S\x1b[3J\x1b[{row}A").as_bytes());
        } else {
            self.vt_write(b"\x1b[3J");
        }
        self.vt_write(KITTY_DELETE_ALL);
        Some(b"")
    }

    /// Resize to `cols` x `rows` cells of `cell_width_px` x `cell_height_px` pixels: the primary screen reflows,
    /// synchronized output ends, and an in-band size report goes out when mode 2048 is on.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidValue`] for a zero dimension, [`Error::OutOfMemory`] when reflow cannot allocate.
    pub fn resize(&mut self, cols: u16, rows: u16, cell_width_px: u32, cell_height_px: u32) -> Result<(), Error> {
        // SAFETY: `self.raw` is a live terminal owned by `self` and `&mut self` makes this the only call on it.
        let result = unsafe { ffi::ghostty_terminal_resize(self.raw.ptr(), cols, rows, cell_width_px, cell_height_px) };
        Error::check(result)
    }

    /// The width in cells.
    #[must_use]
    pub fn cols(&self) -> u16 {
        self.get_u16(ffi::GHOSTTY_TERMINAL_DATA_COLS)
    }

    /// The height in cells.
    #[must_use]
    pub fn rows(&self) -> u16 {
        self.get_u16(ffi::GHOSTTY_TERMINAL_DATA_ROWS)
    }

    /// The cursor's column and row in the active area, zero-based.
    #[must_use]
    pub fn cursor(&self) -> (u16, u16) {
        (
            self.get_u16(ffi::GHOSTTY_TERMINAL_DATA_CURSOR_X),
            self.get_u16(ffi::GHOSTTY_TERMINAL_DATA_CURSOR_Y),
        )
    }

    /// The total rows of the active screen, scrollback included.
    #[must_use]
    pub fn total_rows(&self) -> usize {
        let mut value: usize = 0;
        // SAFETY: the terminal is live; `DATA_TOTAL_ROWS` writes a `size_t`.
        unsafe {
            ffi::ghostty_terminal_get(
                self.raw.ptr(),
                ffi::GHOSTTY_TERMINAL_DATA_TOTAL_ROWS,
                (&raw mut value).cast(),
            )
        };
        value
    }

    /// Whether the viewport follows the active area (not scrolled back).
    #[must_use]
    pub fn viewport_at_bottom(&self) -> bool {
        self.get_bool(ffi::GHOSTTY_TERMINAL_DATA_VIEWPORT_ACTIVE, true)
    }

    /// Whether the alternate screen is active (a full-screen program such as `less` or `vim`).
    #[must_use]
    pub fn alternate_screen(&self) -> bool {
        let mut screen: ffi::GhosttyTerminalScreen = ffi::GHOSTTY_TERMINAL_SCREEN_PRIMARY;
        // SAFETY: the terminal is live; `DATA_ACTIVE_SCREEN` writes a `GhosttyTerminalScreen`.
        unsafe {
            ffi::ghostty_terminal_get(
                self.raw.ptr(),
                ffi::GHOSTTY_TERMINAL_DATA_ACTIVE_SCREEN,
                (&raw mut screen).cast(),
            )
        };
        screen == ffi::GHOSTTY_TERMINAL_SCREEN_ALTERNATE
    }

    /// Whether a program turned on mouse reporting (any tracking mode).
    #[must_use]
    pub fn mouse_tracking(&self) -> bool {
        self.get_bool(ffi::GHOSTTY_TERMINAL_DATA_MOUSE_TRACKING, false)
    }

    /// Whether the program wants the mouse with Shift held, as its last XTSHIFTESCAPE (`CSI > Ps s`) said; `None` when
    /// it did not say.
    #[must_use]
    pub fn mouse_shift_capture(&self) -> Option<bool> {
        let mut value = false;
        // SAFETY: the terminal is live; `DATA_MOUSE_SHIFT_CAPTURE` writes a `bool`.
        let result = unsafe {
            ffi::ghostty_terminal_get(
                self.raw.ptr(),
                ffi::GHOSTTY_TERMINAL_DATA_MOUSE_SHIFT_CAPTURE,
                (&raw mut value).cast(),
            )
        };
        Error::check(result).ok().map(|()| value)
    }

    /// Scroll the viewport.
    pub fn scroll_viewport(&mut self, scroll: Scroll) {
        let (tag, value) = match scroll {
            Scroll::Top => (
                ffi::GHOSTTY_TERMINAL_SCROLL_VIEWPORT_TOP,
                ffi::GhosttyTerminalScrollViewportValue { delta: 0 },
            ),
            Scroll::Bottom => (
                ffi::GHOSTTY_TERMINAL_SCROLL_VIEWPORT_BOTTOM,
                ffi::GhosttyTerminalScrollViewportValue { delta: 0 },
            ),
            Scroll::Rows(delta) => (
                ffi::GHOSTTY_TERMINAL_SCROLL_VIEWPORT_DELTA,
                ffi::GhosttyTerminalScrollViewportValue { delta },
            ),
            Scroll::Prompts(delta) => (
                ffi::GHOSTTY_TERMINAL_SCROLL_VIEWPORT_DELTA_PROMPT,
                ffi::GhosttyTerminalScrollViewportValue { delta_prompt: delta },
            ),
            Scroll::Row(row) => (
                ffi::GHOSTTY_TERMINAL_SCROLL_VIEWPORT_ROW,
                ffi::GhosttyTerminalScrollViewportValue { row },
            ),
        };
        let behavior = ffi::GhosttyTerminalScrollViewport { tag, value };
        // SAFETY: the terminal is live and `&mut self` serializes the call; the tag selects the union member set.
        crate::expect_success(unsafe { ffi::ghostty_terminal_scroll_viewport(self.raw.ptr(), behavior) });
    }

    /// Allow or forbid loading Kitty images from files, from temporary files under `temp_dir` (`None` forbids) and
    /// from shared memory; Ghostty allows all three, temporary files in the system's temporary directory.
    ///
    /// # Errors
    ///
    /// The library's result when an option is refused.
    pub fn set_kitty_image_media(
        &mut self,
        file: bool,
        temp_dir: Option<&str>,
        shared_memory: bool,
    ) -> Result<(), Error> {
        for (option, value) in [
            (ffi::GHOSTTY_TERMINAL_OPT_KITTY_IMAGE_MEDIUM_FILE, file),
            (ffi::GHOSTTY_TERMINAL_OPT_KITTY_IMAGE_MEDIUM_SHARED_MEM, shared_memory),
        ] {
            // SAFETY: the terminal is live; both options read a `bool` during the call.
            Error::check(unsafe { ffi::ghostty_terminal_set(self.raw.ptr(), option, (&raw const value).cast()) })?;
        }
        let dir = temp_dir.map(|dir| ffi::GhosttyString {
            ptr: dir.as_ptr(),
            len: dir.len(),
        });
        let value = dir
            .as_ref()
            .map_or(std::ptr::null(), |dir| std::ptr::from_ref(dir).cast());
        // SAFETY: the terminal is live; `MEDIUM_TEMP_FILE` copies the string during the call, null disables.
        Error::check(unsafe {
            ffi::ghostty_terminal_set(
                self.raw.ptr(),
                ffi::GHOSTTY_TERMINAL_OPT_KITTY_IMAGE_MEDIUM_TEMP_FILE,
                value,
            )
        })
    }

    /// Set the terminfo entry this terminal runs as (`TERM`, e.g. `xterm-ghostty`), the answer to an XTGETTCAP query
    /// for `TN`; `None` clears it, and a terminal without one leaves that query unanswered (the library's default).
    ///
    /// # Errors
    ///
    /// [`Error::InvalidValue`] for a name longer than 128 bytes.
    pub fn set_terminfo_name(&mut self, name: Option<&str>) -> Result<(), Error> {
        self.set_string(ffi::GHOSTTY_TERMINAL_OPT_TERMINFO_NAME, name)
    }

    /// Set the window title from the embedder's side: [`Effects::title_changed`] does not run.
    ///
    /// # Errors
    ///
    /// [`Error::OutOfMemory`], the title as it was.
    pub fn set_title(&mut self, title: &str) -> Result<(), Error> {
        self.set_string(ffi::GHOSTTY_TERMINAL_OPT_TITLE, Some(title))
    }

    /// Set the raw working directory from the embedder's side: [`Effects::pwd_changed`] does not run.
    ///
    /// # Errors
    ///
    /// [`Error::OutOfMemory`], the directory as it was.
    pub fn set_pwd(&mut self, pwd: &str) -> Result<(), Error> {
        self.set_string(ffi::GHOSTTY_TERMINAL_OPT_PWD, Some(pwd))
    }

    fn set_string(&mut self, option: ffi::GhosttyTerminalOption, text: Option<&str>) -> Result<(), Error> {
        let text = text.map(|text| ffi::GhosttyString {
            ptr: text.as_ptr(),
            len: text.len(),
        });
        let value = text
            .as_ref()
            .map_or(std::ptr::null(), |text| std::ptr::from_ref(text).cast());
        // SAFETY: the terminal is live and `&mut self` serializes the call; the options passed here take a
        // `GhosttyString`, copy it during the call, and null clears them.
        Error::check(unsafe { ffi::ghostty_terminal_set(self.raw.ptr(), option, value) })
    }

    /// Own a terminal the library created (a decoded snapshot), with no effects, and the decoder that still restores
    /// its `history`. The caller sealed the process-global hooks before the library created it, as [`Terminal::new`]
    /// does. Takes over `raw`, allocated in `memory` when it is given, and so is the decoder.
    pub(crate) fn from_raw(
        raw: ffi::GhosttyTerminal,
        history: Option<PendingHistory>,
        memory: Option<Bounded>,
    ) -> Result<Self, Error> {
        Ok(Self {
            // first, as on a drop: an error below frees the decoder before its memory
            history,
            raw: Handle::new(raw, ffi::ghostty_terminal_free)?,
            effects: None,
            grants: std::sync::Arc::default(),
            memory,
            blink: BlinkTracker::default(),
            configured_blink: None,
        })
    }

    /// The raw handle, for the wrapper's other types; it stays owned by `self`.
    pub(crate) fn as_raw(&mut self) -> ffi::GhosttyTerminal {
        self.raw.ptr()
    }

    /// The raw handle for a call that only reads the terminal (`&self` keeps mutating calls out meanwhile).
    pub(crate) fn raw_shared(&self) -> ffi::GhosttyTerminal {
        self.raw.ptr()
    }

    /// A `bool` datum, or `default` when the library has none.
    fn get_bool(&self, data: ffi::GhosttyTerminalData, default: bool) -> bool {
        let mut value = default;
        // SAFETY: the terminal is live; the keys passed here write a `bool`.
        unsafe { ffi::ghostty_terminal_get(self.raw.ptr(), data, (&raw mut value).cast()) };
        value
    }

    /// A `uint16_t` datum (`terminal.h` documents the output type of each key read through here).
    fn get_u16(&self, data: ffi::GhosttyTerminalData) -> u16 {
        let mut value: u16 = 0;
        // SAFETY: `self.raw` is a live terminal owned by `self`; every key passed here has `uint16_t *` as its output
        // type, so `value` is a valid, correctly sized out-pointer. The keys are always set, so the result is ignored
        // and a failure would leave the zero in place.
        unsafe { ffi::ghostty_terminal_get(self.raw.ptr(), data, (&raw mut value).cast()) };
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cleared(output: &[u8]) -> (Terminal, Option<&'static [u8]>) {
        let mut terminal = Terminal::new(20, 3).unwrap();
        terminal.vt_write(output);
        let input = terminal.clear_screen();
        (terminal, input)
    }

    #[test]
    fn a_clear_off_a_prompt_keeps_the_cursors_row_and_asks_the_program_nothing() {
        let (terminal, input) = cleared(b"1\r\n2\r\n3\r\n4\r\nlast");
        assert_eq!(input, Some(&b""[..]));
        assert_eq!((terminal.total_rows(), terminal.cursor()), (3, (4, 0)));
    }

    #[test]
    fn a_clear_at_a_prompt_leaves_no_row_and_asks_for_the_prompt_again() {
        let (terminal, input) = cleared(b"1\r\n2\r\n3\r\n4\r\n\x1b]133;A\x07$ \x1b]133;B\x07typed");
        assert_eq!(input, Some(&b"\x0c"[..]));
        assert_eq!((terminal.total_rows(), terminal.cursor()), (3, (0, 0)));
    }

    #[test]
    fn the_alternate_screen_is_not_cleared() {
        assert_eq!(cleared(b"1\r\n2\x1b[?1049hfull").1, None);
    }

    #[test]
    fn a_reset_behind_the_console_host_keeps_only_what_the_host_asked_for() {
        let cases: [(&[u8], [bool; 2]); 4] = [
            (b"", [false, false]),
            (b"\x1b[?1004h", [false, false]),
            (b"\x1b[?9001h", [true, false]),
            (b"\x1b[?9001h\x1b[?1004h", [true, true]),
        ];
        for (output, kept) in cases {
            let mut terminal = Terminal::new(20, 3).unwrap();
            terminal.vt_write(output);
            terminal.vt_write(b"\x1b[?1002htext");
            terminal.reset_behind_console_host().unwrap();
            let modes = [Mode::WIN32_INPUT, Mode::FOCUS_REPORT].map(|mode| terminal.mode(mode));
            assert_eq!(modes, kept, "{output:?}");
            assert!(!terminal.mode(Mode::dec(1002)), "{output:?}");
            assert_eq!(terminal.cursor(), (0, 0), "{output:?}");
        }
    }

    #[test]
    fn a_zero_dimension_is_refused() {
        assert_eq!(Terminal::new(0, 24).err(), Some(Error::InvalidValue));
        assert_eq!(Terminal::new(80, 0).err(), Some(Error::InvalidValue));
    }

    #[test]
    fn a_new_terminal_reports_its_size_and_a_home_cursor() {
        let terminal = Terminal::new(80, 24).unwrap();
        assert_eq!((terminal.cols(), terminal.rows()), (80, 24));
        assert_eq!(terminal.cursor(), (0, 0));
    }

    #[test]
    fn the_alternate_screen_is_reported() {
        let mut terminal = Terminal::new(80, 24).unwrap();
        assert!(!terminal.alternate_screen());
        terminal.vt_write(b"\x1b[?1049h");
        assert!(terminal.alternate_screen());
        terminal.vt_write(b"\x1b[?1049l");
        assert!(!terminal.alternate_screen());
    }

    #[test]
    fn the_programs_wish_for_shift_is_its_last_valid_request() {
        let mut terminal = Terminal::new(80, 24).unwrap();
        assert_eq!(terminal.mouse_shift_capture(), None);
        for (request, asked) in [
            (b"\x1b[>1s".as_slice(), Some(true)),
            (b"\x1b[>0s", Some(false)),
            (b"\x1b[>1s", Some(true)),
            (b"\x1b[>2s", Some(true)),
            (b"\x1b[>s", Some(false)),
            (b"\x1bc", None),
        ] {
            terminal.vt_write(request);
            assert_eq!(terminal.mouse_shift_capture(), asked, "{}", request.escape_ascii());
        }
    }

    #[test]
    fn writes_move_the_cursor_and_resize_changes_the_size() {
        let mut terminal = Terminal::new(80, 24).unwrap();
        terminal.vt_write(b"abc\r\nde");
        assert_eq!(terminal.cursor(), (2, 1));
        terminal.resize(100, 30, 8, 16).unwrap();
        assert_eq!((terminal.cols(), terminal.rows()), (100, 30));
        assert_eq!(terminal.resize(0, 30, 8, 16), Err(Error::InvalidValue));
    }

    /// The family emoji: man, ZWJ, woman, ZWJ, girl; one grapheme of width 2.
    const FAMILY: &[u8] = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}".as_bytes();

    #[test]
    fn a_prompt_scroll_stops_at_the_marked_rows() {
        let mut terminal = Terminal::new(10, 3).unwrap();
        for _ in 0..3 {
            terminal.vt_write(b"\x1b]133;A\x07$ \x1b]133;B\x07ls\x1b]133;C\x07\r\none\r\ntwo\r\n");
        }
        assert_eq!(terminal.viewport_top(), 7);
        for (delta, top) in [(-1, 6), (-2, 0), (1, 3)] {
            terminal.scroll_viewport(Scroll::Prompts(delta));
            assert_eq!(terminal.viewport_top(), top, "{delta} prompts");
        }
    }

    #[test]
    fn a_mode_default_holds_across_a_reset_and_a_plain_set_does_not() {
        let mut terminal = Terminal::new(80, 24).unwrap();
        assert!(
            !terminal.mode(Mode::GRAPHEME_CLUSTER),
            "the library's own default is off"
        );
        terminal.vt_write(FAMILY);
        assert_eq!(terminal.cursor(), (6, 0), "each codepoint counted: three wide emoji");

        terminal.set_mode(Mode::GRAPHEME_CLUSTER, true).unwrap();
        terminal.vt_write(b"\x1bc");
        assert!(!terminal.mode(Mode::GRAPHEME_CLUSTER), "a reset restores the default");

        terminal.set_mode_default(Mode::GRAPHEME_CLUSTER, true).unwrap();
        assert!(terminal.mode(Mode::GRAPHEME_CLUSTER), "the current value too");
        terminal.vt_write(b"\x1bc");
        assert!(
            terminal.mode(Mode::GRAPHEME_CLUSTER),
            "a reset keeps the configured default"
        );
        terminal.vt_write(FAMILY);
        assert_eq!(terminal.cursor(), (2, 0), "one cluster, two cells");
        // a program may still turn it off for itself
        terminal.vt_write(b"\x1b[?2027l");
        assert!(!terminal.mode(Mode::GRAPHEME_CLUSTER));
        // a mode mirroring other state has no configurable default
        assert_eq!(
            terminal.set_mode_default(Mode::dec(1049), true),
            Err(Error::InvalidValue)
        );
    }
}
