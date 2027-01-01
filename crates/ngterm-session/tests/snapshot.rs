//! Attaching to a running pane on real PTYs: the snapshot a client starts from, and the in-band resync of a client
//! that fell behind. Each client feeds what it is sent into a terminal of its own, as a client's would, which must
//! end where the session's terminal stands: scrollback, screen, styles and cursor. On every OS, except where noted:
//! the tests that need a program to write escape sequences of its own (an alternate screen, a sequence cut in two)
//! run on Unix, as Windows' pseudoconsole re-renders what a program writes; the snapshot's own unit tests cover those
//! on every OS.
//!
//! Every session gets the test's environment without the live ngterm's `NGTERM_*` and `AGTERM_*` variables,
//! and a namespace directory of its own (only named in its environment: no server runs).

#[expect(dead_code, reason = "the helpers serve the pane, lead and snapshot tests alike")]
mod support;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[cfg(unix)]
use ngterm_ghostty_vt::{CursorStyle, RenderState};
use ngterm_ghostty_vt::{Format, FormatExtras, FormatOptions, Region, Terminal};
use ngterm_session::protocol::{ClipboardStatus, DelegatedReply, DelegatedRequest, LeadRole, Managed};
use ngterm_session::server::clients::{ClientEvent, RecvError, ResyncBudget};
use ngterm_session::server::pane::{Pane, ResyncError};
use ngterm_session::server::snapshot::RESYNC_RESET;
use support::{Client, PATIENCE, SIZE, TestResult, config, quit, script, shell, tagged, type_line};

/// What a terminal shows: every row with its styles, scrollback included, the cursor and the active screen.
#[derive(Debug, Clone, PartialEq, Eq)]
struct View {
    rows: String,
    cursor: (u16, u16),
    alternate: bool,
}

fn view(terminal: &mut Terminal) -> View {
    let options = FormatOptions {
        format: Format::Vt,
        unwrap: false,
        trim: true,
        extras: FormatExtras::empty(),
    };
    let rows = terminal
        .format(Region::Screen, options)
        .ok()
        .flatten()
        .unwrap_or_default();
    View {
        rows: String::from_utf8_lossy(&rows).into_owned(),
        cursor: terminal.cursor(),
        alternate: terminal.alternate_screen(),
    }
}

/// Read `client` up to the session's output now and compare what its terminal shows with the session's own terminal,
/// at one offset: retried while the program is still writing.
fn assert_converged(pane: &Pane, client: &mut Client) -> TestResult<View> {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let offset = pane.offset();
        client.drain();
        while client.next < offset && Instant::now() < deadline {
            client.receive(Duration::from_millis(100));
        }
        let server = pane.with_terminal(view);
        if pane.offset() == offset && client.next == offset {
            let terminal = client.terminal.as_mut().ok_or("the client got no snapshot")?;
            let shown = view(terminal);
            assert_eq!(shown, server, "the client's terminal differs from the session's");
            return Ok(shown);
        }
        assert!(Instant::now() < deadline, "the session never settled");
    }
}

/// A program that prints `count` numbered lines, then a prompt, and waits for a line.
fn lines_then_prompt(count: usize) -> ngterm_session::protocol::SessionSpec {
    if cfg!(windows) {
        script(&format!(
            "(for /l %i in (1,1,{count}) do @echo line-%i) & set /p x=prompt^> "
        ))
    } else {
        script(&format!(
            "i=1; while [ $i -le {count} ]; do echo line-$i; i=$((i+1)); done; printf 'prompt> '; read x"
        ))
    }
}

#[test]
fn a_reattach_shows_the_scrollback_then_the_screen_with_the_cursor_in_place() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (pane, creator) = Pane::spawn(config("reattach", dir.path(), lines_then_prompt(60)))?;
    let mut first = Client::new(creator);
    first.expect("prompt>");
    assert!(pane.detach(first.id()));
    let mut later = Client::attach(&pane)?;
    later.receive(PATIENCE);
    assert!(
        matches!(later.events.first(), Some(ClientEvent::Snapshot { epoch: 1, .. })),
        "{:?}",
        later.events
    );
    let shown = assert_converged(&pane, &mut later)?;
    let plain = support::shown(shown.rows.as_bytes());
    assert!(plain.contains("line-1\r\n") || plain.contains("line-1\n"), "{plain:?}");
    assert!(plain.contains("line-60") && plain.contains("prompt>"), "{plain:?}");
    assert_eq!(shown.cursor.1, SIZE.rows - 1, "the prompt sits on the last row");
    assert!(
        shown.cursor.0 >= 7,
        "the cursor is after the prompt: {:?}",
        shown.cursor
    );
    type_line(&pane, "")?;
    later.finish();
    Ok(())
}

// Unix only: on Windows the pseudoconsole repaints after the resize.
#[cfg(unix)]
#[test]
fn a_new_leaders_snapshot_has_its_grid() -> TestResult {
    let dir = tempfile::tempdir()?;
    let program = script("printf '%0100d\\nprompt> ' 7; read x");
    let (pane, creator) = Pane::spawn(config("narrow", dir.path(), program))?;
    let mut wide = Client::new(creator);
    wide.expect("prompt>");
    let grid = ngterm_session::protocol::GridSize { cols: 40, rows: 10 };
    let mut narrow = Client::join(&pane, grid, Some(&managed("narrow", true)))?;
    narrow.receive(PATIENCE);
    let shown = assert_converged(&pane, &mut narrow)?;
    assert_eq!(shown.cursor, (8, 3), "after the prompt, below the line in three rows");
    type_line(&pane, "")?;
    narrow.finish();
    Ok(())
}

#[test]
fn a_reattach_shows_thousands_of_lines_of_scrollback() -> TestResult {
    const LINES: usize = 6000;
    let dir = tempfile::tempdir()?;
    let (pane, creator) = Pane::spawn(config("history", dir.path(), lines_then_prompt(LINES)))?;
    let mut first = Client::new(creator);
    first.expect("prompt>");
    assert!(pane.detach(first.id()));
    let mut later = Client::attach(&pane)?;
    later.receive(PATIENCE);
    let shown = assert_converged(&pane, &mut later)?;
    let kept = shown.rows.matches("line-").count();
    assert_eq!(kept, LINES, "the lines of the history a new client gets");
    type_line(&pane, "")?;
    later.finish();
    Ok(())
}

/// The rows of a client's terminal, at each of `sizes` in turn.
#[cfg(unix)]
fn rows_at(client: &mut Client, sizes: &[(u16, u16)]) -> TestResult<Vec<String>> {
    let terminal = client.terminal.as_mut().ok_or("no client terminal")?;
    sizes
        .iter()
        .map(|&(cols, rows)| {
            terminal.resize(cols, rows, 0, 0)?;
            Ok(view(terminal).rows)
        })
        .collect()
}

#[cfg(unix)]
#[test]
fn the_history_of_a_reattach_wraps_again_at_a_new_width() -> TestResult {
    let dir = tempfile::tempdir()?;
    let long = "words of a line that is longer than the window ".repeat(7);
    let program = script(&format!(
        "i=1; while [ $i -le 60 ]; do echo \"line-$i {long}\"; i=$((i+1)); done; printf 'prompt> '; read x"
    ));
    let (pane, creator) = Pane::spawn(config("wraps", dir.path(), program))?;
    let mut stayed = Client::new(creator);
    stayed.expect("prompt>");
    let mut later = Client::attach(&pane)?;
    assert_converged(&pane, &mut stayed)?;
    assert_converged(&pane, &mut later)?;
    let sizes = [(200, 30), (61, 30), (120, 30)];
    let expected = rows_at(&mut stayed, &sizes)?;
    for ((shown, expected), size) in rows_at(&mut later, &sizes)?.iter().zip(&expected).zip(sizes) {
        assert_eq!(shown, expected, "at {size:?}");
    }
    type_line(&pane, "")?;
    later.finish();
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_reattach_shows_the_cursor_that_the_program_set() -> TestResult {
    // each client is of a user whose `cursor-style` is an underline
    let configured = |mut client: Client, blink: Option<bool>| -> TestResult<Client> {
        let mut terminal = Terminal::new(SIZE.cols, SIZE.rows)?;
        terminal.set_default_cursor(CursorStyle::Underline, blink)?;
        client.terminal = Some(terminal);
        Ok(client)
    };
    let cursor = |client: &mut Client| -> TestResult<(CursorStyle, bool)> {
        let mut render = RenderState::new()?;
        render.update(client.terminal.as_mut().ok_or("no client terminal")?)?;
        let cursor = render.cursor().ok_or("no cursor")?;
        Ok((cursor.style, cursor.blinking))
    };
    for (index, (set, blink, expected)) in [
        ("", None, (CursorStyle::Underline, true)),
        ("\\033[6 q", None, (CursorStyle::Bar, false)),
        ("\\033[1 q", Some(false), (CursorStyle::Block, true)),
        ("\\033[?12l", None, (CursorStyle::Underline, false)),
        ("\\033[?12l", Some(true), (CursorStyle::Underline, true)),
        ("\\033[6 q\\033[0 q", Some(false), (CursorStyle::Underline, false)),
    ]
    .into_iter()
    .enumerate()
    {
        let dir = tempfile::tempdir()?;
        let program = script(&format!("printf '{set}prompt> '; read x"));
        let (pane, creator) = Pane::spawn(config(&format!("cursor-{index}"), dir.path(), program))?;
        let mut stayed = configured(Client::new(creator), blink)?;
        stayed.expect("prompt>");
        let mut later = configured(Client::attach(&pane)?, blink)?;
        later.receive(PATIENCE);
        assert_eq!(cursor(&mut stayed)?, expected, "{set:?} in the client that stayed");
        assert_eq!(cursor(&mut later)?, expected, "{set:?} in the client that came later");
        type_line(&pane, "")?;
        later.finish();
    }
    Ok(())
}

#[test]
fn a_session_with_no_output_yet_sends_an_empty_snapshot() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (pane, creator) = Pane::spawn(config("quiet", dir.path(), shell()))?;
    let mut creator = Client::new(creator);
    let mut later = Client::attach(&pane)?;
    for client in [&mut creator, &mut later] {
        client.receive(PATIENCE);
        assert!(
            matches!(
                client.events.first(),
                Some(ClientEvent::Snapshot { epoch: 1, offset: 0, data, .. }) if data.is_empty()
            ),
            "{:?}",
            client.events
        );
    }
    quit(&pane)?;
    creator.finish();
    later.finish();
    Ok(())
}

#[cfg(unix)]
#[test]
fn an_alternate_screen_app_comes_back_on_its_screen() -> TestResult {
    let dir = tempfile::tempdir()?;
    let app = script(
        "i=1; while [ $i -le 60 ]; do echo line-$i; i=$((i+1)); done; printf 'before> '; \
         printf '\\033[?1049h\\033[H\\033[2Jfull screen\\033[5;10H\\033[7mhere\\033[0m'; read x; \
         printf '\\033[?1049lafter'; read x",
    );
    let (pane, creator) = Pane::spawn(config("alternate", dir.path(), app))?;
    let mut first = Client::new(creator);
    first.expect("here");
    let mut later = Client::attach(&pane)?;
    let shown = assert_converged(&pane, &mut later)?;
    assert!(shown.alternate, "the client is on the alternate screen");
    assert_eq!(shown.cursor, (13, 4));
    // its exit shows the shell's screen again, and the scrollback above it
    type_line(&pane, "")?;
    later.expect("after");
    let shown = assert_converged(&pane, &mut later)?;
    assert!(!shown.alternate);
    let plain = support::shown(shown.rows.as_bytes());
    assert!(plain.contains("line-1\r\n") && plain.contains("line-60"), "{plain:?}");
    assert!(plain.ends_with("before> after"), "{plain:?}");
    type_line(&pane, "")?;
    later.finish();
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_cut_mid_sequence_is_restored() -> TestResult {
    let dir = tempfile::tempdir()?;
    // the program stops inside a CSI, then finishes it once a line comes
    let cut = script("printf 'plain \\033[3'; read x; printf '1mRED\\033[0m done'; read y");
    let (pane, creator) = Pane::spawn(config("cut", dir.path(), cut))?;
    let mut first = Client::new(creator);
    let deadline = Instant::now() + PATIENCE;
    while pane.offset() < b"plain \x1b[3".len() as u64 {
        assert!(Instant::now() < deadline, "the program never wrote its half sequence");
        first.receive(Duration::from_millis(50));
    }
    let mut later = Client::attach(&pane)?;
    later.receive(PATIENCE);
    let Some(ClientEvent::Snapshot { data, .. }) = later.events.first() else {
        panic!("no snapshot first: {:?}", later.events);
    };
    assert!(
        data.ends_with(b"\x1b[3"),
        "the snapshot hands the cut sequence on: {data:?}"
    );
    type_line(&pane, "")?;
    later.expect("done");
    let shown = assert_converged(&pane, &mut later)?;
    assert!(
        shown.rows.contains("38;5;1mRED"),
        "the cut sequence styled what followed: {:?}",
        shown.rows
    );
    type_line(&pane, "")?;
    later.finish();
    Ok(())
}

/// A C1 CSI aborts the APC across PTY reads; the attach must replay the fresh CSI instead of the APC.
#[cfg(unix)]
#[test]
fn an_attach_after_a_c1_restart_resumes_the_replacement_sequence() -> TestResult {
    let dir = tempfile::tempdir()?;
    let app = script("printf '\\033_hello\\2333'; read x; printf '1mRED\\033[0m done'; read y");
    let (pane, creator) = Pane::spawn(config("c1-cut", dir.path(), app))?;
    let mut first = Client::new(creator);
    let deadline = Instant::now() + PATIENCE;
    while pane.offset() < b"\x1b_hello\x9b3".len() as u64 {
        assert!(Instant::now() < deadline, "the program never reached its C1 cut");
        first.receive(Duration::from_millis(50));
    }
    let mut later = Client::attach(&pane)?;
    later.receive(PATIENCE);
    let Some(ClientEvent::Snapshot { data, .. }) = later.events.first() else {
        panic!("no snapshot first: {:?}", later.events);
    };
    assert!(data.ends_with(b"\x1b[3"), "{data:?}");
    type_line(&pane, "")?;
    later.expect("done");
    let shown = assert_converged(&pane, &mut later)?;
    assert!(shown.rows.contains("38;5;1mRED"), "{:?}", shown.rows);
    assert!(!shown.rows.contains("hello"));
    type_line(&pane, "")?;
    later.finish();
    Ok(())
}

#[cfg(unix)]
#[test]
fn without_a_cut_an_attach_waits_then_fails_without_harm() -> TestResult {
    use ngterm_session::server::pane::AttachError;
    use ngterm_session::server::snapshot::SnapshotError;

    let dir = tempfile::tempdir()?;
    // a title longer than the terminal hands on, left open until a line comes
    let open = script(
        "printf '\\033]2;'; i=0; while [ $i -lt 20 ]; do printf xxxxxxxxxx; i=$((i+1)); done; read x; printf '\\007ok'; read y",
    );
    let mut config = config("open", dir.path(), open);
    config.continuation_limit = 64;
    config.snapshot_wait = WAIT;
    config.managed = Some(managed("creator", false));
    let (pane, creator) = Pane::spawn(config)?;
    let mut creator = Client::new(creator);
    let deadline = Instant::now() + PATIENCE;
    while pane.offset() < 204 {
        assert!(Instant::now() < deadline, "the program never wrote its title");
        creator.receive(Duration::from_millis(50));
    }
    let started = Instant::now();
    let refused = pane.try_attach(SIZE, Some(&managed("claimer", true)));
    assert!(started.elapsed() >= WAIT, "it waited for a cut");
    assert_eq!(
        refused.err(),
        Some(AttachError::Unavailable(SnapshotError::Unavailable)),
    );
    assert_eq!(pane.clients(), 1, "nothing was attached");
    assert_eq!(pane.leader(), Some(creator.id()), "the claim changed nothing");
    // a cut that comes within the wait lets an attach through
    let offset = std::thread::scope(|scope| -> TestResult<u64> {
        let attach = scope.spawn(|| pane.try_attach(SIZE, None).map(|attached| attached.offset));
        std::thread::sleep(WAIT / 10);
        type_line(&pane, "")?;
        Ok(attach.join().map_err(|_| "the attach panicked")??)
    })?;
    assert!(offset > 204, "the attach came after the title's end");
    creator.expect("ok");
    type_line(&pane, "")?;
    creator.finish();
    Ok(())
}

/// How long the open-title session's attaches wait for a cut.
#[cfg(unix)]
const WAIT: Duration = Duration::from_secs(2);

fn managed(nonce: &str, claim: bool) -> Managed {
    Managed {
        nonce: nonce.to_owned(),
        claim,
        reclaim: None,
    }
}

/// The lines a flood chunk prints, each about 60 bytes: one chunk fits in the tests' 16 KiB client queue, two do not.
const FLOOD_LINES: usize = 150;

/// The file under `dir` holding [`FLOOD_LINES`] numbered lines, written when missing.
fn flood_lines(dir: &Path) -> TestResult<PathBuf> {
    let path = dir.join("flood.txt");
    if !path.exists() {
        let newline = if cfg!(windows) { "\r\n" } else { "\n" };
        let x = "x".repeat(50);
        let mut lines = String::new();
        for i in 1..=FLOOD_LINES {
            write!(lines, "line-{i}-{x}{newline}")?;
        }
        std::fs::write(&path, lines)?;
    }
    Ok(path)
}

/// The line that makes [`shell`] print the flood file `lines`, then [`flood_end`] of `chunk` (which the echoed line
/// does not hold). One command prints the lines: cmd titles its console with every command it runs, an `echo` in a
/// loop too, and `ConPTY` passes each title on (an OSC of about 110 bytes), which took a chunk printed by a loop past
/// the queue on Windows.
fn flood(lines: &Path, chunk: usize) -> String {
    let lines = lines.display();
    if cfg!(windows) {
        format!("type \"{lines}\" & echo chunk-{chunk}^-end")
    } else {
        format!("cat '{lines}'; echo chunk-{chunk}\"\"-end")
    }
}

fn flood_end(chunk: usize) -> String {
    format!("chunk-{chunk}-end")
}

/// Flood the session with `chunks` (of the flood file under `dir`), each read by `watcher` before the next is asked
/// for, while the client that is to fall behind reads nothing. On Windows the next chunk also waits for `cmd`'s prompt
/// after the last one's end: the console drops a line typed before `cmd` reads again (the end's echo is not yet the
/// prompt). The watcher's queue is thus empty but for the prompt when a chunk starts, and one chunk fits in it,
/// however late the watcher reads. Every client's queue has taken what the watcher read by the return
/// ([`queued_for_all`]).
fn flood_past(pane: &Pane, watcher: &mut Client, dir: &Path, chunks: std::ops::RangeInclusive<usize>) -> TestResult {
    let lines = flood_lines(dir)?;
    for chunk in chunks {
        type_line(pane, &flood(&lines, chunk))?;
        watcher.expect(&flood_end(chunk));
        if cfg!(windows) {
            expect_prompt_after(watcher, &flood_end(chunk));
        }
    }
    queued_for_all(pane);
    Ok(())
}

/// Wait until the read a client last received is queued for every other client too. The pane queues a read for one
/// client after another under its lock, and a client reads its queue without that lock: one may hold a read the
/// pane has not yet queued for the next, whose queue then overflows only later. Taking the pane's lock waits it out.
fn queued_for_all(pane: &Pane) {
    let _ = pane.offset();
}

/// Wait for `cmd`'s prompt (its `>`) after the last `needle` in `client`'s output, before anything else is typed.
fn expect_prompt_after(client: &mut Client, needle: &str) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let text = client.text();
        let after = text.rsplit_once(needle).map_or("", |(_, after)| after);
        if after.contains('>') {
            return;
        }
        assert!(
            Instant::now() < deadline && client.exit.is_none(),
            "no prompt after {needle:?}: {after:?}"
        );
        client.receive(Duration::from_millis(100));
    }
}

/// A session of [`shell`] whose managed creator, given a 16 KiB queue and `budget`, leads it, with a watcher
/// attached.
fn slow_session(name: &str, dir: &tempfile::TempDir, budget: ResyncBudget) -> TestResult<(Pane, Client, Client)> {
    let mut config = config(name, dir.path(), shell());
    config.client_queue_limit = 16 * 1024;
    config.resync_budget = budget;
    config.managed = Some(managed("slow", true));
    let (pane, creator) = Pane::spawn(config)?;
    let watcher = Client::attach(&pane)?;
    Ok((pane, Client::new(creator), watcher))
}

#[test]
fn a_slow_client_is_resynced_in_band_and_keeps_its_role() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (pane, mut slow, mut watcher) = slow_session("resync", &dir, ResyncBudget::default())?;
    flood_past(&pane, &mut watcher, dir.path(), 1..=3)?;
    slow.drain();
    assert!(
        matches!(
            slow.events.as_slice(),
            [
                ClientEvent::Role {
                    role: LeadRole::Leader,
                    generation: 1
                },
                ClientEvent::Overflowed { offset: 0 }
            ]
        ),
        "its role stayed, what it was not sent went: {:?}",
        slow.events
    );
    pane.resync(slow.id())?;
    slow.receive(PATIENCE);
    let Some(ClientEvent::Snapshot { epoch, data, .. }) = slow.events.last() else {
        panic!("no snapshot after the resync: {:?}", slow.events);
    };
    assert_eq!(*epoch, 2, "its first snapshot's epoch was replaced, never sent");
    assert!(data.starts_with(RESYNC_RESET));
    assert!(pane.accepts_reply(slow.id(), 2));
    assert!(
        !pane.accepts_reply(slow.id(), 1),
        "an answer of the superseded epoch is dropped"
    );
    // a resync of a client that did not overflow does nothing
    pane.resync(slow.id())?;
    assert_eq!(slow.epoch, 2);
    type_line(&pane, &tagged("after"))?;
    slow.expect("got:after");
    let shown = assert_converged(&pane, &mut slow)?;
    assert!(support::shown(shown.rows.as_bytes()).contains(&flood_end(3)));
    assert_eq!(pane.role(slow.id()), Some(LeadRole::Leader), "it kept the lead");
    assert_eq!(slow.roles(), [(LeadRole::Leader, 1)], "and was told no other role");
    quit(&pane)?;
    slow.finish();
    watcher.finish();
    Ok(())
}

#[test]
fn a_client_past_its_resync_budget_is_disconnected() -> TestResult {
    let dir = tempfile::tempdir()?;
    let budget = ResyncBudget {
        resyncs: 1,
        window: Duration::from_secs(3600),
    };
    let (pane, mut slow, mut watcher) = slow_session("budget", &dir, budget)?;
    flood_past(&pane, &mut watcher, dir.path(), 1..=3)?;
    pane.resync(slow.id())?;
    // it still reads nothing: the resync's snapshot is dropped unsent with the rest
    flood_past(&pane, &mut watcher, dir.path(), 4..=6)?;
    assert_eq!(pane.resync(slow.id()), Err(ResyncError::OverBudget));
    assert_eq!(pane.clients(), 1, "only the watcher is left");
    assert_eq!(pane.role(slow.id()), None);
    assert_ne!(pane.leader(), Some(slow.id()), "it left the lead");
    while slow.receive(Duration::ZERO) {}
    assert_eq!(slow.subscription.try_recv(), Err(RecvError::Closed));
    assert!(
        !slow
            .events
            .iter()
            .any(|event| matches!(event, ClientEvent::Output { .. } | ClientEvent::Snapshot { .. })),
        "{:?}",
        slow.events
    );
    assert_eq!(pane.resync(slow.id()), Err(ResyncError::Detached));
    quit(&pane)?;
    watcher.finish();
    assert_eq!(pane.resync(slow.id()), Err(ResyncError::Ended));
    Ok(())
}

/// The slow client's events after its role: its overflow, the session's last snapshot (epoch 2, its first dropped
/// unsent) and the exit; its terminal then shows the session's final one.
fn assert_last_snapshot(pane: &Pane, slow: &mut Client) -> TestResult {
    let events: Vec<_> = slow
        .events
        .iter()
        .filter(|event| !matches!(event, ClientEvent::Role { .. }))
        .collect();
    let [
        ClientEvent::Overflowed { .. },
        ClientEvent::Snapshot { epoch: 2, data, .. },
        ClientEvent::Exit(_),
    ] = events.as_slice()
    else {
        return Err(format!("no last snapshot between the overflow and the exit: {:?}", slow.events).into());
    };
    assert!(data.starts_with(RESYNC_RESET));
    let terminal = slow.terminal.as_mut().ok_or("the client got no snapshot")?;
    assert_eq!(view(terminal), pane.with_terminal(view));
    Ok(())
}

#[test]
fn a_client_behind_when_the_session_ends_gets_its_last_snapshot_before_the_exit() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (pane, mut slow, mut watcher) = slow_session("last", &dir, ResyncBudget::default())?;
    flood_past(&pane, &mut watcher, dir.path(), 1..=3)?;
    quit(&pane)?;
    watcher.finish();
    // its writer comes to the overflow only after the end: no resync then, the last snapshot is queued instead
    assert_eq!(pane.resync(slow.id()), Err(ResyncError::Ended));
    slow.finish();
    assert_last_snapshot(&pane, &mut slow)?;
    let terminal = slow.terminal.as_mut().ok_or("no terminal")?;
    assert!(support::shown(view(terminal).rows.as_bytes()).contains(&flood_end(3)));
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_session_ending_while_a_resync_waits_for_a_cut_gives_the_last_snapshot() -> TestResult {
    use ngterm_session::server::snapshot;

    let dir = tempfile::tempdir()?;
    let mut config = config("waiting", dir.path(), shell());
    config.client_queue_limit = 16 * 1024;
    config.continuation_limit = 64;
    config.snapshot_wait = PATIENCE;
    let (pane, creator) = Pane::spawn(config)?;
    let (mut slow, mut watcher) = (Client::new(creator), Client::attach(&pane)?);
    flood_past(&pane, &mut watcher, dir.path(), 1..=3)?;
    // a title longer than the terminal hands on, left open: no cut until the program ends (the shell's `read` takes
    // the doubled backslash for one)
    type_line(
        &pane,
        "printf '\\\\033]2;'; i=0; while [ $i -lt 20 ]; do printf xxxxxxxxxx; i=$((i+1)); done; read x; exit 3",
    )?;
    let id = slow.id();
    let deadline = Instant::now() + PATIENCE;
    while pane.with_terminal(|terminal| snapshot::cut_available(terminal)) {
        assert!(
            Instant::now() < deadline,
            "the program never wrote its title: {:?}",
            String::from_utf8_lossy(&watcher.output[watcher.output.len().saturating_sub(400)..])
        );
        watcher.receive(Duration::from_millis(50));
    }
    std::thread::scope(|scope| -> TestResult {
        let resync = scope.spawn(|| pane.resync(id));
        std::thread::sleep(Duration::from_millis(300));
        assert!(!resync.is_finished(), "the resync waits for a cut");
        type_line(&pane, "")?;
        assert_eq!(
            resync.join().map_err(|_| "the resync panicked")?,
            Err(ResyncError::Ended)
        );
        Ok(())
    })?;
    assert_eq!(slow.finish(), watcher.finish());
    assert_last_snapshot(&pane, &mut slow)?;
    Ok(())
}

// -- the clipboard writes a client that fell behind gets back

/// A session of [`shell`] whose managed creator leads it and so owns its clipboard writes, keeping up, with a client
/// attached that is to fall behind; both are given a 16 KiB queue.
fn clipboard_session(name: &str, dir: &tempfile::TempDir) -> TestResult<(Pane, Client, Client)> {
    let mut config = config(name, dir.path(), shell());
    config.client_queue_limit = 16 * 1024;
    config.managed = Some(managed("owner", true));
    let (pane, creator) = Pane::spawn(config)?;
    let slow = Client::attach(&pane)?;
    Ok((pane, slow, Client::new(creator)))
}

/// The clipboard writes delegated to `owner` so far: id and epoch.
fn delegated_writes(owner: &Client) -> Vec<(u64, u64)> {
    owner
        .events
        .iter()
        .filter_map(|event| match event {
            ClientEvent::Delegated {
                id,
                epoch,
                request: DelegatedRequest::ClipboardWrite { .. },
                ..
            } => Some((*id, *epoch)),
            _ => None,
        })
        .collect()
}

/// Complete, as `owner`'s native clipboard would, the clipboard write delegated to it after its first `before`: the
/// session keeps for a client that fell behind only the writes the owner completed, and holds its output till then.
fn complete_write(pane: &Pane, owner: &mut Client, before: usize) {
    let deadline = Instant::now() + PATIENCE;
    while delegated_writes(owner).len() <= before {
        assert!(
            Instant::now() < deadline,
            "no clipboard write delegated: {:?}",
            owner.events
        );
        owner.receive(Duration::from_millis(100));
    }
    let (id, epoch) = delegated_writes(owner)[before];
    let done = DelegatedReply::ClipboardWrite {
        status: ClipboardStatus::Success,
        remember: false,
    };
    assert!(
        pane.answer(owner.id(), id, epoch, done),
        "the write was not the owner's to complete"
    );
}

/// Print `write` into the session and complete it as `owner`.
fn print_completed(pane: &Pane, owner: &mut Client, write: &[u8]) -> TestResult {
    let before = delegated_writes(owner).len();
    pane.print(write)?;
    complete_write(pane, owner, before);
    Ok(())
}

/// The OSC 52 write of `text` to the clipboard `name` (`c`, `s` or `p`), as `ngtermctl clipboard set` prints one.
fn clipboard_write(name: char, text: &str) -> Vec<u8> {
    use base64::Engine as _;
    format!(
        "\x1b]52;{name};{}\x07",
        base64::engine::general_purpose::STANDARD.encode(text)
    )
    .into_bytes()
}

/// The bytes the snapshot `data` carries between its reset and its own state: what the client got back.
fn recovered(data: &[u8]) -> TestResult<Vec<u8>> {
    let after = data
        .strip_prefix(RESYNC_RESET)
        .ok_or("the snapshot does not start with its reset")?;
    let mut recovered = Vec::new();
    let mut rest = after;
    while let Some(write) = rest.strip_prefix(b"\x1b]52;") {
        let end = write.iter().position(|byte| *byte == 0x07).ok_or("an unended write")?;
        recovered.extend_from_slice(&rest[..=(5 + end)]);
        rest = &write[end + 1..];
    }
    Ok(recovered)
}

/// The last snapshot the client received.
fn last_snapshot(client: &Client) -> TestResult<Vec<u8>> {
    client
        .events
        .iter()
        .rev()
        .find_map(|event| match event {
            ClientEvent::Snapshot { data, .. } => Some(data.clone()),
            _ => None,
        })
        .ok_or_else(|| format!("no snapshot: {:?}", client.events).into())
}

#[test]
fn a_resync_gives_a_client_each_clipboards_latest_write_it_missed() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (pane, mut slow, mut watcher) = clipboard_session("clipboard", &dir)?;
    // printed while it read nothing yet, then overwritten while it was behind: only the latest is its to get
    print_completed(&pane, &mut watcher, &clipboard_write('c', "first"))?;
    flood_past(&pane, &mut watcher, dir.path(), 1..=2)?;
    print_completed(&pane, &mut watcher, &clipboard_write('c', "latest"))?;
    print_completed(&pane, &mut watcher, &clipboard_write('p', "primary"))?;
    flood_past(&pane, &mut watcher, dir.path(), 3..=3)?;
    slow.drain();
    pane.resync(slow.id())?;
    slow.receive(PATIENCE);
    let mut expected = clipboard_write('c', "latest");
    expected.extend(clipboard_write('p', "primary"));
    assert_eq!(
        String::from_utf8_lossy(&recovered(&last_snapshot(&slow)?)?),
        String::from_utf8_lossy(&expected),
        "each clipboard's latest, in the order they were written"
    );
    // the client that kept up was sent each write once, as printed, and a later attach's snapshot carries none
    let sent = String::from_utf8_lossy(&watcher.output).into_owned();
    for text in ["first", "latest", "primary"] {
        let write = String::from_utf8(clipboard_write(if text == "primary" { 'p' } else { 'c' }, text))?;
        assert_eq!(sent.matches(&write).count(), 1, "{write:?} in {sent:?}");
    }
    let mut later = Client::attach(&pane)?;
    later.receive(PATIENCE);
    let fresh = last_snapshot(&later)?;
    assert!(!fresh.starts_with(RESYNC_RESET) && !fresh.windows(5).any(|window| window == b"\x1b]52;"));
    // the resynced client reads on from its snapshot
    type_line(&pane, &tagged("after"))?;
    slow.expect("got:after");
    quit(&pane)?;
    for client in [&mut slow, &mut watcher, &mut later] {
        client.finish();
    }
    Ok(())
}

#[test]
fn a_resync_snapshot_dropped_unsent_leaves_the_missed_writes_to_the_next() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (pane, mut slow, mut watcher) = clipboard_session("redrop", &dir)?;
    flood_past(&pane, &mut watcher, dir.path(), 1..=2)?;
    print_completed(&pane, &mut watcher, &clipboard_write('c', "missed"))?;
    pane.resync(slow.id())?;
    // the resync's snapshot is dropped unsent with the flood after it
    flood_past(&pane, &mut watcher, dir.path(), 3..=4)?;
    slow.drain();
    pane.resync(slow.id())?;
    slow.receive(PATIENCE);
    assert_eq!(recovered(&last_snapshot(&slow)?)?, clipboard_write('c', "missed"));
    quit(&pane)?;
    slow.finish();
    watcher.finish();
    Ok(())
}

#[test]
fn a_client_behind_when_the_session_ends_gets_the_writes_it_missed_in_its_last_snapshot() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (pane, mut slow, mut watcher) = clipboard_session("lastclip", &dir)?;
    flood_past(&pane, &mut watcher, dir.path(), 1..=2)?;
    print_completed(&pane, &mut watcher, &clipboard_write('s', "selected"))?;
    quit(&pane)?;
    watcher.finish();
    slow.finish();
    assert_last_snapshot(&pane, &mut slow)?;
    assert_eq!(recovered(&last_snapshot(&slow)?)?, clipboard_write('s', "selected"));
    Ok(())
}

/// The program's own clipboard writes are kept as printed ones are (a Unix program: Windows' pseudoconsole keeps OSC
/// 52 to itself).
#[cfg(unix)]
#[test]
fn a_programs_own_clipboard_write_is_given_back_too() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (pane, mut slow, mut watcher) = clipboard_session("programclip", &dir)?;
    flood_past(&pane, &mut watcher, dir.path(), 1..=2)?;
    // "bW9pbg==" is "moin"; then a line the watcher waits for (the shell's `read` takes a doubled backslash for one)
    let before = delegated_writes(&watcher).len();
    type_line(&pane, "printf '\\\\033]52;c;bW9pbg==\\\\007'; echo written\"\"-now")?;
    complete_write(&pane, &mut watcher, before);
    watcher.expect("written-now");
    slow.drain();
    pane.resync(slow.id())?;
    slow.receive(PATIENCE);
    assert_eq!(recovered(&last_snapshot(&slow)?)?, clipboard_write('c', "moin"));
    quit(&pane)?;
    slow.finish();
    watcher.finish();
    Ok(())
}
