//! The library's process-global hooks (`sys.h`): a PNG decoder for Kitty graphics and a log sink.
//!
//! They are plain global variables in the library, read by every terminal on any thread, so `sys.h` asks for them to
//! be set once at startup, before any terminal uses them. The wrapper enforces that order: the first of [`install`]
//! and [`Terminal::new`](crate::Terminal::new) seals the hooks (a terminal created first seals the default ones, and a
//! later [`install`] changes nothing), and either waits while the other is sealing them. No native write of a hook can
//! therefore overlap a terminal's read of it. Code that wants the log calls [`install`] before its first terminal.
//!
//! The PNG decoder is a default hook, as it is in Ghostty's own `sys.zig`: a process that left it out would refuse the
//! pictures that the others place, and its cursor would stand in another row.

use std::ffi::c_void;
use std::sync::OnceLock;

use crate::png::Adam7;
use crate::{ffi, raw_slice};

/// Where a [`PngDecoder`] writes its image: a buffer in the memory of the terminal that asked, so an image too large
/// for that terminal ([`Terminal::bounded`](crate::Terminal::bounded)) fails before it is decoded. The buffer is
/// written only where pixels come, so a size that a program only claims costs nothing.
#[derive(Debug)]
pub struct PngOutput {
    allocator: *const ffi::GhosttyAllocator,
    image: Option<ffi::GhosttySysImage>,
    /// The bytes of `image` written so far, each once.
    written: usize,
    /// The rows still to come, when they do not come top to bottom.
    interlaced: Option<Adam7>,
}

impl PngOutput {
    pub(crate) fn new(allocator: *const ffi::GhosttyAllocator) -> Self {
        Self {
            allocator,
            image: None,
            written: 0,
            interlaced: None,
        }
    }

    /// Starts a `width` x `height` image, which [`Self::push`] fills; whether the terminal has room for it. A second
    /// call starts over.
    pub fn start(&mut self, width: u32, height: u32) -> bool {
        self.discard();
        // checked: a size that wraps would get a buffer that is too small for its image
        let Some(len) = u64::from(width)
            .checked_mul(u64::from(height))
            .and_then(|pixels| pixels.checked_mul(4))
            .and_then(|bytes| usize::try_from(bytes).ok())
            .filter(|len| (1..=isize::MAX.unsigned_abs()).contains(len))
        else {
            return false;
        };
        // SAFETY: the allocator the library passed for this image; a null result (over its limit) is a failure.
        let data = unsafe { ffi::ghostty_alloc(self.allocator, len) };
        if data.is_null() {
            return false;
        }
        self.image = Some(ffi::GhosttySysImage {
            width,
            height,
            data,
            data_len: len,
        });
        true
    }

    /// [`Self::start`] for an interlaced image: each [`Self::push`] is then one row of a pass, in the order of the PNG.
    pub(crate) fn start_interlaced(&mut self, width: u32, height: u32) -> bool {
        let started = self.start(width, height);
        // the size fits, or nothing started
        self.interlaced = started.then(|| Adam7::new(width as usize, height as usize));
        started
    }

    /// Gives only the size of an image with a side that the terminal refuses. It looks at the size before the pixels,
    /// so the program learns the reason and nothing is decoded.
    pub fn oversized(&mut self, width: u32, height: u32) -> bool {
        // the library takes no image without data
        if !(self.start(1, 1) && self.push(&[0; 4])) {
            return false;
        }
        if let Some(image) = &mut self.image {
            (image.width, image.height) = (width, height);
        }
        true
    }

    /// Adds the next pixels: 8-bit RGBA, rows top to bottom, no padding. Whether they fit the image started.
    pub fn push(&mut self, pixels: &[u8]) -> bool {
        let Some(image) = &self.image else {
            return false;
        };
        if let Some(rows) = &mut self.interlaced {
            let Some(row) = rows.next().filter(|row| row.len() * 4 == pixels.len()) else {
                return false;
            };
            for (index, pixel) in row.zip(pixels.as_chunks::<4>().0) {
                // SAFETY: each index is of a pixel of the image, whose buffer has 4 bytes for it.
                let place = unsafe { image.data.add(index * 4) };
                // SAFETY: as above, and the buffer is memory of its own.
                unsafe { std::ptr::copy_nonoverlapping(pixel.as_ptr(), place, 4) };
            }
            self.written += pixels.len();
            return true;
        }
        if pixels.len() > image.data_len - self.written {
            return false;
        }
        // SAFETY: at most `data_len` bytes are written, so this stays in the buffer.
        let end = unsafe { image.data.add(self.written) };
        // SAFETY: the buffer has room for them from there, and is memory of its own.
        unsafe { std::ptr::copy_nonoverlapping(pixels.as_ptr(), end, pixels.len()) };
        self.written += pixels.len();
        true
    }

    /// The pixels of the image; `None` when some are missing.
    #[cfg(test)]
    pub(crate) fn pixels(&self) -> Option<&[u8]> {
        let image = self.image.as_ref().filter(|image| image.data_len == self.written)?;
        // SAFETY: all of the buffer is written, and it is borrowed as long as `self` is.
        Some(unsafe { std::slice::from_raw_parts(image.data, image.data_len) })
    }

    /// The image, for the caller to free; `None` when pixels of it are missing.
    fn finish(mut self) -> Option<ffi::GhosttySysImage> {
        self.image.take_if(|image| image.data_len == self.written)
    }

    fn discard(&mut self) {
        self.written = 0;
        self.interlaced = None;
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

/// Decodes PNG bytes into a [`PngOutput`]; whether it did.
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

impl Default for Hooks {
    /// The PNG decoder of this crate, and no log.
    fn default() -> Self {
        Self {
            png: Some(crate::png::decode),
            log: None,
        }
    }
}

static HOOKS: OnceLock<Hooks> = OnceLock::new();

/// Install `hooks` for the whole process, once. Returns whether this call installed them (`false`: an earlier call
/// did, and its hooks stay, or a terminal was created first and sealed the default ones).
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

/// Seal the hooks before the first terminal exists: the default ones unless [`install`] ran first (waits while it
/// runs).
pub(crate) fn seal() {
    install(Hooks::default());
}

/// The installed hooks, if any (the default ones when a terminal sealed them first).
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
    let mut output = PngOutput::new(allocator);
    // a panic must not cross into the library: that aborts the process, and with a server all of its sessions
    let decoded = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| decode(png, &mut output)));
    if !decoded.unwrap_or(false) {
        return false;
    }
    // SAFETY: the library passes a valid, zeroed out-pointer for the call.
    let Some(out) = (unsafe { out.as_mut() }) else {
        return false;
    };
    let Some(image) = output.finish() else {
        return false;
    };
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
