//! The library's process-global hooks (`sys.h`): a PNG decoder for Kitty graphics and a log sink.
//!
//! They are plain global variables in the library, read by every terminal on any thread, so `sys.h` asks for them to
//! be set once at startup, before any terminal uses them. The wrapper enforces that order: the first of [`install`]
//! and [`Terminal::new`](crate::Terminal::new) seals the hooks (a terminal created first seals them empty, and a later
//! [`install`] changes nothing), and either waits while the other is sealing them. No native write of a hook can
//! therefore overlap a terminal's read of it. Code that wants the hooks calls [`install`] before its first terminal.

use std::ffi::c_void;
use std::sync::OnceLock;

use crate::{ffi, raw_slice};

/// Where a [`PngDecoder`] writes its image: a buffer in the memory of the terminal that asked, so an image too large
/// for that terminal ([`Terminal::bounded`](crate::Terminal::bounded)) fails before it is decoded.
#[derive(Debug)]
pub struct PngOutput {
    allocator: *const ffi::GhosttyAllocator,
    image: Option<ffi::GhosttySysImage>,
}

impl PngOutput {
    /// The pixels of a `width` x `height` image to fill, zeroed: 8-bit RGBA, rows top to bottom, no padding
    /// (`width * height * 4` bytes). `None` when the terminal has no room for it. A second call starts over.
    pub fn image(&mut self, width: u32, height: u32) -> Option<&mut [u8]> {
        self.discard();
        // checked: a panic here would abort the process
        let len = u64::from(width)
            .checked_mul(u64::from(height))
            .and_then(|pixels| pixels.checked_mul(4))
            .and_then(|bytes| usize::try_from(bytes).ok())
            .filter(|len| (1..=isize::MAX.unsigned_abs()).contains(len))?;
        // SAFETY: the allocator the library passed for this image; a null result (over its limit) is a failure.
        let data = unsafe { ffi::ghostty_alloc(self.allocator, len) };
        if data.is_null() {
            return None;
        }
        // SAFETY: `data` holds `len` writable bytes just allocated.
        unsafe { data.write_bytes(0, len) };
        self.image = Some(ffi::GhosttySysImage {
            width,
            height,
            data,
            data_len: len,
        });
        // SAFETY: `len` initialized bytes that `self` owns, borrowed for as long as `self` is.
        Some(unsafe { std::slice::from_raw_parts_mut(data, len) })
    }

    fn discard(&mut self) {
        if let Some(image) = self.image.take() {
            // SAFETY: the buffer came from this allocator with this length and was never handed over.
            unsafe { ffi::ghostty_free(self.allocator, image.data, image.data_len) };
        }
    }
}

impl Drop for PngOutput {
    fn drop(&mut self) {
        self.discard();
    }
}

/// The severity of a library log message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Error,
    Warning,
    Info,
    Debug,
}

/// Decodes PNG bytes into [`PngOutput::image`]; whether it did.
pub type PngDecoder = fn(&[u8], &mut PngOutput) -> bool;

/// Receives `(level, scope, message)`, from any thread.
pub type LogSink = fn(LogLevel, &str, &str);

/// The hooks to install. `png` decodes PNG bytes; `log` receives `(level, scope, message)` from
/// any thread.
#[derive(Debug, Clone, Copy)]
pub struct Hooks {
    pub png: Option<PngDecoder>,
    pub log: Option<LogSink>,
}

static HOOKS: OnceLock<Hooks> = OnceLock::new();

/// Install `hooks` for the whole process, once. Returns whether this call installed them (`false`: an earlier call
/// did, and its hooks stay, or a terminal was created first and sealed them empty).
pub fn install(hooks: Hooks) -> bool {
    let mut installed = false;
    HOOKS.get_or_init(|| {
        if hooks.png.is_some() {
            // SAFETY: the option takes the decode function pointer itself; the trampoline reads `HOOKS`, which is set
            // when this initializer returns and before any terminal can use it (callers install first).
            unsafe { ffi::ghostty_sys_set(ffi::GHOSTTY_SYS_OPT_DECODE_PNG, decode_png as *const c_void) };
        }
        if hooks.log.is_some() {
            // SAFETY: as above, for the log function.
            unsafe { ffi::ghostty_sys_set(ffi::GHOSTTY_SYS_OPT_LOG, log as *const c_void) };
        }
        installed = true;
        hooks
    });
    installed
}

/// Seal the hooks before the first terminal exists: empty unless [`install`] ran first (waits while it runs).
pub(crate) fn seal() {
    HOOKS.get_or_init(|| Hooks { png: None, log: None });
}

/// The installed hooks, if any (empty ones when a terminal sealed them first).
#[must_use]
pub fn installed() -> Option<Hooks> {
    HOOKS.get().copied()
}

unsafe extern "C" fn decode_png(
    _userdata: *mut c_void,
    allocator: *const ffi::GhosttyAllocator,
    data: *const u8,
    data_len: usize,
    out: *mut ffi::GhosttySysImage,
) -> bool {
    let Some(decode) = HOOKS.get().and_then(|hooks| hooks.png) else {
        return false;
    };
    // SAFETY: the library passes `data_len` readable bytes for the call.
    let png = unsafe { raw_slice(data, data_len) };
    let mut output = PngOutput { allocator, image: None };
    if !decode(png, &mut output) {
        return false;
    }
    // SAFETY: the library passes a valid, zeroed out-pointer for the call.
    let (Some(image), Some(out)) = (output.image, unsafe { out.as_mut() }) else {
        return false;
    };
    // handed over: the library frees it
    output.image = None;
    *out = image;
    true
}

unsafe extern "C" fn log(
    _userdata: *mut c_void,
    level: ffi::GhosttySysLogLevel,
    scope: *const u8,
    scope_len: usize,
    message: *const u8,
    message_len: usize,
) {
    let Some(sink) = HOOKS.get().and_then(|hooks| hooks.log) else {
        return;
    };
    let level = match level {
        ffi::GHOSTTY_SYS_LOG_LEVEL_ERROR => LogLevel::Error,
        ffi::GHOSTTY_SYS_LOG_LEVEL_WARNING => LogLevel::Warning,
        ffi::GHOSTTY_SYS_LOG_LEVEL_INFO => LogLevel::Info,
        _ => LogLevel::Debug,
    };
    // SAFETY: the library passes `scope_len` readable bytes for the call.
    let scope = String::from_utf8_lossy(unsafe { raw_slice(scope, scope_len) });
    // SAFETY: as above, for the message.
    let message = String::from_utf8_lossy(unsafe { raw_slice(message, message_len) });
    sink(level, &scope, &message);
}

#[cfg(test)]
#[path = "sys_tests.rs"]
mod tests;
