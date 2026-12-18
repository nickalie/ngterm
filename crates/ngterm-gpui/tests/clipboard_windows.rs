//! GPUI's Windows clipboard while another program holds it (our `gpui-pre-windows` patch): a paste still reads the text
//! and a copy still lands. A window on another thread stands in for the other program: `OpenClipboard` refuses a caller
//! only while a window has the clipboard open.

#![cfg(windows)]

use std::sync::{Arc, Barrier};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use gpui_kit::ClipboardItem;
use windows_sys::Win32::System::DataExchange::{CloseClipboard, OpenClipboard};
use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, HWND_MESSAGE};

const HELD: Duration = Duration::from_millis(150);

/// Opens the clipboard on another thread, and returns while that thread holds it.
fn hold_clipboard() -> JoinHandle<()> {
    let held = Arc::new(Barrier::new(2));
    let holds = Arc::clone(&held);
    let holder = thread::spawn(move || {
        let (class, none) = (windows_sys::w!("STATIC"), std::ptr::null_mut());
        // SAFETY: a system class and a message-only parent; destroyed below by the same thread.
        let window = unsafe { CreateWindowExW(0, class, class, 0, 0, 0, 0, 0, HWND_MESSAGE, none, none, none) };
        assert!(!window.is_null(), "{}", std::io::Error::last_os_error());
        // SAFETY: this thread's window; closed below by the same thread.
        while unsafe { OpenClipboard(window) } == 0 {
            thread::sleep(Duration::from_millis(1));
        }
        holds.wait();
        thread::sleep(HELD);
        // SAFETY: this thread opened it.
        unsafe { CloseClipboard() };
        // SAFETY: this thread made it.
        unsafe { DestroyWindow(window) };
    });
    held.wait();
    holder
}

#[test]
fn a_copy_and_a_paste_wait_for_the_program_that_holds_the_clipboard() {
    let platform = gpui_kit::platform::current_platform(true);

    let holder = hold_clipboard();
    platform.write_to_clipboard(ClipboardItem::new_string("copied while held".to_owned()));
    holder.join().unwrap();

    let holder = hold_clipboard();
    let read = platform.read_from_clipboard().and_then(|item| item.text());
    holder.join().unwrap();
    assert_eq!(read.as_deref(), Some("copied while held"));
}
