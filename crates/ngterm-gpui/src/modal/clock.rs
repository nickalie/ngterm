//! When the user made the input that the app handles, where the system tells it.

pub(super) use system::{Time, input_is_after, now};

/// The time of a message on the clock of `now`. Its `stamp` has the low bits of that clock, which go round after 49
/// days, and can be some ms ahead of `now`.
#[cfg(any(windows, test))]
fn message_time(now: u64, stamp: u32) -> u64 {
    let [a, b, c, d, ..] = now.to_le_bytes();
    let age = u32::from_le_bytes([a, b, c, d]).wrapping_sub(stamp).cast_signed();
    now.saturating_add_signed(-i64::from(age))
}

#[cfg(all(windows, not(test)))]
mod system {
    use windows_sys::Win32::System::SystemInformation::GetTickCount64;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetMessageTime;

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
}

#[cfg(all(target_os = "macos", not(test)))]
mod system {
    use crate::macos::{ngterm_event_time, ngterm_uptime};

    pub type Time = f64;

    #[expect(clippy::unnecessary_wraps, reason = "not every system has a time")]
    pub fn now() -> Option<Time> {
        Some(ngterm_uptime())
    }

    pub fn input_is_after(time: Time) -> bool {
        ngterm_event_time() > time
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
}

/// No time, until a test sets one.
#[cfg(test)]
pub(crate) mod system {
    use std::cell::Cell;

    pub type Time = u64;

    thread_local! {
        pub(crate) static NOW: Cell<Option<Time>> = const { Cell::new(None) };
        pub(crate) static INPUT: Cell<Time> = const { Cell::new(0) };
    }

    pub fn now() -> Option<Time> {
        NOW.get()
    }

    pub fn input_is_after(time: Time) -> bool {
        INPUT.get() > time
    }
}

#[cfg(test)]
#[test]
fn a_message_has_its_time_after_the_stamp_went_round() {
    let round = 1 << 32;
    assert_eq!(message_time(round + 5, u32::MAX), round - 1);
    assert_eq!(message_time(3 * round + 5, 5), 3 * round + 5);
    assert_eq!(message_time(round - 1, 2), round + 2, "a stamp ahead of the clock");
}
