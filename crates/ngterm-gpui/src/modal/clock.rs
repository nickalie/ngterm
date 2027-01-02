//! When the user made the input that the app handles, where the system tells it.

pub(super) use system::{Time, input_is_after, now, older_input_waits};

/// The time of a message on the clock of `now`. Its `stamp` has the low bits of that clock, which go round after 49
/// days. It is not ahead of `now`, and one that is counts as old.
#[cfg(any(windows, test))]
fn message_time(now: u64, stamp: u32) -> u64 {
    let [a, b, c, d, ..] = now.to_le_bytes();
    let age = u32::from_le_bytes([a, b, c, d]).wrapping_sub(stamp);
    now.saturating_sub(u64::from(age))
}

#[cfg(all(windows, not(test)))]
mod system {
    use windows_sys::Win32::System::SystemInformation::GetTickCount64;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetMessageTime, MSG, PM_NOREMOVE, PeekMessageW, WM_IME_KEYLAST, WM_KEYDOWN, WM_KEYFIRST, WM_KEYUP,
        WM_SYSKEYDOWN, WM_SYSKEYUP,
    };

    pub type Time = u64;

    fn ticks() -> Time {
        // SAFETY: a plain call with no argument.
        unsafe { GetTickCount64() }
    }

    #[expect(clippy::unnecessary_wraps, reason = "not every system has a time")]
    pub fn now() -> Option<Time> {
        Some(ticks())
    }

    /// The input is the last message that the loop took.
    pub fn input_is_after(time: Time) -> bool {
        // SAFETY: a plain call with no argument.
        let stamp = unsafe { GetMessageTime() }.cast_unsigned();
        super::message_time(ticks(), stamp) > time
    }

    /// Whether a key waits that the user did not make after `time`. Text that waits comes from a key that the app
    /// handled before, whatever its stamp says.
    pub fn older_input_waits(time: Time) -> bool {
        let mut message = MSG::default();
        // SAFETY: a live message to fill, for each window of this thread.
        let waits = unsafe {
            PeekMessageW(
                &raw mut message,
                std::ptr::null_mut(),
                WM_KEYFIRST,
                WM_IME_KEYLAST,
                PM_NOREMOVE,
            )
        } != 0;
        let is_key = matches!(message.message, WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP);
        waits && !(is_key && super::message_time(ticks(), message.time) > time)
    }
}

#[cfg(all(target_os = "macos", not(test)))]
mod system {
    use crate::macos::{ngterm_event_time, ngterm_uptime, ngterm_waiting_key_time};

    pub type Time = f64;

    #[expect(clippy::unnecessary_wraps, reason = "not every system has a time")]
    pub fn now() -> Option<Time> {
        Some(ngterm_uptime())
    }

    pub fn input_is_after(time: Time) -> bool {
        ngterm_event_time() > time
    }

    /// Whether a key waits that the user did not make after `time`.
    pub fn older_input_waits(time: Time) -> bool {
        ngterm_waiting_key_time() <= time
    }
}

/// No input has a time.
#[cfg(all(not(any(windows, target_os = "macos")), not(test)))]
mod system {
    pub type Time = std::convert::Infallible;

    pub fn now() -> Option<Time> {
        None
    }

    pub fn input_is_after(time: Time) -> bool {
        match time {}
    }

    pub fn older_input_waits(time: Time) -> bool {
        match time {}
    }
}

/// No time, until a test sets one.
#[cfg(test)]
pub(crate) mod system {
    use std::cell::Cell;

    pub type Time = u64;

    thread_local! {
        pub(crate) static NOW: Cell<Option<Time>> = const { Cell::new(None) };
        pub(crate) static INPUT: Cell<Time> = const { Cell::new(0) };
        /// The time of the first key that waits.
        pub(crate) static WAITING: Cell<Option<Time>> = const { Cell::new(None) };
    }

    pub fn now() -> Option<Time> {
        NOW.get()
    }

    pub fn input_is_after(time: Time) -> bool {
        INPUT.get() > time
    }

    pub fn older_input_waits(time: Time) -> bool {
        WAITING.get().is_some_and(|key| key <= time)
    }
}

#[cfg(test)]
#[test]
fn a_message_has_its_time_after_the_stamp_went_round() {
    let round = 1 << 32;
    assert_eq!(message_time(round + 5, u32::MAX), round - 1);
    assert_eq!(message_time(3 * round + 5, 5), 3 * round + 5);
    assert_eq!(message_time(round + 5, 6), 6, "a stamp ahead of the clock is old");
}
