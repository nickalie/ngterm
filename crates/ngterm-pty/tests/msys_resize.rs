//! An MSYS program (Git for Windows' `cat`, under its `sh`) keeps every key typed right after its pseudoconsole is
//! resized. Without the actor's key-up after a resize, its console read discards the first record after the resize's
//! event in some rounds (`crate::windows::actor` module docs). The program reads text while the resize comes, as that
//! makes the race frequent enough for the test to see it.
#![cfg(windows)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use ngterm_pty::{Actor, ActorConfig, ActorHandle, Command, Size, Spawned};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PATIENCE: Duration = Duration::from_secs(60);
const ROUNDS: u16 = 300;
const FILL: usize = 150;
const CURSOR_QUERY: &[u8] = b"\x1b[6n";

/// Git for Windows' `sh.exe`, beside its `cat.exe`, found from `git --exec-path` (`<root>/mingw64/libexec/git-core`).
fn msys_sh() -> TestResult<PathBuf> {
    let out = std::process::Command::new("git").arg("--exec-path").output()?;
    let exec = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    let root = exec
        .ancestors()
        .nth(3)
        .ok_or("no Git install root above `git --exec-path`")?;
    let sh = root.join("usr").join("bin").join("sh.exe");
    if !sh.exists() {
        return Err(format!("no MSYS sh at {}", sh.display()).into());
    }
    Ok(sh)
}

struct Pane {
    handle: ActorHandle,
    output: Arc<Mutex<Vec<u8>>>,
    child: ngterm_pty::Child,
}

impl Pane {
    fn start() -> TestResult<Self> {
        let command = std::env::vars_os()
            .map(|(key, _)| key)
            .filter(|key| key.to_str().is_some_and(|key| key.starts_with("NGTERM_")))
            .fold(Command::new(msys_sh()?), Command::env_remove)
            .args(["-c", "cat; :"]);
        let Spawned { master, child } = ngterm_pty::spawn(&command, Size::cells(24, 80))?;
        let output = Arc::new(Mutex::new(Vec::new()));
        let gathered = Arc::clone(&output);
        let mut answered = 0;
        let config = ActorConfig::new(
            "msys-resize",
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
        let pane = Self {
            handle: Actor::spawn(config)?,
            output,
            child,
        };
        pane.type_line(0, "ready")?;
        Ok(pane)
    }

    fn len(&self) -> usize {
        self.output.lock().unwrap_or_else(PoisonError::into_inner).len()
    }

    /// The output from `from` on, without its control sequences, spaces and line breaks: the console host's repaint
    /// after a resize can break a line with them.
    fn text_since(&self, from: usize) -> String {
        let output = self.output.lock().unwrap_or_else(PoisonError::into_inner);
        let mut text = String::new();
        let mut escape = 0;
        for c in String::from_utf8_lossy(&output[from..]).chars() {
            match (escape, c) {
                (0, '\x1b') => escape = 1,
                (1, '[') => escape = 2,
                (1, _) => escape = 0,
                (2, c) if c.is_ascii_alphabetic() || c == '~' => escape = 0,
                (2, _) | (_, '\r' | '\n' | ' ') => {}
                (_, c) => text.push(c),
            }
        }
        text
    }

    /// Type `line` and wait until the output from `from` on holds its end twice: the echo and `cat`'s copy.
    fn type_line(&self, from: usize, line: &str) -> TestResult<String> {
        self.handle.write_input(format!("{line}\r").as_bytes())?;
        let end = &line[1..];
        let deadline = Instant::now() + PATIENCE;
        loop {
            let text = self.text_since(from);
            if text.matches(end).count() >= 2 {
                return Ok(text);
            }
            if Instant::now() >= deadline {
                return Err(format!("no echo and copy of {line:?}: {text:?}").into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[test]
fn an_msys_program_keeps_the_first_key_typed_after_a_resize() -> TestResult {
    let pane = Pane::start()?;
    let fill = "x".repeat(FILL);
    let mut lost = Vec::new();
    for round in 0..ROUNDS {
        let from = pane.len();
        pane.handle.write_input(fill.as_bytes())?;
        pane.handle
            .resize(Size::cells(24, if round % 2 == 0 { 100 } else { 80 }));
        let text = pane.type_line(from, &format!("k{round:03}z"))?;
        if text.contains(&format!("x{round:03}z")) {
            lost.push(round);
        }
    }
    pane.child.killer().kill_tree()?;
    assert!(
        lost.is_empty(),
        "the first key after the resize was lost in rounds {lost:?}"
    );
    Ok(())
}
