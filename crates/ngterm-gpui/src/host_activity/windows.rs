//! Windows's readings: the console display's state from the app's hidden window, the lock of the session from the session
//! manager, and the last input of the session.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use ngterm_host::HostActivity;
use windows_sys::Win32::System::RemoteDesktop::{
    WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTS_SESSIONSTATE_LOCK, WTSFreeMemory, WTSINFOEXW,
    WTSQuerySessionInformationW, WTSSessionInfoEx,
};
use windows_sys::Win32::System::SystemInformation::GetTickCount;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};

use super::Polled;
use crate::system_window::{self, Power};

static DISPLAY_ASLEEP: AtomicBool = AtomicBool::new(false);

/// The source, its display state followed from now on.
#[must_use]
pub fn source() -> Polled {
    let followed = system_window::on_power(|event| {
        if let Power::Display(state) = event {
            DISPLAY_ASLEEP.store(state == 0, Ordering::Relaxed);
        }
    });
    if let Err(error) = followed {
        tracing::warn!(%error, "activity: the display's state is not followed; it reads as on");
    }
    Polled::new(read)
}

fn read() -> HostActivity {
    HostActivity {
        display_asleep: DISPLAY_ASLEEP.load(Ordering::Relaxed),
        locked: locked(),
        idle: idle(),
    }
}

fn locked() -> bool {
    let mut buffer: windows_sys::core::PWSTR = std::ptr::null_mut();
    let mut size = 0;
    // SAFETY: the current session of this machine, and two out values alive for the call.
    let answered = unsafe {
        WTSQuerySessionInformationW(
            WTS_CURRENT_SERVER_HANDLE,
            WTS_CURRENT_SESSION,
            WTSSessionInfoEx,
            &raw mut buffer,
            &raw mut size,
        )
    };
    if answered == 0 || buffer.is_null() {
        return false;
    }
    let whole = usize::try_from(size).is_ok_and(|size| size >= size_of::<WTSINFOEXW>());
    let locked = whole && {
        // SAFETY: Windows gave a buffer of at least this size, which holds a `WTSINFOEXW` for this information class.
        let info = unsafe { buffer.cast::<WTSINFOEXW>().read_unaligned() };
        // SAFETY: level 1 is the union's only member.
        info.Level == 1 && is_lock(unsafe { info.Data.WTSInfoExLevel1 }.SessionFlags)
    };
    // SAFETY: the buffer Windows allocated above, released one time.
    unsafe { WTSFreeMemory(buffer.cast()) };
    locked
}

fn is_lock(flags: i32) -> bool {
    flags.cast_unsigned() == WTS_SESSIONSTATE_LOCK
}

fn idle() -> Option<Duration> {
    let mut last = LASTINPUTINFO {
        cbSize: u32::try_from(size_of::<LASTINPUTINFO>()).ok()?,
        dwTime: 0,
    };
    // SAFETY: an out structure with its size set, alive for the call.
    let answered = unsafe { GetLastInputInfo(&raw mut last) };
    // SAFETY: no arguments.
    let now = unsafe { GetTickCount() };
    (answered != 0).then(|| since(last.dwTime, now))
}

/// The time from tick `last` to tick `now`: the count starts again at zero each 49.7 days.
fn since(last: u32, now: u32) -> Duration {
    Duration::from_millis(u64::from(now.wrapping_sub(last)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_idle_time_holds_across_the_ticks_restart() {
        assert_eq!(since(1_000, 3_500), Duration::from_millis(2_500));
        assert_eq!(since(u32::MAX - 99, 400), Duration::from_millis(500));
    }

    #[test]
    fn only_the_lock_flag_is_a_lock() {
        assert!(is_lock(0));
        assert!(!is_lock(1), "unlocked");
        assert!(!is_lock(-1), "unknown");
    }

    #[test]
    fn the_system_answers_a_reading() {
        let activity = read();
        assert!(activity.idle.is_some(), "{activity:?}");
    }
}
