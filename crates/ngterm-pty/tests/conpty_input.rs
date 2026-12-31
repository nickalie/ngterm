//! What a Windows pseudoconsole hands its program of the control strings a terminal writes to its input. A Windows
//! viewer's remote pane runs ssh in one, so the attach bridge's envelopes reach the origin only in a form that passes
//! it (`ngterm_core::attach_bridge::APC_PREFIX`). The program is this test binary itself ([`input_probe`]), whose
//! console input is in virtual terminal mode, as ssh's is.
//!
//! And that each Esc reaches the program after a resize and after a key record (`ngterm_pty`'s Windows actor, module
//! docs): [`key_probe`] logs each key it reads, as records (PowerShell, Claude Code) or as virtual terminal input (ssh,
//! vim, WSL).
#![cfg(windows)]

use std::sync::mpsc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use ngterm_pty::{Actor, ActorConfig, ActorHandle, Child, Command, ExitReason, Size, Spawned};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PATIENCE: Duration = Duration::from_secs(60);
const PROBE: &str = "NGTERM_PTY_INPUT_PROBE";
const KEY_LOG: &str = "NGTERM_PTY_KEY_LOG";
const KEY_MODE: &str = "NGTERM_PTY_KEY_MODE";
const CURSOR_QUERY: &[u8] = b"\x1b[6n";
const OSC_ENVELOPE: &[u8] = b"\x1b]777;ngterm-attach;e30=\x1b\\";
const APC_ENVELOPE: &[u8] = b"\x1b_777;ngterm-attach;e30=\x1b\\";

/// Not a test of its own: the pseudoconsole's program in the test below.
#[test]
#[ignore = "the input test's console program"]
fn input_probe() {
    use windows_sys::Win32::System::Console::{
        ENABLE_VIRTUAL_TERMINAL_INPUT, GetStdHandle, INPUT_RECORD, KEY_EVENT, ReadConsoleInputW, STD_INPUT_HANDLE,
        SetConsoleMode,
    };
    if std::env::var_os(PROBE).is_none() {
        return;
    }
    // SAFETY: a plain call on the process's standard handle.
    let input = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
    // SAFETY: the console input handle; ssh sets the same mode.
    unsafe { SetConsoleMode(input, ENABLE_VIRTUAL_TERMINAL_INPUT) };
    print!("PROBE-READY\r\n");
    let mut got: Vec<u16> = Vec::new();
    let mut records = [INPUT_RECORD::default(); 128];
    while !got.contains(&u16::from(b'.')) {
        let mut count = 0_u32;
        // SAFETY: the console input handle and a buffer of `records.len()` records.
        if unsafe { ReadConsoleInputW(input, records.as_mut_ptr(), 128, &raw mut count) } == 0 {
            break;
        }
        for record in records.iter().take(count as usize) {
            if u32::from(record.EventType) != KEY_EVENT {
                continue;
            }
            // SAFETY: a key event's record holds the key member.
            let key = unsafe { record.Event.KeyEvent };
            // SAFETY: the console fills the UTF-16 member for the W API.
            let unit = unsafe { key.uChar.UnicodeChar };
            if key.bKeyDown != 0 && unit != 0 {
                got.extend(std::iter::repeat_n(unit, usize::from(key.wRepeatCount.max(1))));
            }
        }
    }
    let got = String::from_utf16_lossy(&got).into_bytes();
    let form = |envelope: &[u8]| {
        if got.windows(envelope.len()).any(|window| window == envelope) {
            "passed"
        } else {
            "dropped"
        }
    };
    print!("osc={} apc={}\r\n", form(OSC_ENVELOPE), form(APC_ENVELOPE));
}

#[test]
fn the_pseudoconsole_drops_an_osc_from_its_input_and_passes_an_apc() -> TestResult {
    let exe = std::env::current_exe()?;
    let command = std::env::vars_os()
        .map(|(key, _)| key)
        .filter(|key| key.to_str().is_some_and(|key| key.starts_with("NGTERM_")))
        .fold(Command::new(exe), Command::env_remove)
        .args(["--ignored", "--exact", "input_probe", "--nocapture"])
        .env(PROBE, "1");
    let Spawned { master, mut child } = ngterm_pty::spawn(&command, Size::cells(24, 120))?;
    let output = Arc::new(Mutex::new(Vec::new()));
    let gathered = Arc::clone(&output);
    let mut answered = 0;
    let (exits, exit) = mpsc::channel();
    let mut config = ActorConfig::new(
        "conpty-input",
        master,
        Box::new(move |bytes: &[u8]| {
            let mut output = gathered.lock().unwrap_or_else(PoisonError::into_inner);
            output.extend_from_slice(bytes);
            let queries = output
                .windows(CURSOR_QUERY.len())
                .filter(|window| *window == CURSOR_QUERY)
                .count();
            let replies = (answered..queries).map(|_| b"\x1b[1;1R".to_vec()).collect();
            answered = queries;
            replies
        }),
    );
    config.on_exit = Some(Box::new(move |reason| {
        let _ = exits.send(reason);
    }));
    let handle = Actor::spawn(config)?;
    let text = || String::from_utf8_lossy(&output.lock().unwrap_or_else(PoisonError::into_inner)).into_owned();
    let expect = |needle: &str| {
        let deadline = Instant::now() + PATIENCE;
        while !text().contains(needle) {
            assert!(Instant::now() < deadline, "no {needle:?} in the output: {:?}", text());
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    expect("PROBE-READY");
    handle.write_input(&[OSC_ENVELOPE, APC_ENVELOPE, b"."].concat())?;
    let deadline = Instant::now() + PATIENCE;
    while child.try_wait()?.is_none() {
        if Instant::now() >= deadline {
            child.killer().kill_tree()?;
            return Err(format!("the probe never read the end of its input: {:?}", text()).into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    handle.child_exited();
    assert_eq!(exit.recv_timeout(PATIENCE)?, ExitReason::Eof);
    assert!(text().contains("osc=dropped apc=passed"), "{:?}", text());
    Ok(())
}

/// Not a test of its own: the program of a [`KeyPane`], which logs `ready`, then each key pressed.
#[test]
#[ignore = "the key tests' console program"]
fn key_probe() {
    use std::io::Write as _;
    use windows_sys::Win32::System::Console::{
        GetStdHandle, INPUT_RECORD, KEY_EVENT, LEFT_ALT_PRESSED, ReadConsoleInputW, STD_INPUT_HANDLE, SetConsoleMode,
    };
    let (Some(log), Ok(mode)) = (std::env::var_os(KEY_LOG), std::env::var(KEY_MODE)) else {
        return;
    };
    let mode = mode.parse().expect("a console mode");
    let mut log = std::fs::File::create(log).expect("the key log");
    // SAFETY: a plain call on the process's standard handle.
    let input = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
    // SAFETY: the console input handle.
    assert_ne!(unsafe { SetConsoleMode(input, mode) }, 0);
    writeln!(log, "ready").expect("the key log takes it");
    let mut record = INPUT_RECORD::default();
    let mut count = 0_u32;
    // SAFETY: the console input handle and a buffer of one record.
    while unsafe { ReadConsoleInputW(input, &raw mut record, 1, &raw mut count) } != 0 {
        if u32::from(record.EventType) != KEY_EVENT {
            continue;
        }
        // SAFETY: a key event's record holds the key member.
        let key = unsafe { record.Event.KeyEvent };
        // SAFETY: the console fills the UTF-16 member for the W API.
        let unit = unsafe { key.uChar.UnicodeChar };
        if key.bKeyDown == 0 || unit == 0 {
            continue;
        }
        let alt = if key.dwControlKeyState & LEFT_ALT_PRESSED == 0 {
            ""
        } else {
            "alt+"
        };
        writeln!(log, "{alt}{unit:02x}").expect("the key log takes it");
    }
}

/// What one write holds, and the keys that [`key_probe`] logs for it.
type Typed<'a> = (&'a [u8], &'a [&'static str]);

/// A pseudoconsole that runs [`key_probe`].
struct KeyPane {
    handle: ActorHandle,
    child: Child,
    log: tempfile::TempDir,
}

impl KeyPane {
    fn start(mode: u32) -> TestResult<Self> {
        let log = tempfile::tempdir()?;
        let command = std::env::vars_os()
            .map(|(key, _)| key)
            .filter(|key| key.to_str().is_some_and(|key| key.starts_with("NGTERM_")))
            .fold(Command::new(std::env::current_exe()?), Command::env_remove)
            .args(["--ignored", "--exact", "key_probe", "--nocapture"])
            .env(KEY_LOG, log.path().join("keys"))
            .env(KEY_MODE, mode.to_string());
        let Spawned { master, child } = ngterm_pty::spawn(&command, Size::cells(24, 80))?;
        let config = ActorConfig::new(
            "conpty-keys",
            master,
            Box::new(|bytes: &[u8]| {
                bytes
                    .windows(CURSOR_QUERY.len())
                    .filter(|window| *window == CURSOR_QUERY)
                    .map(|_| b"\x1b[1;1R".to_vec())
                    .collect()
            }),
        );
        let pane = Self {
            handle: Actor::spawn(config)?,
            child,
            log,
        };
        pane.expect("the probe", &["ready"]);
        Ok(pane)
    }

    fn keys(&self) -> Vec<String> {
        std::fs::read_to_string(self.log.path().join("keys"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// Wait until the probe logged exactly `keys`, with no more input to push them out.
    fn expect(&self, what: &str, keys: &[&str]) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while self.keys() != keys {
            assert!(
                Instant::now() < deadline,
                "{what}: {:?}, expected {keys:?}",
                self.keys()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Type each input after the last one arrived, before a resize and after each of three; then Esc keys at once.
    /// The console host holds `runs`, more than one key in a write, before a resize too: they go only after one.
    fn type_across_resizes(self, inputs: &[Typed<'_>], runs: &[Typed<'_>]) -> TestResult {
        let mut expected = vec!["ready"];
        for (cols, runs) in [(80, &[][..]), (100, runs), (90, runs), (110, runs)] {
            self.handle.resize(Size::cells(24, cols));
            for (input, keys) in inputs.iter().chain(runs) {
                self.handle.write_input(input)?;
                expected.extend(*keys);
                self.expect(&format!("{input:?} at {cols} columns"), &expected);
            }
        }
        self.handle.write_input(b"\x1b")?;
        self.handle.write_input(b"\x1b")?;
        self.handle.write_input(b"\x1b\x1b")?;
        self.handle.write_input(b"z")?;
        expected.extend(["1b", "1b", "1b", "1b", "7a"]);
        self.expect("Esc keys and z at once", &expected);
        self.child.killer().kill_tree()?;
        Ok(())
    }
}

#[test]
fn after_a_key_record_a_program_gets_each_bare_key_with_no_resize() -> TestResult {
    let pane = KeyPane::start(0)?;
    let mut expected = vec!["ready"];
    let inputs: [Typed<'_>; 5] = [
        (b"\x1b[65;30;97;1;0;1_\x1b[65;30;97;0;0;1_", &["61"]),
        (b"\x1b", &["1b"]),
        (b"\x1b[", &["alt+5b"]),
        (b"\x1b\x7f", &["alt+08"]),
        (b"\x1b\x1b", &["1b", "1b"]),
    ];
    for (input, keys) in inputs {
        pane.handle.write_input(input)?;
        expected.extend(keys);
        pane.expect(&format!("{input:?}"), &expected);
    }
    pane.child.killer().kill_tree()?;
    Ok(())
}

#[test]
fn a_program_that_reads_key_records_gets_each_esc_after_a_resize() -> TestResult {
    KeyPane::start(0)?.type_across_resizes(
        &[
            (b"\x1b", &["1b"]),
            (b"\x1b", &["1b"]),
            (b"\x1ba", &["alt+61"]),
            (b"\x1b[", &["alt+5b"]),
            (b"\x1bO", &["alt+4f"]),
            (b"\x1b\x7f", &["alt+08"]),
            (b"b\x1b", &["62", "1b"]),
            (b"c", &["63"]),
        ],
        &[
            (b"\x1b\x1b\x1b", &["1b", "1b", "1b"]),
            (b"\x1b\x1b[", &["1b", "alt+5b"]),
            (b"\x1b\x7f\x7f\x1b", &["alt+08", "08", "1b"]),
            (b"\x1b[\x7f", &["alt+5b", "08"]),
            (b"\x1b[\r", &["alt+5b", "0d"]),
            (b"\x1b\x7f\r", &["alt+08", "0d"]),
            (b"\x1b\x1b\r", &["1b", "alt+0d"]),
        ],
    )
}

#[test]
fn a_program_that_reads_vt_input_gets_the_bare_bytes_of_each_key_after_a_resize() -> TestResult {
    use windows_sys::Win32::System::Console::ENABLE_VIRTUAL_TERMINAL_INPUT;
    KeyPane::start(ENABLE_VIRTUAL_TERMINAL_INPUT)?.type_across_resizes(
        &[
            (b"\x1b", &["1b"]),
            (b"\x1b", &["1b"]),
            (b"\x1ba", &["1b", "61"]),
            (b"\x1b\x1b", &["1b", "1b"]),
            (b"\x1b[", &["1b", "5b"]),
            (b"\x1b]", &["1b", "5d"]),
            (b"\x1bO", &["1b", "4f"]),
            (b"\x1bP", &["1b", "50"]),
            (b"\x1bX", &["1b", "58"]),
            (b"\x1b^", &["1b", "5e"]),
            (b"\x1b_", &["1b", "5f"]),
            (b"\x1b\x7f", &["1b", "7f"]),
            (b"\x1b[A", &["1b", "5b", "41"]),
            (b"b\x1b", &["62", "1b"]),
            (b"c", &["63"]),
        ],
        &[
            (b"\x1b\x1b\x1b", &["1b", "1b", "1b"]),
            (b"\x1b\x1b[", &["1b", "1b", "5b"]),
            (b"\x1b\x7f\x7f\x1b", &["1b", "7f", "7f", "1b"]),
            (b"\x1b[\x7f", &["1b", "5b", "7f"]),
            (b"\x1b[\r", &["1b", "5b", "0d"]),
            (b"\x1b\x7f\r", &["1b", "7f", "0d"]),
            (b"\x1b\x1b\r", &["1b", "1b", "0d"]),
            // the console host loses an open sequence, but not the Esc after it
            (b"\x1b^ifoo\x1b", &["1b"]),
            (b"\x1b[5", &[]),
            (b"\x1b", &["1b"]),
        ],
    )
}
