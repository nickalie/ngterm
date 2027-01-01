//! The server's pane runtime on real PTYs, on every OS: a session started from its spec, typed into and read back
//! through attached clients, resized, killed with its tree, and ended with its program's status; its output fanned
//! out to every client alike, and a client that stops reading holding up neither the PTY nor the others.
//!
//! The programs are per OS: `/bin/sh` on Unix, `cmd.exe` and Windows PowerShell on Windows. Every session gets the
//! test's environment without the live ngterm's `NGTERM_*` and `AGTERM_*` variables, and a namespace directory
//! of its own (only named in its environment: no server runs).

#[expect(dead_code, reason = "the helpers serve the pane and the lead tests alike")]
mod support;

use std::time::{Duration, Instant};

#[cfg(unix)]
use ngterm_host::ProcessRecord;
#[cfg(unix)]
use ngterm_session::job::{Signal, Sweeper};
#[cfg(unix)]
use ngterm_session::protocol::Clear;
use ngterm_session::protocol::{ExitStatus, GridSize, SessionSpec};
use ngterm_session::server::clients::{ClientEvent, RecvError};
use ngterm_session::server::pane::{
    AttachError, DIRECTORY_VARIABLE, FALLBACK_TERM, Pane, Panes, SESSION_VARIABLE, SpawnError,
};
use support::{
    Client, PATIENCE, SIZE, TestResult, config, quit, script, shell, shown, size_line, spec, tagged, type_line,
};

#[test]
fn shown_text_leaves_out_control_strings() {
    let output = b"a\x1b]0;cmd.exe - echo got:pong\x07b\x1b]2;t\x1b\\c\x1bPq#0\x1b\\d\x1b[1me\x1b]0;open";
    assert_eq!(shown(output), "abcd\x1b[1me");
}

fn exit_code(status: &ExitStatus) -> Option<u32> {
    match status {
        ExitStatus::Exited { code, .. } => Some(*code),
        ExitStatus::Unknown => None,
    }
}

/// The screen of the pane's own terminal, as text.
fn screen(pane: &Pane) -> String {
    pane.with_terminal(whole_text)
}

/// The screen and scrollback of `terminal`, as text.
fn whole_text(terminal: &mut ngterm_ghostty_vt::Terminal) -> String {
    let options = ngterm_ghostty_vt::FormatOptions {
        format: ngterm_ghostty_vt::Format::Plain,
        unwrap: true,
        trim: true,
        extras: ngterm_ghostty_vt::FormatExtras::empty(),
    };
    let text = terminal
        .format(ngterm_ghostty_vt::Region::Screen, options)
        .ok()
        .flatten()
        .unwrap_or_default();
    String::from_utf8_lossy(&text).into_owned()
}

#[test]
fn input_round_trips_through_a_client_and_the_servers_terminal() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (pane, creator) = Pane::spawn(config("echo", dir.path(), shell()))?;
    let mut client = Client::new(creator);
    type_line(&pane, &tagged("ping"))?;
    client.expect("got:ping");
    type_line(&pane, &tagged("pong"))?;
    client.expect("got:pong");
    assert!(screen(&pane).contains("got:pong"), "{:?}", screen(&pane));
    assert_eq!(pane.clients(), 1);
    quit(&pane)?;
    assert_eq!(exit_code(&client.finish()), Some(0));
    assert_eq!(pane.clients(), 0);
    assert_eq!(
        client.next,
        pane.offset(),
        "the client got every byte the session wrote"
    );
    Ok(())
}

/// SIGWINCH (Unix), or the changed console dimensions (`ConPTY`), triggers output without test input.
/// The alternate screen preserves a wrong wrap even if the terminal is subsequently resized.
#[test]
fn an_immediate_resize_redraw_uses_the_new_grid() -> TestResult {
    let dir = tempfile::tempdir()?;
    let program = if cfg!(windows) {
        spec(&[
            "powershell.exe",
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            concat!(
                "$e=[char]27; $b=[char]7; ",
                "[Console]::Write($e+'[?1049h'+$e+'[2J'+$e+'[H'+$e+']2;ready'+$b); ",
                "while ([Console]::WindowWidth -ne 100 -or [Console]::WindowHeight -ne 30) { ",
                "Start-Sleep -Milliseconds 1 }; ",
                "[Console]::Write($e+'[2J'+$e+'[11;99HXY'+$e+'[29;100H'+$e+']2;redrawn'+$b); ",
                "Start-Sleep -Seconds 60"
            ),
        ])
    } else {
        // SIGWINCH is blocked and taken with `sigwait`: a handler with `signal.pause()` loses a signal that arrives
        // after Python's last check for signals and before pause(2) (as ngterm-term's tests/support/redraw.rs says)
        spec(&[
            "python3",
            "-c",
            r#"
import os, signal
signal.signal(signal.SIGWINCH, lambda *_: None)
signal.pthread_sigmask(signal.SIG_BLOCK, {signal.SIGWINCH})
os.write(1, b"\x1b[?1049h\x1b[2J\x1b[H\x1b]2;ready\x07")
while True:
    signal.sigwait({signal.SIGWINCH})
    os.write(1, b"\x1b[2J\x1b[11;99HXY\x1b[29;100H\x1b]2;redrawn\x07")
"#,
        ])
    };
    let mut config = config("redraw", dir.path(), program);
    config.size = GridSize { cols: 80, rows: 24 };
    let (pane, creator) = Pane::spawn(config)?;
    let mut client = Client::new(creator);
    support::wait_for(
        "the ready title",
        || pane.with_terminal(|terminal| terminal.title()),
        |title| title == "ready",
    );
    let size = GridSize { cols: 100, rows: 30 };
    pane.resize(size);
    support::wait_for(
        "the redraw title",
        || pane.with_terminal(|terminal| terminal.title()),
        |title| title == "redrawn",
    );
    pane.with_terminal(assert_redraw)?;
    // The resize event precedes the redraw bytes, so a viewer parses them at the new size too.
    support::wait_for(
        "the viewer redraw",
        || {
            client.receive(Duration::from_millis(20));
            client.terminal.as_ref().map(ngterm_ghostty_vt::Terminal::title)
        },
        |title| title.as_deref() == Some("redrawn"),
    );
    let terminal = client.terminal.as_mut().ok_or("no viewer terminal")?;
    assert_redraw(terminal)?;
    let resize = client
        .events
        .iter()
        .position(|event| matches!(event, ClientEvent::Resized { size: got, .. } if *got == size))
        .ok_or("no resize event")?;
    assert!(client.events[..resize].iter().all(|event| {
        !matches!(event, ClientEvent::Output { data, .. } if data.windows(2).any(|pair| pair == b"XY"))
    }));
    Ok(())
}

fn assert_redraw(terminal: &mut ngterm_ghostty_vt::Terminal) -> TestResult {
    use ngterm_ghostty_vt::{FormatOptions, Region};

    assert_eq!((terminal.cols(), terminal.rows()), (100, 30));
    let text = terminal
        .format(Region::Screen, FormatOptions::default())?
        .ok_or("no formatted redraw")?;
    let text = String::from_utf8(text)?;
    assert_eq!(text.lines().nth(10), Some(format!("{}XY", " ".repeat(98)).as_str()));
    assert_eq!(terminal.cursor(), (99, 28));
    Ok(())
}

#[test]
fn a_resize_reaches_the_child_and_every_client_in_order() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (pane, creator) = Pane::spawn(config("resize", dir.path(), shell()))?;
    let mut client = Client::new(creator);
    let size = GridSize { cols: 100, rows: 40 };
    pane.resize(size);
    assert_eq!(pane.size(), size);
    // the same size again changes nothing
    pane.resize(size);
    type_line(&pane, &size_line())?;
    client.expect("SIZE=40x100");
    let resized: Vec<_> = client
        .events
        .iter()
        .filter(|event| matches!(event, ClientEvent::Resized { .. }))
        .collect();
    assert!(
        matches!(resized.as_slice(), [ClientEvent::Resized { size: got, .. }] if *got == size),
        "{resized:?}"
    );
    assert_eq!(
        pane.with_terminal(|terminal| (terminal.cols(), terminal.rows())),
        (100, 40)
    );
    quit(&pane)?;
    client.finish();
    Ok(())
}

/// Text `print` wrote on the screen across a resize: kept on Unix; on Windows the resize makes conhost repaint its
/// viewport from its own buffer, which never held the text, so it is gone
/// (`docs/backlog/a-windows-resize-repaints-over-printed-text.md`: once a fix keeps it, this flips).
#[test]
fn a_resize_on_windows_repaints_over_printed_text() -> TestResult {
    const PRINTED: &str = "printed-mark";
    let dir = tempfile::tempdir()?;
    let (pane, creator) = Pane::spawn(config("printed", dir.path(), shell()))?;
    let mut client = Client::new(creator);
    type_line(&pane, &tagged("ready"))?;
    client.expect("got:ready");
    pane.print(PRINTED.as_bytes())?;
    // the shell's output after it leaves it on the screen
    type_line(&pane, &tagged("printed"))?;
    client.expect("got:printed");
    support::wait_for(
        "the printed text",
        || screen(&pane),
        |text| text.contains("got:printed"),
    );
    assert!(screen(&pane).contains(PRINTED), "{}", screen(&pane));

    pane.resize(GridSize {
        cols: SIZE.cols + 20,
        rows: SIZE.rows + 10,
    });
    type_line(&pane, &tagged("resized"))?;
    client.expect("got:resized");
    if cfg!(windows) {
        support::wait_for("the repaint", || screen(&pane), |text| !text.contains(PRINTED));
    } else {
        support::wait_for(
            "the output after the resize",
            || screen(&pane),
            |text| text.contains("got:resized"),
        );
        assert!(screen(&pane).contains(PRINTED), "{}", screen(&pane));
    }
    quit(&pane)?;
    client.finish();
    Ok(())
}

#[test]
fn the_environment_and_the_working_directory_are_the_specs() -> TestResult {
    let dir = tempfile::tempdir()?;
    let cwd = tempfile::tempdir()?;
    // the real path, as `pwd -P` prints it (macOS' /var is a link); on Windows without the `\\?\` prefix
    // canonicalize adds, which cmd refuses as a working directory
    let shown = cwd
        .path()
        .canonicalize()?
        .to_string_lossy()
        .trim_start_matches(r"\\?\")
        .to_owned();
    let mut spec = if cfg!(windows) {
        script(&format!(
            "echo [%NGTERM_SESSION_TEST%][%{SESSION_VARIABLE}%][%{DIRECTORY_VARIABLE}%][%TERM%][%CD%]"
        ))
    } else {
        script(&format!(
            "echo \"[$NGTERM_SESSION_TEST][${SESSION_VARIABLE}][${DIRECTORY_VARIABLE}][$TERM][$(pwd -P)]\""
        ))
    };
    spec.env.retain(|(key, _)| !key.eq_ignore_ascii_case("TERM"));
    spec.env.push(("NGTERM_SESSION_TEST".into(), "a value".into()));
    spec.env.push(("NGTERM_LIVE_MANAGED_CLAIM".into(), "1".into()));
    spec.cwd = Some(shown.clone());
    spec.tracked_env = vec!["NGTERM_SESSION_TEST".into(), "NOT_SET_ANYWHERE".into()];
    // wide enough for the line, which a console would otherwise wrap
    let mut config = config("env", dir.path(), spec);
    config.size = GridSize { cols: 400, rows: 30 };
    let (pane, creator) = Pane::spawn(config)?;
    assert_eq!(
        pane.tracked_env(),
        [("NGTERM_SESSION_TEST".to_owned(), "a value".to_owned())]
    );
    let mut client = Client::new(creator);
    let namespace = dir.path().to_string_lossy().into_owned();
    client.expect(&format!("[a value][env][{namespace}][{FALLBACK_TERM}][{shown}]"));
    assert_eq!(exit_code(&client.finish()), Some(0));
    Ok(())
}

#[test]
fn the_environment_holds_only_what_the_spec_gives() -> TestResult {
    let dir = tempfile::tempdir()?;
    // a variable this process has, left out of the spec
    let (mut spec, removed) = if cfg!(windows) {
        (script("echo [%USERNAME%]"), "USERNAME")
    } else {
        (script("echo \"[${HOME-unset}]\""), "HOME")
    };
    assert!(std::env::var_os(removed).is_some(), "the test needs {removed} set");
    spec.env.retain(|(key, _)| !key.eq_ignore_ascii_case(removed));
    let (_pane, creator) = Pane::spawn(config("clear", dir.path(), spec))?;
    let mut client = Client::new(creator);
    let unset = if cfg!(windows) { "%USERNAME%" } else { "unset" };
    client.expect(&format!("[{unset}]"));
    client.finish();
    Ok(())
}

#[test]
fn the_end_reaches_every_client_with_the_programs_status() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (pane, creator) = Pane::spawn(config("exit", dir.path(), shell()))?;
    let mut one = Client::new(creator);
    let mut two = Client::attach(&pane)?;
    type_line(&pane, &tagged("bye"))?;
    one.expect("got:bye");
    type_line(&pane, "exit 7")?;
    assert_eq!(exit_code(&one.finish()), Some(7));
    assert_eq!(exit_code(&two.finish()), Some(7));
    assert!(
        two.text().contains("got:bye"),
        "the exit came before the output: {:?}",
        two.text()
    );
    assert_eq!(exit_code(&pane.wait_exit(PATIENCE).ok_or("no exit")?), Some(7));
    assert_eq!(
        pane.try_attach(SIZE, None).err(),
        Some(AttachError::Ended),
        "an ended session takes no client"
    );
    // killing an ended session is done at once
    assert!(pane.kill(false)?);
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_signal_ending_the_program_is_reported() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (_pane, creator) = Pane::spawn(config("signal", dir.path(), script("sleep 1; kill -TERM $$")))?;
    let mut client = Client::new(creator);
    match client.finish() {
        ExitStatus::Exited { signal, .. } => assert!(signal.is_some(), "no signal"),
        ExitStatus::Unknown => panic!("the status is unknown"),
    }
    Ok(())
}

#[test]
fn two_clients_receive_the_same_bytes() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (pane, creator) = Pane::spawn(config("fanout", dir.path(), shell()))?;
    let mut one = Client::new(creator);
    let mut two = Client::attach(&pane)?;
    assert_eq!(pane.clients(), 2);
    for round in 0..20 {
        type_line(&pane, &tagged(&format!("line{round}")))?;
    }
    one.expect("got:line19");
    quit(&pane)?;
    one.finish();
    two.finish();
    assert_eq!(one.output, two.output);
    assert_eq!(one.next, two.next);
    assert!(!one.output.is_empty());
    Ok(())
}

#[test]
fn a_detached_client_leaves_the_others_reading() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (pane, leaving) = Pane::spawn(config("detach", dir.path(), shell()))?;
    let mut staying = Client::attach(&pane)?;
    assert!(pane.detach(leaving.subscription.id()));
    assert!(!pane.detach(leaving.subscription.id()));
    assert_eq!(pane.clients(), 1);
    type_line(&pane, &tagged("still"))?;
    staying.expect("got:still");
    // what was queued before the detach (its reply ownership, its first, empty snapshot), then nothing
    assert_eq!(
        leaving.subscription.try_recv(),
        Ok(ClientEvent::ReplyOwner {
            owner: true,
            generation: 1
        })
    );
    assert!(matches!(
        leaving.subscription.try_recv(),
        Ok(ClientEvent::Snapshot { epoch: 1, .. })
    ));
    assert_eq!(
        leaving.subscription.recv_timeout(Duration::from_secs(1)),
        Err(RecvError::Closed)
    );
    quit(&pane)?;
    staying.finish();
    Ok(())
}

/// The chunks the flood comes in, each [`FLOOD_LINES`] lines of about 60 bytes: one fits in the test's client
/// queue, all of them do not.
const FLOOD_CHUNKS: usize = 16;
const FLOOD_LINES: usize = 150;

/// The line that makes [`shell`] print [`FLOOD_LINES`] numbered lines, then [`flood_end`] of `chunk` (which the
/// echoed line does not hold).
fn flood(chunk: usize) -> String {
    if cfg!(windows) {
        format!(
            "(for /l %i in (1,1,{FLOOD_LINES}) do @echo line-%i-xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx) \
             & echo chunk-{chunk}^-end"
        )
    } else {
        format!(
            "i=0; while [ $i -lt {FLOOD_LINES} ]; do echo line-$i-xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx; \
             i=$((i+1)); done; echo chunk-{chunk}\"\"-end"
        )
    }
}

fn flood_end(chunk: usize) -> String {
    format!("chunk-{chunk}-end")
}

#[test]
fn a_stalled_client_blocks_neither_the_pty_nor_the_others() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut config = config("stall", dir.path(), shell());
    config.client_queue_limit = 16 * 1024;
    // never read until the program ended
    let (pane, stalled) = Pane::spawn(config)?;
    let mut reading = Client::attach(&pane)?;
    // a chunk at a time, each read before the next is asked for, so the reading client never falls a queue behind
    // however slowly it is scheduled
    for chunk in 1..=FLOOD_CHUNKS {
        type_line(&pane, &flood(chunk))?;
        reading.expect(&flood_end(chunk));
    }
    quit(&pane)?;
    let status = reading.finish();
    assert_eq!(exit_code(&status), Some(0));
    assert_eq!(reading.next, pane.offset());
    assert!(screen(&pane).contains(&flood_end(FLOOD_CHUNKS)));
    // the stalled client's queue dropped what it held (none of it was sent: a snapshot replaces it), it learnt where
    // its copy stops, and got the session's last snapshot, then the end (its reply ownership, which an overflow keeps,
    // aside)
    let mut events = Vec::new();
    while let Ok(event) = stalled.subscription.try_recv() {
        if !matches!(event, ClientEvent::ReplyOwner { .. }) {
            events.push(event);
        }
    }
    let [
        ClientEvent::Overflowed { offset: 0 },
        ClientEvent::Snapshot { epoch: 2, offset, .. },
        ClientEvent::Exit(exit),
    ] = events.as_slice()
    else {
        panic!("not an overflow, the last snapshot and the end: {events:?}");
    };
    assert_eq!((*offset, exit), (pane.offset(), &status));
    Ok(())
}

#[test]
fn killing_ends_the_program_and_its_tree() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (pane, creator) = Pane::spawn(config("kill", dir.path(), tree()))?;
    let mut client = Client::new(creator);
    client.expect_line("started:");
    let descendant = descendant(&client.text())?;
    // whether the end came within the grace is a race with the runner's load: the end itself is what is asserted
    pane.kill(false)?;
    let status = client.finish();
    assert_ne!(exit_code(&status), Some(0), "{status:?}");
    assert_gone(descendant);
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_forced_kill_ends_a_program_that_ignores_the_hangup() -> TestResult {
    let dir = tempfile::tempdir()?;
    let spec = script("trap '' HUP; echo ready; while :; do sleep 1; done");
    let (pane, creator) = Pane::spawn(config("stubborn", dir.path(), spec))?;
    let mut client = Client::new(creator);
    client.expect("ready");
    assert!(!pane.kill(false)?, "the hangup ended a program that ignores it");
    assert!(pane.exit_status().is_none());
    pane.kill(true)?;
    client.finish();
    Ok(())
}

/// A program that ends a while after the hangup, its PTY held open past its exit by a job in a group of its own, which
/// the hangup does not reach (on macOS the tty is revoked at the exit, which ends the PTY at once): the kill reports
/// the end, since the PTY's wait counts from the exit, not from the hangup.
#[cfg(unix)]
#[test]
fn a_kill_reports_a_late_exit_whose_pty_stays_open() -> TestResult {
    let dir = tempfile::tempdir()?;
    let spec = script("set -m; sleep 3 & trap 'sleep 0.6; exit 0' HUP; echo ready; while :; do sleep 0.1; done");
    let (pane, creator) = Pane::spawn(config("late", dir.path(), spec))?;
    let mut client = Client::new(creator);
    client.expect("ready");
    assert!(pane.kill(false)?, "the kill did not wait for the end after a late exit");
    client.finish();
    Ok(())
}

/// A shell the hangup ends, with a background child that ignores it: holding the PTY, or with it let go of
/// (`nohup`'s way). The child says `started:<pid>:` itself, once it ignores the hangup, so a hangup sent on that
/// word never finds it still taking the default action.
#[cfg(unix)]
fn stubborn_tree(holds_pty: bool) -> SessionSpec {
    let redirect = if holds_pty { "" } else { " </dev/null >/dev/null 2>&1" };
    script(&format!(
        "(trap '' HUP; exec sh -c 'echo \"started:$$:\"; exec sleep 300{redirect}') & wait"
    ))
}

#[cfg(unix)]
#[test]
fn a_forced_kill_ends_a_descendant_that_ignores_the_hangup() -> TestResult {
    for holds_pty in [true, false] {
        let dir = tempfile::tempdir()?;
        let (pane, creator) = Pane::spawn(config("stubborn-tree", dir.path(), stubborn_tree(holds_pty)))?;
        let mut client = Client::new(creator);
        client.expect_line("started:");
        let descendant = descendant(&client.text())?;
        pane.kill(true)?;
        client.finish();
        assert_gone(descendant);
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn dropping_a_pane_ends_a_descendant_that_ignores_the_hangup() -> TestResult {
    for holds_pty in [true, false] {
        let dir = tempfile::tempdir()?;
        let (pane, creator) = Pane::spawn(config("dropped-tree", dir.path(), stubborn_tree(holds_pty)))?;
        let mut client = Client::new(creator);
        client.expect_line("started:");
        let descendant = descendant(&client.text())?;
        drop(pane);
        client.finish();
        assert_gone(descendant);
    }
    Ok(())
}

/// The process of `pid`, ended when the test ends, however it ends. It is known by its start time too, so another
/// process that takes the pid gets no signal.
#[cfg(unix)]
struct Job(ProcessRecord);

#[cfg(unix)]
impl Job {
    fn of(pid: u32) -> TestResult<Self> {
        let pid = i32::try_from(pid)?;
        let table = ngterm_session::job::read_table().ok_or("no process table")?;
        let entry = table.iter().find(|entry| entry.record.pid == pid);
        Ok(Self(entry.ok_or("the job is not in the process table")?.record))
    }

    /// The process that writes its pid to `path`, when it did.
    fn written_to(path: &std::path::Path) -> TestResult<Self> {
        Self::of(written(path).trim().parse()?)
    }

    fn pid(&self) -> u32 {
        self.0.pid.unsigned_abs()
    }

    /// It runs, and goes on to run for a while: a signal sent before this call has ended its process by then.
    fn assert_lives_on(&self, what: &str) {
        let until = Instant::now() + Duration::from_millis(300);
        while Instant::now() < until {
            assert!(alive(self.pid()), "{what} was ended");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

#[cfg(unix)]
impl Drop for Job {
    fn drop(&mut self) {
        Sweeper::live().send(Signal::Kill, &[self.0]);
    }
}

/// The text of the file `path`, when it is there: each writer renames a finished file to it.
#[cfg(unix)]
fn written(path: &std::path::Path) -> String {
    support::wait_for(
        &format!("the file {}", path.display()),
        || std::fs::read_to_string(path).ok(),
        Option::is_some,
    )
    .unwrap_or_default()
}

/// A command that writes its pid to `path` and becomes a long `sleep`.
#[cfg(unix)]
fn sleeper(path: &std::path::Path) -> String {
    let path = path.display();
    format!("sh -c 'echo $$ > \"{path}.part\"; mv \"{path}.part\" \"{path}\"; exec sleep 300'")
}

#[cfg(unix)]
const NO_PTY: &str = "</dev/null >/dev/null 2>&1";

/// How a test ends a pane: a forced kill (a close or a restart), or the drop of the pane.
#[cfg(unix)]
#[derive(Debug, Clone, Copy)]
enum End {
    Kill,
    Drop,
}

/// Ends `pane` and waits until its client has the end.
#[cfg(unix)]
fn end_pane(pane: Pane, mut client: Client, end: End) -> TestResult {
    match end {
        End::Kill => assert!(pane.kill(true)?, "the kill did not report the end"),
        End::Drop => drop(pane),
    }
    client.finish();
    Ok(())
}

/// The process group of `pid`, asked again while it answers none, up to [`PATIENCE`]. A job is named as soon as it is
/// forked, while it may still be execing its `sleep`, and macOS's `getpgid` misses a process for a moment there: xnu's
/// exec replaces the process structure, and its lookup (`proc_find`) refuses the new one until it is inserted
/// (`P_REF_NEW`), answering `ESRCH` (seen on macos-26 as `(15841, -1)`). A job really gone still answers -1.
#[cfg(unix)]
fn group_of(pid: u32) -> TestResult<libc::pid_t> {
    let pid = libc::pid_t::try_from(pid)?;
    let started = Instant::now();
    let mut retried = false;
    loop {
        // SAFETY: `getpgid` has no memory preconditions.
        let group = unsafe { libc::getpgid(pid) };
        if group > 0 || started.elapsed() >= PATIENCE {
            if group > 0 && retried {
                eprintln!("getpgid({pid}) answered after {:?}", started.elapsed());
            }
            return Ok(group);
        }
        retried = true;
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The descendant `pid` sits in a process group other than the program `program`'s.
#[cfg(unix)]
fn assert_own_group(program: u32, pid: u32) -> TestResult {
    let groups = (group_of(program)?, group_of(pid)?);
    assert!(groups.0 > 0 && groups.1 > 0, "{groups:?}");
    assert_ne!(groups.0, groups.1, "the job shares the shell's group");
    Ok(())
}

/// The rule of a closed terminal: the background jobs of the shell get no signal, however the pane ends.
#[cfg(unix)]
#[test]
fn the_background_jobs_of_a_shell_outlive_its_pane() -> TestResult {
    for end in [End::Kill, End::Drop] {
        let dir = tempfile::tempdir()?;
        let files = ["nohup", "disowned", "plain", "holds-pty"].map(|name| dir.path().join(name));
        let [nohup, disowned, plain, holds_pty] = files.each_ref().map(|path| sleeper(path));
        let spec = spec(&[
            "/bin/bash",
            "-c",
            &format!(
                "set -m; nohup {nohup} {NO_PTY} & {disowned} {NO_PTY} & disown; {plain} {NO_PTY} & {holds_pty} & \
                 echo ready; while :; do sleep 0.1; done"
            ),
        ]);
        let (pane, creator) = Pane::spawn(config("jobs", dir.path(), spec))?;
        let mut client = Client::new(creator);
        client.expect("ready");
        let jobs = files
            .iter()
            .map(|path| Job::written_to(path))
            .collect::<TestResult<Vec<_>>>()?;
        for job in &jobs {
            assert_own_group(pane.pid(), job.pid())?;
        }
        end_pane(pane, client, end)?;
        for (job, file) in jobs.iter().zip(&files) {
            job.assert_lives_on(&format!("{end:?}: the job {}", file.display()));
        }
    }
    Ok(())
}

/// An interactive bash hangs up its own jobs when a hangup ends it. That is its choice, and it leaves out the jobs
/// that a user took from it: a `nohup` job, which ignores the hangup, and a `disown`ed one.
#[cfg(unix)]
#[test]
fn a_nohup_and_a_disowned_job_of_an_interactive_shell_outlive_its_pane() -> TestResult {
    let dir = tempfile::tempdir()?;
    let files = ["nohup", "disowned"].map(|name| dir.path().join(name));
    let [nohup, disowned] = files.each_ref().map(|path| sleeper(path));
    let bash = spec(&["/bin/bash", "--noprofile", "--norc", "-i"]);
    let (pane, creator) = Pane::spawn(config("interactive", dir.path(), bash))?;
    let mut client = Client::new(creator);
    type_line(&pane, &format!("nohup {nohup} {NO_PTY} &"))?;
    type_line(&pane, &format!("{disowned} {NO_PTY} & disown"))?;
    type_line(&pane, &tagged("disowned"))?;
    client.expect("got:disowned");
    let jobs = files
        .iter()
        .map(|path| Job::written_to(path))
        .collect::<TestResult<Vec<_>>>()?;
    end_pane(pane, client, End::Kill)?;
    for (job, file) in jobs.iter().zip(&files) {
        job.assert_lives_on(&format!("the job {}", file.display()));
    }
    Ok(())
}

/// A foreground program that ignores the hangup survives its pane, as it survives a closed terminal. It holds the PTY,
/// and the pane ends all the same.
#[cfg(unix)]
#[test]
fn a_foreground_program_that_ignores_the_hangup_outlives_its_pane() -> TestResult {
    for end in [End::Kill, End::Drop] {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("program");
        let (pane, creator) = Pane::spawn(config("ignores", dir.path(), spec(&["/bin/sh", "-i"])))?;
        let client = Client::new(creator);
        type_line(&pane, &format!("(trap '' HUP; exec {})", sleeper(&file)))?;
        let program = Job::written_to(&file)?;
        assert_own_group(pane.pid(), program.pid())?;
        let shell = i32::try_from(pane.pid())?;
        // the `mv` that published the pid is of the job too, until the shell reaped it
        support::wait_for(
            "the program alone in the terminal's foreground",
            || Sweeper::live().foreground_job(shell),
            |job| *job == Some(vec![program.0]),
        );
        end_pane(pane, client, end)?;
        program.assert_lives_on(&format!("{end:?}: the program"));
    }
    Ok(())
}

/// A job that holds the PTY does not hold up the kill, and the server lets go of the PTY: the job's writes then fail.
/// A pane that waited for the PTY takes more than [`EXIT_GRACE`](ngterm_session::server::pane::EXIT_GRACE) in every
/// try, so one faster try is the proof, and a busy host can spoil the others.
#[cfg(unix)]
#[test]
fn a_kill_does_not_wait_for_a_background_job_that_holds_the_pty() -> TestResult {
    let mut fastest = Duration::MAX;
    for _ in 0..5 {
        let dir = tempfile::tempdir()?;
        let released = dir.path().join("released");
        let spec = script(&format!(
            "set -m; (trap '' HUP; exec 2>/dev/null; while echo held; do sleep 0.05; done; echo > '{}') & \
             echo \"started:$!:\"; while :; do sleep 0.1; done",
            released.display()
        ));
        let (pane, creator) = Pane::spawn(config("holder", dir.path(), spec))?;
        let mut client = Client::new(creator);
        client.expect_line("started:");
        let job = Job::of(descendant(&client.text())?)?;
        assert_own_group(pane.pid(), job.pid())?;
        client.expect("held");
        let start = Instant::now();
        end_pane(pane, client, End::Kill)?;
        fastest = fastest.min(start.elapsed());
        written(&released);
        assert_gone(job.pid());
        if fastest < ngterm_session::server::pane::EXIT_GRACE {
            return Ok(());
        }
    }
    panic!("the fastest kill took {fastest:?}");
}

/// A forced kill holds the `SIGKILL` for the grace while a member of the program's group lives on, so a member that
/// handles the hangup has the time to. The member let go of the PTY, so its end tells nothing of it.
#[cfg(unix)]
#[test]
fn a_forced_kill_gives_the_group_its_grace() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (pane, creator) = Pane::spawn(config("grace", dir.path(), stubborn_tree(false)))?;
    let mut client = Client::new(creator);
    client.expect_line("started:");
    let member = descendant(&client.text())?;
    assert_eq!(group_of(member)?, group_of(pane.pid())?);
    let start = Instant::now();
    pane.kill(true)?;
    let held = start.elapsed();
    client.finish();
    assert_gone(member);
    assert!(
        held >= ngterm_session::server::pane::KILL_GRACE,
        "the kill came {held:?} after the hangup, while a member of the group lived on"
    );
    Ok(())
}

#[test]
fn dropping_a_pane_ends_its_program() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (pane, creator) = Pane::spawn(config("dropped", dir.path(), tree()))?;
    let mut client = Client::new(creator);
    client.expect_line("started:");
    let descendant = descendant(&client.text())?;
    drop(pane);
    client.finish();
    assert_gone(descendant);
    Ok(())
}

#[test]
fn the_registry_holds_a_session_until_it_ends() -> TestResult {
    let dir = tempfile::tempdir()?;
    let panes = Panes::new();
    let (pane, creator) = panes.spawn(config("held", dir.path(), shell()))?;
    assert!(matches!(
        panes.spawn(config("held", dir.path(), shell())),
        Err(SpawnError::Exists(name)) if name == "held"
    ));
    assert_eq!(panes.names(), ["held"]);
    assert_eq!(panes.get("held").map(|held| held.pid()), Some(pane.pid()));
    assert!(pane.created_at() > 0);
    let mut client = Client::new(creator);
    quit(&pane)?;
    client.finish();
    let deadline = Instant::now() + PATIENCE;
    while !panes.is_empty() {
        assert!(
            Instant::now() < deadline,
            "the ended session stayed: {:?}",
            panes.names()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(panes.get("held").is_none());
    // the name is free again
    let (again, _creator) = panes.spawn(config("held", dir.path(), shell()))?;
    assert_eq!(panes.len(), 1);
    assert!(panes.remove("held").is_some());
    drop(again);
    assert!(panes.is_empty());
    Ok(())
}

#[test]
fn an_unstartable_program_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let panes = Panes::new();
    let missing = spec(&["ngterm-session-test-no-such-program"]);
    assert!(matches!(
        panes.spawn(config("missing", dir.path(), missing)),
        Err(SpawnError::Io(_))
    ));
    assert!(panes.is_empty());
}

/// A program with a descendant in its tree that prints `started:<descendant pid>:` and then waits for it.
fn tree() -> SessionSpec {
    if cfg!(windows) {
        spec(&[
            "powershell.exe",
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "$p = Start-Process -FilePath ping.exe -ArgumentList '-n','300','127.0.0.1' -NoNewWindow -PassThru; \
             Write-Output ('started:' + $p.Id + ':'); Wait-Process -Id $p.Id",
        ])
    } else {
        script("sleep 300 & echo \"started:$!:\"; wait")
    }
}

fn descendant(text: &str) -> TestResult<u32> {
    let pid = text
        .split("started:")
        .nth(1)
        .and_then(|rest| rest.split(':').next())
        .ok_or("no descendant pid in the output")?;
    Ok(pid.trim().parse()?)
}

/// The descendant `pid` ends (or is a zombie its new parent has yet to reap).
fn assert_gone(pid: u32) {
    let deadline = Instant::now() + PATIENCE;
    while alive(pid) {
        assert!(Instant::now() < deadline, "the descendant {pid} survived");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(unix)]
fn alive(pid: u32) -> bool {
    let pid = libc::pid_t::try_from(pid).unwrap_or(libc::pid_t::MAX);
    // SAFETY: probes a process id with signal 0; no memory is passed.
    let exists = unsafe { libc::kill(pid, 0) } == 0;
    exists && !is_zombie(pid)
}

#[cfg(target_os = "linux")]
fn is_zombie(pid: libc::pid_t) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|stat| stat.rsplit_once(") ").map(|(_, rest)| rest.starts_with('Z')))
        .unwrap_or(true)
}

#[cfg(all(unix, not(target_os = "linux")))]
fn is_zombie(pid: libc::pid_t) -> bool {
    std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .map_or(true, |out| String::from_utf8_lossy(&out.stdout).trim().starts_with('Z'))
}

#[cfg(windows)]
fn alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };
    // SAFETY: opens a process by id with query and wait rights; a null handle means it is gone.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE, 0, pid) };
    if handle.is_null() {
        return false;
    }
    // SAFETY: waits zero milliseconds on the handle opened above, then closes it.
    let running = unsafe { WaitForSingleObject(handle, 0) } == WAIT_TIMEOUT;
    // SAFETY: the handle was opened above and is closed once.
    unsafe { CloseHandle(handle) };
    running
}

/// A script that prints more rows than the screen holds, its terminal raw.
#[cfg(unix)]
const OLD_ROWS: &str = "stty raw -echo; i=0; while [ $i -lt 100 ]; do printf 'old-%s\r\n' $i; i=$((i+1)); done; ";
/// What a client that attaches now is shown.
#[cfg(unix)]
fn reattached(pane: &Pane) -> TestResult<String> {
    let mut client = Client::attach(pane)?;
    client.drain();
    Ok(whole_text(client.terminal.as_mut().ok_or("no snapshot")?))
}

#[cfg(unix)]
#[test]
fn a_clear_at_a_prompt_clears_the_session_and_every_client_and_asks_for_the_prompt_again() -> TestResult {
    let dir = tempfile::tempdir()?;
    let program = format!(
        "{OLD_ROWS}printf '\\033]133;A\\007ready> \\033]133;B\\007typed'; \
         key=$(dd bs=1 count=1 2>/dev/null | od -An -tx1); printf '\\rready> typed key:%s.' $key; sleep 60"
    );
    let (pane, creator) = Pane::spawn(config("clear", dir.path(), script(&program)))?;
    let mut leader = Client::new(creator);
    let mut other = Client::attach(&pane)?;
    leader.expect("typed");
    let revision = pane.revision();
    assert!(pane.clear(leader.id(), Clear::Screen));
    assert_ne!(pane.revision(), revision);
    leader.expect("key:0c.");
    other.expect("key:0c.");
    assert_eq!(screen(&pane), "ready> typed key:0c.");
    for client in [&mut leader, &mut other] {
        let terminal = client.terminal.as_mut().ok_or("no client terminal")?;
        assert_eq!(whole_text(terminal), "ready> typed key:0c.");
    }
    assert_eq!(reattached(&pane)?, "ready> typed key:0c.");
    Ok(())
}

#[cfg(unix)]
fn managed(nonce: &str, claim: bool) -> ngterm_session::protocol::Managed {
    ngterm_session::protocol::Managed {
        nonce: nonce.to_owned(),
        claim,
        reclaim: None,
    }
}

/// A viewer's own terminal, whose grid only the viewer changes.
#[cfg(unix)]
struct Viewer {
    client: Client,
    terminal: ngterm_ghostty_vt::Terminal,
    drawn: usize,
}

#[cfg(unix)]
impl Viewer {
    fn join(pane: &Pane, size: GridSize) -> TestResult<Self> {
        Ok(Self {
            client: Client::join(pane, size, None)?,
            terminal: ngterm_ghostty_vt::Terminal::new(size.cols, size.rows)?,
            drawn: 0,
        })
    }

    /// Draws the output up to `needle`.
    fn expect(&mut self, needle: &str) {
        self.client.expect(needle);
        for event in &self.client.events[self.drawn..] {
            if let ClientEvent::Snapshot { data, .. } | ClientEvent::Output { data, .. } = event {
                self.terminal.vt_write(data);
            }
        }
        self.drawn = self.client.events.len();
    }

    fn resize(&mut self, pane: &Pane, size: GridSize) -> TestResult {
        self.terminal.resize(size.cols, size.rows, 0, 0)?;
        pane.resize_client(self.client.id(), size);
        Ok(())
    }
}

#[cfg(unix)]
#[test]
fn a_clear_away_from_a_prompt_clears_the_same_rows_in_a_client_that_drew_at_another_grid() -> TestResult {
    let dir = tempfile::tempdir()?;
    let grid = |cols, rows| GridSize { cols, rows };
    let (tall, short, narrow) = (grid(SIZE.cols, 50), grid(SIZE.cols, 10), grid(20, SIZE.rows));
    // rows printed, the viewer's grid while they are, then the session's and the viewer's at the clear
    let cases = [
        (100, tall, SIZE, tall),
        (100, short, SIZE, short),
        // the old rows wrap in this viewer alone, so its cursor stands lower
        (5, narrow, SIZE, narrow),
        (100, tall, tall, tall),
        (100, short, SIZE, SIZE),
    ];
    for case in cases {
        let (count, drawn_at, session, viewer) = case;
        let program = format!(
            "stty raw -echo; printf 'ready'; dd bs=1 count=1 >/dev/null 2>&1; printf '\\r'; i=0; \
             while [ $i -lt {count} ]; do printf 'old-%040d\\r\\n' $i; i=$((i+1)); done; \
             printf '\\033[3A\\033[Klast'; dd bs=1 count=1 >/dev/null 2>&1; printf ' after.'; sleep 60"
        );
        let (pane, creator) = Pane::spawn(config("clear-grids", dir.path(), script(&program)))?;
        let mut leader = Client::new(creator);
        leader.expect("ready");
        let mut other = Viewer::join(&pane, drawn_at)?;
        assert!(pane.input(leader.id(), b"x")?);
        leader.expect("last");
        other.expect("last");
        pane.resize_client(leader.id(), session);
        other.resize(&pane, viewer)?;
        assert_eq!(pane.size(), session);
        assert!(pane.clear(leader.id(), Clear::Screen));
        assert!(pane.input(leader.id(), b"x")?);
        leader.expect("after.");
        other.expect("after.");
        let cleared = screen(&pane);
        assert!(cleared.starts_with("last after.\nold-"), "{cleared}");
        assert_eq!(cleared.lines().count(), 3, "{cleared}");
        assert_eq!(whole_text(&mut other.terminal), cleared, "{case:?}");
        assert_eq!(
            whole_text(leader.terminal.as_mut().ok_or("no terminal")?),
            cleared,
            "{case:?}"
        );
        assert_eq!(
            (leader.epoch, other.client.epoch),
            (1, 1),
            "what a client still answers counts after a clear"
        );
    }
    Ok(())
}

/// The session takes the grid of a client that leads by its clear, and the clear is done at that grid.
#[cfg(unix)]
#[test]
fn a_clear_that_takes_the_lead_is_drawn_at_the_grid_of_its_client() -> TestResult {
    let dir = tempfile::tempdir()?;
    let line = "0123456789".repeat(6);
    let program = format!("{OLD_ROWS}printf '{line}'; dd bs=1 count=1 >/dev/null 2>&1; printf ' after.'; sleep 60");
    let (pane, creator) = Pane::spawn(config("clear-lead", dir.path(), script(&program)))?;
    let mut leader = Client::new(creator);
    leader.expect(&line);
    let mut narrow = Viewer::join(&pane, GridSize { cols: 50, rows: 24 })?;
    assert!(pane.clear(narrow.client.id(), Clear::Screen));
    assert_eq!(pane.leader(), Some(narrow.client.id()));
    assert!(pane.input(narrow.client.id(), b"x")?);
    narrow.expect("after.");
    assert_eq!(screen(&pane), "0123456789 after.");
    assert_eq!(whole_text(&mut narrow.terminal), "0123456789 after.");
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_clear_inside_a_sequence_waits_for_its_end_and_keeps_the_output_after_it() -> TestResult {
    let dir = tempfile::tempdir()?;
    let program = format!(
        "{OLD_ROWS}printf 'last\\033[3'; dd bs=1 count=1 >/dev/null 2>&1; printf '1mafter-'; \
         printf 'key:%s.' $(dd bs=1 count=1 2>/dev/null | od -An -tx1); sleep 60"
    );
    let (pane, creator) = Pane::spawn(config("clear-cut", dir.path(), script(&program)))?;
    let mut client = Client::new(creator);
    client.expect("last");
    support::wait_for(
        "the cut sequence",
        || pane.with_terminal(|t| t.at_ground()),
        |ground| !ground,
    );
    assert!(pane.clear(client.id(), Clear::Screen));
    assert!(
        screen(&pane).contains("old-99"),
        "the clear waits for the end of the sequence"
    );
    // the input after the clear reaches the program, and no form feed goes ahead of it
    assert!(pane.input(client.id(), b"ab")?);
    client.expect("key:62.");
    assert_eq!(screen(&pane), "lastafter-key:62.");
    assert_eq!(
        whole_text(client.terminal.as_mut().ok_or("no terminal")?),
        "lastafter-key:62."
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_clear_under_a_full_screen_program_loses_no_row_and_one_before_it_stays_cleared() -> TestResult {
    let dir = tempfile::tempdir()?;
    let program = format!(
        "{OLD_ROWS}printf 'prompt'; dd bs=1 count=1 >/dev/null 2>&1; printf '\\033[?1049h\\033[Hfull'; \
         dd bs=1 count=1 >/dev/null 2>&1; printf '\\033[?1049lafter'; sleep 60"
    );
    for clear_first in [true, false] {
        let (pane, creator) = Pane::spawn(config("clear-full", dir.path(), script(&program)))?;
        let mut client = Client::new(creator);
        client.expect("prompt");
        if clear_first {
            assert!(pane.clear(client.id(), Clear::Screen));
        }
        assert!(pane.input(client.id(), b"x")?);
        client.expect("full");
        assert!(pane.clear(client.id(), Clear::Screen));
        assert_eq!(screen(&pane), "full");
        let mut viewer = Client::attach(&pane)?;
        assert!(pane.input(client.id(), b"x")?);
        viewer.expect("after");
        let below = whole_text(viewer.terminal.as_mut().ok_or("no snapshot")?);
        assert_eq!(below, screen(&pane));
        assert!(below.ends_with("promptafter"), "{below}");
        assert_eq!(below.contains("old-0\n"), !clear_first, "{below}");
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_client_whose_input_is_dropped_clears_nothing() -> TestResult {
    for clear in [Clear::Screen, Clear::Terminal] {
        let dir = tempfile::tempdir()?;
        let mut config = config("clear-follower", dir.path(), script(&format!("{OLD_ROWS}sleep 60")));
        config.managed = Some(managed("leader", true));
        let (pane, creator) = Pane::spawn(config)?;
        let mut leader = Client::new(creator);
        leader.expect("old-99");
        let follower = Client::join(&pane, SIZE, Some(&managed("follower", false)))?;
        assert!(!pane.clear(follower.id(), clear));
        assert!(screen(&pane).contains("old-0\n"));
        // an unmanaged client takes the lead by a clear, as by typing
        let typing = Client::attach(&pane)?;
        assert!(pane.clear(typing.id(), clear));
        assert_eq!(pane.leader(), Some(typing.id()));
        assert_eq!(screen(&pane), "");
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_reset_reaches_the_session_and_every_client_and_the_program_reads_nothing_for_it() -> TestResult {
    use ngterm_ghostty_vt::Mode;
    let dir = tempfile::tempdir()?;
    let program = format!(
        "{OLD_ROWS}printf '\\033]2;busy\\007\\033[?1049h\\033[?1002h\\033[?25l\\033[Hfull'; \
         printf 'key:%s.' $(dd bs=1 count=1 2>/dev/null | od -An -tx1); sleep 60"
    );
    let (pane, creator) = Pane::spawn(config("reset", dir.path(), script(&program)))?;
    let mut leader = Client::new(creator);
    leader.expect("full");
    let mut attached = Client::attach(&pane)?;
    let mut viewer = Viewer::join(&pane, GridSize { cols: 20, rows: 50 })?;
    let revision = pane.revision();
    assert!(pane.clear(leader.id(), Clear::Terminal));
    assert_ne!(pane.revision(), revision);
    assert_eq!(screen(&pane), "");
    let mut between = Client::attach(&pane)?;
    assert!(pane.input(leader.id(), b"k")?);
    leader.expect("key:6b.");
    attached.expect("key:6b.");
    between.expect("key:6b.");
    viewer.expect("key:6b.");
    let mut later = Client::attach(&pane)?;
    later.drain();

    let is_reset = |terminal: &mut ngterm_ghostty_vt::Terminal| {
        assert_eq!(whole_text(terminal), "key:6b.");
        assert!(!terminal.alternate_screen());
        assert!(!terminal.mode(Mode::dec(1002)) && terminal.mode(Mode::dec(25)));
    };
    pane.with_terminal(is_reset);
    is_reset(&mut viewer.terminal);
    for client in [&mut leader, &mut attached, &mut between, &mut later] {
        is_reset(client.terminal.as_mut().ok_or("no client terminal")?);
        assert_eq!(client.epoch, 1, "what a client still answers counts after a reset");
    }
    for client in [&between, &later] {
        let terminal = client.terminal.as_ref().ok_or("no client terminal")?;
        assert_eq!(terminal.title(), "busy", "a client that attaches after the reset");
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_reset_inside_a_sequence_is_done_at_once_and_the_sequence_goes_on() -> TestResult {
    let dir = tempfile::tempdir()?;
    let program = format!(
        "{OLD_ROWS}printf 'last\\033]2;ti'; dd bs=1 count=1 >/dev/null 2>&1; printf 'tle\\007after.'; sleep 60"
    );
    let (pane, creator) = Pane::spawn(config("reset-cut", dir.path(), script(&program)))?;
    let mut client = Client::new(creator);
    client.expect("last");
    support::wait_for(
        "the cut sequence",
        || pane.with_terminal(|t| t.at_ground()),
        |ground| !ground,
    );
    assert!(pane.clear(client.id(), Clear::Terminal));
    assert_eq!(screen(&pane), "");
    let mut between = Client::attach(&pane)?;
    assert!(pane.input(client.id(), b"x")?);
    support::wait_for("the output after it", || screen(&pane), |text| text == "after.");
    assert_eq!(pane.with_terminal(|terminal| terminal.title()), "title");
    for client in [&mut client, &mut between] {
        client.drain();
        let terminal = client.terminal.as_mut().ok_or("no client terminal")?;
        assert_eq!(
            (whole_text(terminal), terminal.title()),
            ("after.".to_owned(), "title".to_owned())
        );
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_reset_inside_a_sequence_that_no_client_can_be_told_waits_for_its_end() -> TestResult {
    let dir = tempfile::tempdir()?;
    let program = format!(
        "{OLD_ROWS}printf 'last'; dd bs=1 count=1 >/dev/null 2>&1; printf '\\033]2;a long ti'; \
         dd bs=1 count=1 >/dev/null 2>&1; printf 'tle\\007after.'; sleep 60"
    );
    let (pane, creator) = Pane::spawn(config("reset-long", dir.path(), script(&program)))?;
    let mut client = Client::new(creator);
    client.expect("last");
    pane.with_terminal(|terminal| terminal.set_continuation_limit(4))?;
    assert!(pane.input(client.id(), b"x")?);
    support::wait_for(
        "the long sequence",
        || pane.with_terminal(|t| ngterm_session::server::snapshot::cut_available(t)),
        |available| !available,
    );
    assert!(pane.clear(client.id(), Clear::Terminal));
    assert!(pane.clear(client.id(), Clear::Screen));
    assert!(screen(&pane).contains("old-99"));
    assert!(pane.input(client.id(), b"x")?);
    client.expect("after.");
    assert_eq!(screen(&pane), "after.");
    assert_eq!(whole_text(client.terminal.as_mut().ok_or("no terminal")?), "after.");
    Ok(())
}
