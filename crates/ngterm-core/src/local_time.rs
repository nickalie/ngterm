//! The local time zone's offset from UTC, which the C library (or Windows) knows and std does not: `ngtermctl events`'
//! clock, and a pasted image's name.

/// The local zone's offset east of UTC at `seconds` since the epoch, 0 when the C library cannot say.
#[cfg(unix)]
#[must_use]
pub fn offset_at(seconds: i64) -> i64 {
    let time: libc::time_t = seconds;
    // SAFETY: `tm` is plain integers and a `tm_zone` pointer, for which all-zero is a valid (null) value.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers are to live locals; the reentrant form writes only `tm`.
    let converted = unsafe { libc::localtime_r(&raw const time, &raw mut tm) };
    if converted.is_null() { 0 } else { tm.tm_gmtoff }
}

/// The local zone's offset east of UTC at `seconds` since the epoch, 0 when Windows cannot say: the instant as
/// local time (`SystemTimeToTzSpecificLocalTime` under the current zone and its daylight rule for that year) less
/// the instant itself, the CRT's `tm` having no `tm_gmtoff`.
#[cfg(windows)]
#[must_use]
pub fn offset_at(seconds: i64) -> i64 {
    use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows_sys::Win32::System::Time::{
        FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTime,
    };

    /// `FILETIME` counts 100 ns ticks since 1601-01-01, this many before the Unix epoch.
    const EPOCH_TICKS: i64 = 116_444_736_000_000_000;
    const TICKS_PER_SECOND: i64 = 10_000_000;

    fn file_time(ticks: i64) -> Option<FILETIME> {
        let ticks = u64::try_from(ticks).ok()?;
        Some(FILETIME {
            dwLowDateTime: u32::try_from(ticks & 0xffff_ffff).ok()?,
            dwHighDateTime: u32::try_from(ticks >> 32).ok()?,
        })
    }

    let Some(utc_file) = seconds
        .checked_mul(TICKS_PER_SECOND)
        .and_then(|ticks| ticks.checked_add(EPOCH_TICKS))
        .and_then(file_time)
    else {
        return 0;
    };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    let mut local_file = FILETIME::default();
    // SAFETY: each pointer is to a live local of the type the call takes; a null zone means the current one.
    let converted = unsafe { FileTimeToSystemTime(&raw const utc_file, &raw mut utc) } != 0
        // SAFETY: as above.
        && unsafe { SystemTimeToTzSpecificLocalTime(std::ptr::null(), &raw const utc, &raw mut local) } != 0
        // SAFETY: as above.
        && unsafe { SystemTimeToFileTime(&raw const local, &raw mut local_file) } != 0;
    if !converted {
        return 0;
    }
    let ticks = |time: FILETIME| (i64::from(time.dwHighDateTime) << 32) | i64::from(time.dwLowDateTime);
    (ticks(local_file) - ticks(utc_file)) / TICKS_PER_SECOND
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_offset_is_within_a_day() {
        assert!(super::offset_at(1_772_874_302).abs() < 86_400);
    }
}
