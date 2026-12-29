//! A console program that logs the key records it reads, for the tests of a pane's keys on Windows.
use std::path::Path;
use std::time::{Duration, Instant};

const PATIENCE: Duration = Duration::from_secs(60);
/// The variables of [`key_probe`]: the path of its log, and its console input mode.
pub const LOG: &str = "NGTERM_TERM_KEY_LOG";
pub const MODE: &str = "NGTERM_TERM_KEY_MODE";
/// The name of [`key_probe`] in the test binary that has this module.
pub const PROBE: &str = "key_log::key_probe";

/// The key-up with no key that wakes a program after the last input, as [`key_probe`] logs it.
pub const WAKE: &str = "0 0 0 0";

/// Not a test of its own: the program of the key tests, which logs `ready`, then each key record. A record's form is
/// `<down> <key code> <character> <control key state>`.
#[test]
#[ignore = "the key tests' console program"]
fn key_probe() {
    use std::io::Write as _;
    use windows_sys::Win32::System::Console::{
        GetStdHandle, INPUT_RECORD, KEY_EVENT, ReadConsoleInputW, STD_INPUT_HANDLE, SetConsoleMode,
    };
    let (Some(log), Ok(mode)) = (std::env::var_os(LOG), std::env::var(MODE)) else {
        return;
    };
    let mut log = std::fs::File::create(log).expect("the key log");
    // SAFETY: a plain call on the process's standard handle.
    let input = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
    let mode = mode.parse().expect("a console mode");
    // SAFETY: a plain call on the console input handle.
    let set = unsafe { SetConsoleMode(input, mode) };
    assert_ne!(set, 0, "the console mode");
    writeln!(log, "ready").expect("the key log takes it");
    let mut records = [INPUT_RECORD::default(); 256];
    let mut count = 0_u32;
    // SAFETY: the console input handle and a buffer of 256 records.
    while unsafe { ReadConsoleInputW(input, records.as_mut_ptr(), 256, &raw mut count) } != 0 {
        let mut read = Vec::new();
        for record in records.iter().take(count as usize) {
            if u32::from(record.EventType) != KEY_EVENT {
                continue;
            }
            // SAFETY: a key event's record holds the key member.
            let key = unsafe { record.Event.KeyEvent };
            // SAFETY: the console fills the UTF-16 member for the W API.
            let unit = unsafe { key.uChar.UnicodeChar };
            writeln!(
                read,
                "{} {} {unit} {}",
                key.bKeyDown, key.wVirtualKeyCode, key.dwControlKeyState
            )
            .expect("a buffer takes it");
        }
        log.write_all(&read).expect("the key log takes it");
    }
}

/// The build of this Windows, from what `ver` prints: `Microsoft Windows [Version 10.0.26100.1]`.
pub fn windows_build() -> Result<u32, Box<dyn std::error::Error>> {
    let output = std::process::Command::new("cmd.exe")
        .args(["/d", "/c", "ver"])
        .output()?;
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    Ok(text.split('.').nth(2).ok_or("no build")?.parse()?)
}

/// The log without each [`WAKE`], which comes at a time that no test can tell.
pub fn lines(log: &Path) -> Vec<String> {
    let text = std::fs::read_to_string(log).unwrap_or_default();
    text.lines().filter(|line| *line != WAKE).map(str::to_owned).collect()
}

pub fn wait(what: &str, state: impl Fn() -> String, done: impl Fn(&str) -> bool) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let now = state();
        if done(&now) {
            return;
        }
        assert!(Instant::now() < deadline, "{what}: {now}");
        std::thread::sleep(Duration::from_millis(10));
    }
}
