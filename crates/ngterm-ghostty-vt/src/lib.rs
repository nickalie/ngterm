//! Safe wrapper over libghostty-vt's official C API (`ngterm-ghostty-vt-sys`, Ghostty's `ghostty/vt.h`).
//!
//! - [`Terminal`]: one VT (parser, screen and scrollback), fed with [`Terminal::vt_write`] and resized with
//!   [`Terminal::resize`].
//! - [`RenderState`]: the capture a renderer draws from, updated from a terminal in one call or in two phases, read
//!   row by row through [`RenderState::rows`], with resolved image rectangles through [`RenderState::images`].
//!
//! - [`Effects`]: the callbacks a terminal runs synchronously inside [`Terminal::vt_write`] (replies to the PTY,
//!   title, pwd, bell, notifications, progress, program status, clipboard, synchronized output), installed with
//!   [`Terminal::set_effects`].
//! - [`sys`]: the process-global hooks (PNG decoder, log); the decoder needs no installation.
//! - Input: [`KeyEncoder`] and [`MouseEncoder`] turn key and pointer events into what the program asked for
//!   (legacy, Kitty keyboard protocol, the mouse tracking modes), [`encode_focus`] the focus reports,
//!   [`Terminal::paste`] frames a paste (bracketed or not, unsafe text refused until confirmed).
//! - Selection and read-back: [`Point`]s, the terminal's [`Selection`] (cell ranges, word, line, everything) and
//!   [`Terminal::format`], which reads a region or the selection back as text ([`Terminal::format_copy`] as Ghostty
//!   copies it: with its colors resolved and a [`CodepointMap`] applied).
//! - [`Terminal::active_row`]: a row of the active area cell by cell ([`GridRow`]), whatever the viewport shows.
//! - [`SelectionGesture`]: Ghostty's pointer selection state machine (click counts, drags, autoscroll).
//! - [`Search`]: scrollback search, its terminal-touching calls serialized with the terminal, its ticks free of it.
//! - [`KittyGraphics`]: stored Kitty image pixels and storage metadata; drawing uses [`RenderState::images`].
//! - Copying a terminal: [`Terminal::continuation`] (the unfinished VT input, replayed with
//!   [`Terminal::replay_continuation`]), [`FormatExtras`] (the state VT read-back carries) and the binary snapshot
//!   codec ([`Terminal::encode_snapshot`], [`Terminal::decode_snapshot`], [`Terminal::restore_snapshot`]).
//! - [`Scanner`]: finds clipboard reads in a VT stream before the terminal parses them, so their synchronous callback
//!   can be answered without waiting inside [`Terminal::vt_write`], and the ends of Kitty graphics commands.
//! - [`PromptTracker`]: how a shell prompt takes a click, read from the stream because the C API does not give it, and
//!   [`Terminal::prompt_row`], the marks and input cells of a row.
//!
//! Every handle is `Send` and not `Sync`: the library creates no threads and keeps no thread-local state, and asks
//! callers to serialize access to a terminal from any thread (`render.h`, `terminal.h`). A handle may move to another
//! thread; sharing one takes a lock around it. The rest of the API (encoders, selection, formatter, search, kitty
//! graphics) follows the same rule: a call that reads or writes the terminal takes it, and nothing the library lends
//! outlives the borrow it was read under.
//!
//! ```
//! fn moved<T: Send>() {}
//! moved::<ngterm_ghostty_vt::Terminal>();
//! moved::<ngterm_ghostty_vt::RenderState>();
//! ```
//!
//! ```compile_fail,E0277
//! fn shared<T: Sync>() {}
//! shared::<ngterm_ghostty_vt::Terminal>();
//! ```
//!
//! ```compile_fail,E0277
//! fn shared<T: Sync>() {}
//! shared::<ngterm_ghostty_vt::RenderState>();
//! ```
//!
//! ```
//! fn moved<T: Send>() {}
//! moved::<ngterm_ghostty_vt::KeyEncoder>();
//! moved::<ngterm_ghostty_vt::MouseEncoder>();
//! moved::<ngterm_ghostty_vt::Search>();
//! ```
//!
//! ```compile_fail,E0277
//! fn shared<T: Sync>() {}
//! shared::<ngterm_ghostty_vt::Search>();
//! ```

mod cell;
mod continuation;
mod copy;
mod effects;
mod format;
mod gesture;
mod grid;
mod key;
mod kitty;
mod memory;
mod mouse;
mod paste;
mod png;
mod render;
mod render_images;
mod scan;
mod search;
mod selection;
mod shape;
mod snapshot;
pub mod sys;
mod terminal;
mod write;

pub use cell::{CellRef, CellWidth, Cells, Style, StyleColor, StyleFlags, Underline};
pub use continuation::Continuation;
pub use copy::{CodepointMap, CopyOptions, Replacement};
pub use effects::{
    ClipboardContent, ClipboardData, ClipboardLocation, ClipboardOrigin, ClipboardReadReply, ClipboardReadRequest,
    ClipboardWriteRequest, ClipboardWriteResult, ColorScheme, CommandMark, DeviceAttributes, Effects, HeldTerminal,
    ProgramStatus, ProgramStatusKind, ProgramStatusState, ProgressReport, ProgressState, SizeReport,
};
pub use format::{Format, FormatExtras, FormatOptions, Region};
pub use gesture::{
    Autoscroll, GestureBehavior, GestureDrag, GestureGeometry, GestureInput, GesturePress, GestureState, GestureTick,
    SelectionGesture,
};
pub use grid::{GridCell, GridRow, PromptCell, PromptRow, RowMark};
pub use key::{Key, KeyAction, KeyEncoder, KeyEvent, KeyMods, KeyOptions, Win32Key, encodable_text, encode_focus};
pub use kitty::{
    KittyFormat, KittyGraphics, KittyImage, KittyLayer, KittyOrigin, KittyPlacement, KittyRenderInfo, PixelRect,
};
pub use memory::{Allocated, MAX_IMAGE_BLOCKS, MAX_IMAGE_PLACEMENTS, SESSION_IMAGE_STORAGE, WRITE_SLICE};
pub use mouse::{MouseAction, MouseButton, MouseEncoder, MouseEvent, MouseGeometry};
pub use paste::{PasteOutcome, PasteSource, paste_is_safe};
pub use render::{
    CursorPosition, CursorStyle, Dirty, PendingUpdate, RenderColors, RenderCursor, RenderState, RowId, RowRef, Rows,
};
pub use render_images::{RenderImage, RenderImages};
pub use scan::blink::{BlinkTracker, ProgramBlink};
pub use scan::prompt::{PromptClick, PromptTracker};
pub use scan::{ClipboardReadDetails, KittyUpload, ReadCandidate, ReadScope, Scanner, kitty_key};
pub use search::{Match, Search, SearchDirection, SearchResults, SearchStatus};
pub use selection::{Point, PointTag, Selection, SelectionAdjust};
pub use shape::{Mode, MouseShape, ScrollbackLimits, TerminalColors};
pub use snapshot::{
    HistoryPage, SnapshotHistory, SnapshotImage, SnapshotImageStorage, SnapshotImages, SnapshotOptions, SnapshotStep,
};
pub use terminal::{KITTY_DELETE_ALL, Scroll, Terminal};
pub use write::{Boundaries, StringEnd, StringIntroducer, StringKind, WriteStop};

use std::ptr::NonNull;

use ngterm_ghostty_vt_sys as ffi;

/// A 24-bit color.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    #[must_use]
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }
}

impl From<ffi::GhosttyColorRgb> for Rgb {
    fn from(color: ffi::GhosttyColorRgb) -> Self {
        Self::new(color.r, color.g, color.b)
    }
}

/// The pin the library was built from (`LIBGHOSTTY_VT_REV` and a digest of its patches): two processes encode and
/// decode each other's binary snapshots ([`Terminal::encode_snapshot`]) only when their pins are equal, since the
/// format promises no compatibility across revisions. [`version`] cannot tell revisions apart.
pub const PIN: &str = ffi::PIN;

/// The library's version string (e.g. `1.2.3` or `1.2.3-dev+abcdef`).
#[must_use]
pub fn version() -> String {
    let mut value = ffi::GhosttyString {
        ptr: std::ptr::null(),
        len: 0,
    };
    // SAFETY: `VERSION_STRING` writes a `GhosttyString` pointing at static library data; on failure it stays empty.
    unsafe { ffi::ghostty_build_info(ffi::GHOSTTY_BUILD_INFO_VERSION_STRING, (&raw mut value).cast()) };
    // SAFETY: the string is static in the library.
    String::from_utf8_lossy(unsafe { string_bytes(value) }).into_owned()
}

/// The bytes a library string points at, borrowed for as long as the library keeps them (a callback's duration, or
/// until the next mutating call on the owner).
///
/// # Safety
///
/// `string.ptr` must be valid for `string.len` bytes of reads for `'a`, or `string.len` must be zero.
unsafe fn string_bytes<'a>(string: ffi::GhosttyString) -> &'a [u8] {
    if string.ptr.is_null() || string.len == 0 {
        return &[];
    }
    // SAFETY: non-null, and the caller guarantees `len` readable bytes for `'a`.
    unsafe { std::slice::from_raw_parts(string.ptr, string.len) }
}

/// A library string that borrows `bytes`: valid for as long as they are.
fn library_string(bytes: &[u8]) -> ffi::GhosttyString {
    ffi::GhosttyString {
        ptr: bytes.as_ptr(),
        len: bytes.len(),
    }
}

/// A slice of `len` values at `ptr`, empty for a null pointer or a zero length.
///
/// # Safety
///
/// `ptr` must be valid for `len` reads of `T` for `'a`, or `len` must be zero or `ptr` null.
unsafe fn raw_slice<'a, T>(ptr: *const T, len: usize) -> &'a [T] {
    if ptr.is_null() || len == 0 {
        return &[];
    }
    // SAFETY: non-null, and the caller guarantees `len` readable values for `'a`.
    unsafe { std::slice::from_raw_parts(ptr, len) }
}

/// A libghostty-vt call that returned a `GhosttyResult` other than `GHOSTTY_SUCCESS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// `GHOSTTY_OUT_OF_MEMORY`: an allocation failed.
    OutOfMemory,
    /// `GHOSTTY_INVALID_VALUE`: an argument was out of range (a zero size, a null handle).
    InvalidValue,
    /// `GHOSTTY_OUT_OF_SPACE`: a caller buffer was too small.
    OutOfSpace,
    /// `GHOSTTY_NO_VALUE`: the requested value is unset.
    NoValue,
    /// `GHOSTTY_IO_ERROR`: reading or writing external I/O failed.
    Io,
    /// `GHOSTTY_LIMIT_EXCEEDED`: encoded input exceeded a configured limit.
    LimitExceeded,
    /// `GHOSTTY_REJECTED`: a safety check refused the operation.
    Rejected,
    /// `GHOSTTY_UNSUPPORTED`: the library does not know the option or key, or was built without the feature.
    Unsupported,
    /// A result code this binding does not know (a newer library).
    Unknown(i32),
}

impl Error {
    /// `Ok` for `GHOSTTY_SUCCESS`, the matching error otherwise.
    pub(crate) fn check(result: ffi::GhosttyResult) -> Result<(), Self> {
        match result {
            ffi::GHOSTTY_SUCCESS => Ok(()),
            ffi::GHOSTTY_OUT_OF_MEMORY => Err(Self::OutOfMemory),
            ffi::GHOSTTY_INVALID_VALUE => Err(Self::InvalidValue),
            ffi::GHOSTTY_OUT_OF_SPACE => Err(Self::OutOfSpace),
            ffi::GHOSTTY_NO_VALUE => Err(Self::NoValue),
            ffi::GHOSTTY_IO_ERROR => Err(Self::Io),
            ffi::GHOSTTY_LIMIT_EXCEEDED => Err(Self::LimitExceeded),
            ffi::GHOSTTY_REJECTED => Err(Self::Rejected),
            ffi::GHOSTTY_UNSUPPORTED => Err(Self::Unsupported),
            other => Err(Self::Unknown(other)),
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::OutOfMemory => f.write_str("libghostty-vt ran out of memory"),
            Self::InvalidValue => f.write_str("libghostty-vt refused an invalid value"),
            Self::OutOfSpace => f.write_str("a buffer for libghostty-vt was too small"),
            Self::NoValue => f.write_str("libghostty-vt has no value for the request"),
            Self::Io => f.write_str("libghostty-vt failed on external I/O"),
            Self::LimitExceeded => f.write_str("input for libghostty-vt exceeded a configured limit"),
            Self::Rejected => f.write_str("libghostty-vt rejected the operation on a safety check"),
            Self::Unsupported => f.write_str("libghostty-vt does not support the request"),
            Self::Unknown(code) => write!(f, "libghostty-vt failed with unknown result {code}"),
        }
    }
}

impl std::error::Error for Error {}

/// For a call that fails only on a null handle or a value outside its enum, which the wrapper never passes.
fn expect_success(result: ffi::GhosttyResult) {
    debug_assert_eq!(Error::check(result), Ok(()));
}

/// A library-allocated object owned by one wrapper value and released with its `*_free` function on drop.
///
/// Not `Send` or `Sync` by itself (it holds a raw pointer); each public type that owns handles states why it may
/// move between threads.
struct Handle<T> {
    raw: NonNull<T>,
    free: unsafe extern "C" fn(*mut T),
}

impl<T> Handle<T> {
    /// Take ownership of what a `*_new` call wrote, or [`Error::OutOfMemory`] for a null pointer.
    fn new(raw: *mut T, free: unsafe extern "C" fn(*mut T)) -> Result<Self, Error> {
        NonNull::new(raw)
            .map(|raw| Self { raw, free })
            .ok_or(Error::OutOfMemory)
    }

    fn ptr(&self) -> *mut T {
        self.raw.as_ptr()
    }

    fn non_null(&self) -> NonNull<T> {
        self.raw
    }
}

impl<T> std::fmt::Debug for Handle<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Handle").field(&self.raw).finish()
    }
}

impl<T> Drop for Handle<T> {
    fn drop(&mut self) {
        // SAFETY: `raw` came from the `*_new` call whose matching `*_free` is `free`, is owned by this handle alone
        // (nothing copies it out past the owner's borrows) and is never used after this.
        unsafe { (self.free)(self.raw.as_ptr()) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn success_is_ok_and_every_known_code_maps_to_its_error() {
        assert_eq!(Error::check(ffi::GHOSTTY_SUCCESS), Ok(()));
        for (code, error) in [
            (ffi::GHOSTTY_OUT_OF_MEMORY, Error::OutOfMemory),
            (ffi::GHOSTTY_INVALID_VALUE, Error::InvalidValue),
            (ffi::GHOSTTY_OUT_OF_SPACE, Error::OutOfSpace),
            (ffi::GHOSTTY_NO_VALUE, Error::NoValue),
            (ffi::GHOSTTY_IO_ERROR, Error::Io),
            (ffi::GHOSTTY_LIMIT_EXCEEDED, Error::LimitExceeded),
            (ffi::GHOSTTY_REJECTED, Error::Rejected),
            (ffi::GHOSTTY_UNSUPPORTED, Error::Unsupported),
        ] {
            assert_eq!(Error::check(code), Err(error));
        }
    }

    #[test]
    fn an_option_the_library_does_not_know_is_unsupported() {
        let mut terminal = Terminal::new(2, 1).unwrap();
        // SAFETY: the terminal is live; the library reads no value for an option it does not know.
        let result = unsafe {
            ffi::ghostty_terminal_set(terminal.as_raw(), ffi::GHOSTTY_TERMINAL_OPT_MAX_VALUE, std::ptr::null())
        };
        assert_eq!(Error::check(result), Err(Error::Unsupported));
    }

    #[test]
    fn an_unknown_code_is_kept() {
        assert_eq!(Error::check(-99), Err(Error::Unknown(-99)));
        assert_eq!(
            Error::Unknown(-99).to_string(),
            "libghostty-vt failed with unknown result -99"
        );
    }

    #[test]
    fn errors_describe_each_library_failure() {
        for (error, message) in [
            (Error::OutOfMemory, "libghostty-vt ran out of memory"),
            (Error::InvalidValue, "libghostty-vt refused an invalid value"),
            (Error::OutOfSpace, "a buffer for libghostty-vt was too small"),
            (Error::NoValue, "libghostty-vt has no value for the request"),
            (Error::Io, "libghostty-vt failed on external I/O"),
            (
                Error::LimitExceeded,
                "input for libghostty-vt exceeded a configured limit",
            ),
            (
                Error::Rejected,
                "libghostty-vt rejected the operation on a safety check",
            ),
            (Error::Unsupported, "libghostty-vt does not support the request"),
        ] {
            assert_eq!(error.to_string(), message);
            assert!(std::error::Error::source(&error).is_none());
        }
    }

    #[test]
    fn the_library_reports_a_version() {
        let version = version();
        assert!(!version.is_empty());
        assert!(version.starts_with(|c: char| c.is_ascii_digit()), "{version}");
    }

    #[test]
    fn a_null_owned_handle_is_an_allocation_failure() {
        assert_eq!(
            Handle::new(std::ptr::null_mut(), ffi::ghostty_terminal_free).unwrap_err(),
            Error::OutOfMemory
        );
        let terminal = Terminal::new(2, 1).unwrap();
        assert!(format!("{terminal:?}").contains("Handle("));
    }
}

#[cfg(test)]
mod clipboard_tests;

mod clipboard;
pub use clipboard::{ClipboardDirection, ClipboardGrants, DeferredClipboardWrites, PendingClipboardWrite};
