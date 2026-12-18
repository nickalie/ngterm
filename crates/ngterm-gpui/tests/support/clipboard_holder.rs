//! Another program that holds the Windows clipboard for a moment, for the tests of the code that must wait for it. A
//! window on another thread stands in for that program: `OpenClipboard` refuses a caller only while a window has the
//! clipboard open.

use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows_sys::Win32::System::DataExchange::{CloseClipboard, OpenClipboard};
use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, HWND_MESSAGE};

const HELD: Duration = Duration::from_millis(150);
const DEADLINE: Duration = Duration::from_secs(5);

/// Opens the clipboard on another thread, and returns while that thread holds it.
pub fn hold_clipboard() -> JoinHandle<()> {
    let (holds, held) = mpsc::channel();
    let holder = thread::spawn(move || {
        let (class, none) = (windows_sys::w!("STATIC"), std::ptr::null_mut());
        // SAFETY: a system class and a message-only parent; destroyed below by the same thread.
        let window = unsafe { CreateWindowExW(0, class, class, 0, 0, 0, 0, 0, HWND_MESSAGE, none, none, none) };
        assert!(!window.is_null(), "{}", std::io::Error::last_os_error());
        let deadline = Instant::now() + DEADLINE;
        // SAFETY: this thread's window; closed below by the same thread.
        while unsafe { OpenClipboard(window) } == 0 {
            assert!(Instant::now() < deadline, "{}", std::io::Error::last_os_error());
            thread::sleep(Duration::from_millis(1));
        }
        assert!(holds.send(()).is_ok(), "the test stopped waiting for the hold");
        thread::sleep(HELD);
        // SAFETY: this thread opened it.
        unsafe { CloseClipboard() };
        // SAFETY: this thread made it.
        unsafe { DestroyWindow(window) };
    });
    if held.recv().is_ok() {
        return holder;
    }
    // The holder's deadline is the only one: its panic drops the sender, and the test fails with its OS error.
    match holder.join() {
        Err(panic) => std::panic::resume_unwind(panic),
        Ok(()) => unreachable!("the holder thread sends before it ends"),
    }
}
