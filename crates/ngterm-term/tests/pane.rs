#![cfg(feature = "local")]
//! The pane against real PTYs and real children: output reaches the screen, effects become events in stream order,
//! clipboard reads are answered through the PTY, the exit status and resizes reach their ends, and the error paths
//! (spawn failure, a closed PTY, a full input queue) report instead of hanging; a password prompt shows in the PTY's
//! modes.
//!
//! Unix only: the children are POSIX shell scripts whose output the tests pin byte for byte, which Windows'
//! pseudoconsole re-renders; `platform.rs` runs a pane's launch, echo, resize, exit, selection and search there.
#![cfg(unix)]

mod support;

#[path = "support/redraw.rs"]
mod redraw;

use std::time::{Duration, Instant};

use ngterm_core::ghostty_config::binds::{Mods, PhysicalKey};
use ngterm_term::{
    ClipboardAnswer, ClipboardContent, ClipboardLocation, ClipboardWrite, ColorScheme, Frame, GridSize, HeldInput,
    KeyInput, Pane, PaneCommand, PaneConfig, PaneError, PaneEvent, Progress, ReadScope, Rgb,
};
use support::{Fixture, SIZE, TestResult, spawn, spawn_with, wait_events, wait_file, wait_file_containing, wait_text};

fn exited(events: &[PaneEvent]) -> bool {
    events.iter().any(|event| matches!(event, PaneEvent::Exited(_)))
}

#[test]
fn printf_output_reaches_the_screen() {
    let fixture = spawn("printf 'hello\\r\\nworld'; exec sleep 5").unwrap();
    let frame = wait_text(&fixture.pane, "world");
    assert_eq!(frame.lines()[..2], ["hello", "world"]);
    assert_eq!(frame.cols, SIZE.cols);
    assert_eq!(frame.rows.len(), usize::from(SIZE.rows));
}

#[test]
fn osc_sequences_and_bel_become_events_in_stream_order() {
    let fixture = spawn(concat!(
        "printf '\\033]2;my title\\007\\033]7;file://host/tmp/x\\033\\\\'; ",
        "printf '\\033]9;hello\\007\\033]777;notify;T;B\\007\\033]9;4;1;50\\007\\007'; ",
        "printf '\\033]52;p;Y29weQ==\\007'"
    ))
    .unwrap();
    let events: Vec<_> = wait_events(&fixture.pane, exited)
        .into_iter()
        .filter(|event| !matches!(event, PaneEvent::Exited(_)))
        .collect();
    assert_eq!(
        events,
        [
            PaneEvent::Title("my title".to_owned()),
            PaneEvent::Pwd("file://host/tmp/x".to_owned()),
            PaneEvent::Notification {
                title: String::new(),
                body: "hello".to_owned(),
            },
            PaneEvent::Notification {
                title: "T".to_owned(),
                body: "B".to_owned(),
            },
            PaneEvent::Progress(Progress::Set(50)),
            PaneEvent::Bell,
            PaneEvent::ClipboardWrite(ClipboardWrite {
                id: 1,
                name: String::new(),
                granted: false,
                can_remember: false,
                permission_scope: ngterm_term::ClipboardPermissionScope::Osc52,
                location: ClipboardLocation::Primary,
                contents: vec![ClipboardContent {
                    mime: "text/plain".to_owned(),
                    data: b"copy".to_vec(),
                }],
            }),
        ]
    );
}

/// Ghostty's RIS ends the progress report and tells the surface neither a title nor a directory.
#[test]
fn a_programs_reset_keeps_the_title_and_the_directory_that_the_app_was_told() {
    let fixture = spawn(concat!(
        "printf '\\033]2;kept\\007\\033]7;file://host/tmp/x\\033\\\\\\033]9;4;1;50\\007'; ",
        "printf '\\033c\\007'"
    ))
    .unwrap();
    let events: Vec<_> = wait_events(&fixture.pane, exited)
        .into_iter()
        .filter(|event| !matches!(event, PaneEvent::Exited(_) | PaneEvent::ProgramStatus(_)))
        .collect();
    assert_eq!(
        events,
        [
            PaneEvent::Title("kept".to_owned()),
            PaneEvent::Pwd("file://host/tmp/x".to_owned()),
            PaneEvent::Progress(Progress::Set(50)),
            PaneEvent::Progress(Progress::Remove),
            PaneEvent::Bell,
        ]
    );
}

/// 5,000 copies of one title, then a different one (upstream's #911 title flood).
const TITLE_FLOOD: &str = "awk 'BEGIN { for (i = 0; i < 5000; i++) printf \"\\033]2;spam\\007\"; \
                           printf \"\\033]2;last\\007done\" }'; exec sleep 5";

fn titles(events: &[PaneEvent]) -> Vec<&str> {
    events
        .iter()
        .filter_map(|event| match event {
            PaneEvent::Title(title) => Some(title.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn only_the_last_title_of_a_flood_waits() {
    let fixture = spawn(TITLE_FLOOD).unwrap();
    // nothing drains the events while the flood runs
    wait_text(&fixture.pane, "done");
    assert_eq!(titles(&fixture.pane.take_events()), ["last"]);
}

#[test]
fn a_flood_that_does_not_merge_comes_in_batches_and_whole_before_the_exit() {
    const COUNT: usize = 20_000;
    let flood = format!(
        "awk 'BEGIN {{ for (i = 0; i < {COUNT}; i++) printf \"\\033]9;n%d\\007\", i }}'; printf '\\033]2;last\\007'; exit 3"
    );
    let fixture = spawn(&flood).unwrap();
    let mut largest = 0;
    let deadline = Instant::now() + support::DEADLINE;
    let mut events = Vec::new();
    while !exited(&events) {
        let taken = fixture.pane.take_events();
        largest = largest.max(taken.len());
        events.extend(taken);
        assert!(Instant::now() < deadline, "timed out after {} events", events.len());
    }
    assert!(largest <= 1024, "{largest}");
    let notification = |n: usize| PaneEvent::Notification {
        title: String::new(),
        body: format!("n{n}"),
    };
    assert!(events[..COUNT].iter().cloned().eq((0..COUNT).map(notification)));
    assert_eq!(events[COUNT], PaneEvent::Title("last".to_owned()));
    assert_eq!(events.len(), COUNT + 2, "the exit comes last");
}

#[test]
fn a_title_flood_drained_as_it_runs_gives_a_few_events_and_the_last_title() {
    let fixture = spawn(TITLE_FLOOD).unwrap();
    let events = wait_events(&fixture.pane, |events| titles(events).last() == Some(&"last"));
    let titles = titles(&events);
    assert!(
        titles.len() < 500,
        "a drained queue readmits the title, never each write: {} events",
        titles.len()
    );
    assert!(titles[..titles.len() - 1].iter().all(|title| *title == "spam"));
}

#[test]
fn a_color_change_is_reported_once() {
    let fixture = spawn("printf '\\033]11;rgb:12/34/56\\007'; printf '\\033]11;rgb:12/34/56\\007'").unwrap();
    let colors: Vec<_> = wait_events(&fixture.pane, exited)
        .into_iter()
        .filter_map(|event| match event {
            PaneEvent::Colors(colors) => Some(colors),
            _ => None,
        })
        .collect();
    assert_eq!(colors.len(), 1, "{colors:?}");
    assert_eq!(colors[0].background, Some(Rgb::new(0x12, 0x34, 0x56)));
}

#[test]
fn a_config_color_change_is_no_programs() {
    // the program prints only once the test has changed the colors: the batch that output makes reports nothing
    let fixture = spawn("stty -echo; read line; printf 'after'; exec sleep 5").unwrap();
    let theme = ngterm_term::ThemeColors {
        background: Rgb::new(0x20, 0x14, 0x14),
        ..ngterm_term::ThemeColors::default()
    };
    fixture.pane.set_colors(&theme).unwrap();
    fixture.pane.write(b"\n").unwrap();
    wait_text(&fixture.pane, "after");
    let colors: Vec<_> = fixture
        .pane
        .take_events()
        .into_iter()
        .filter(|event| matches!(event, PaneEvent::Colors(_)))
        .collect();
    assert!(colors.is_empty(), "{colors:?}");
}

/// Run a program that sends `request` in raw mode and saves the next `reply_len` bytes it reads; answer its read
/// with `answer` and return what it read.
fn clipboard_round_trip(request: &str, answer: ClipboardAnswer, reply_len: usize) -> TestResult<(ReadScope, Vec<u8>)> {
    let fixture = spawn(&format!(
        "stty raw -echo; printf '{request}'; dd bs=1 count={reply_len} of=\"$DIR/reply\" 2>/dev/null; printf done; exec sleep 5"
    ))?;
    let events = wait_events(&fixture.pane, |events| {
        events.iter().any(|event| matches!(event, PaneEvent::ClipboardRead(_)))
    });
    let read = events
        .iter()
        .find_map(|event| match event {
            PaneEvent::ClipboardRead(read) => Some(read.clone()),
            _ => None,
        })
        .ok_or("no clipboard read")?;
    fixture.pane.answer_clipboard_read(read.id + 1, ClipboardAnswer::Denied);
    fixture.pane.answer_clipboard_read(read.id, answer);
    let reply = wait_file(&fixture.path("reply"), reply_len);
    wait_text(&fixture.pane, "done");
    Ok((read.scope, reply))
}

#[test]
fn an_osc_52_read_is_answered_with_the_clipboard_text_and_its_terminator() {
    let text = || ClipboardAnswer::Text(Some("abc".to_owned()));
    // "abc" is YWJj; the reply ends the way the request did (an unknown id is ignored first)
    let (scope, reply) = clipboard_round_trip("\\033]52;c;?\\007", text(), 12).unwrap();
    assert_eq!(scope, ReadScope::Data);
    assert_eq!(reply, b"\x1b]52;c;YWJj\x07");
    let (_, reply) = clipboard_round_trip("\\033]52;c;?\\033\\\\", text(), 13).unwrap();
    assert_eq!(reply, b"\x1b]52;c;YWJj\x1b\\");
}

#[test]
fn a_denied_or_empty_osc_52_read_answers_an_empty_clipboard() {
    let (_, reply) = clipboard_round_trip("\\033]52;c;?\\007", ClipboardAnswer::Denied, 8).unwrap();
    assert_eq!(reply, b"\x1b]52;c;\x07");
    let (_, reply) = clipboard_round_trip("\\033]52;c;?\\007", ClipboardAnswer::Text(None), 8).unwrap();
    assert_eq!(reply, b"\x1b]52;c;\x07");
}

#[test]
fn a_kitty_listing_needs_no_consent_and_is_answered() {
    // "." in base64: the available types only; the reply is the whole OK, listing, DONE sequence
    let fixture = spawn(concat!(
        "stty raw -echo; printf '\\033]5522;type=read;Lg==\\033\\\\'; ",
        "cat > \"$DIR/reply\""
    ))
    .unwrap();
    let events = wait_events(&fixture.pane, |events| {
        events.iter().any(|event| matches!(event, PaneEvent::ClipboardRead(_)))
    });
    let Some(PaneEvent::ClipboardRead(read)) = events.last() else {
        unreachable!("waited for it")
    };
    assert_eq!(read.scope, ReadScope::ListOnly);
    fixture
        .pane
        .answer_clipboard_read(read.id, ClipboardAnswer::Text(Some("abc".to_owned())));
    let reply = wait_file_containing(&fixture.path("reply"), b"status=DONE");
    let reply = String::from_utf8_lossy(&reply);
    assert!(reply.starts_with("\x1b]5522;"), "{reply:?}");
    assert!(reply.contains("status=OK"), "{reply:?}");
    // the listing: "text/plain\n" in base64
    assert!(reply.contains("dGV4dC9wbGFpbgo="), "{reply:?}");
    // no data was served to a listing, and nothing was refused
    assert!(!reply.contains("YWJj") && !reply.contains("EPERM"), "{reply:?}");
}

#[test]
fn a_read_still_waiting_when_the_child_exits_is_denied_and_the_output_after_it_shown() {
    let fixture = spawn("printf '\\033]52;c;?\\007'; printf 'after the read'; exit 0").unwrap();
    // nobody answers the read: the exit releases it
    let events = wait_events(&fixture.pane, exited);
    assert!(events.iter().any(|event| matches!(event, PaneEvent::ClipboardRead(_))));
    let frame = fixture.pane.frame().frame;
    assert!(frame.lines()[0].contains("after the read"), "{:?}", frame.lines());
}

#[test]
fn replies_keep_their_order_around_a_parked_read() {
    // DA1, a clipboard read, DA1: the replies arrive in request order
    let (_, reply) = clipboard_round_trip(
        "\\033[c\\033]52;c;?\\007\\033[c",
        ClipboardAnswer::Text(Some("abc".to_owned())),
        12 + 12 + 12,
    )
    .unwrap();
    assert_eq!(reply, b"\x1b[?62;22;52c\x1b]52;c;YWJj\x07\x1b[?62;22;52c");
}

#[test]
fn dropping_a_pane_parked_on_a_read_does_not_hang() {
    let fixture = spawn("printf '\\033]52;c;?\\007'; exec sleep 30").unwrap();
    wait_events(&fixture.pane, |events| {
        events.iter().any(|event| matches!(event, PaneEvent::ClipboardRead(_)))
    });
    let started = Instant::now();
    drop(fixture.pane);
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn the_exit_status_is_reported_after_the_last_output() {
    let fixture = spawn("printf 'last words'; exit 3").unwrap();
    let events = wait_events(&fixture.pane, exited);
    assert_eq!(
        events.last(),
        Some(&PaneEvent::Exited(ngterm_term::ExitStatus {
            code: 3,
            unknown: false,
            signal: None,
            held: false,
        }))
    );
    wait_text(&fixture.pane, "last words");

    let killed = spawn("kill -KILL $$").unwrap();
    let events = wait_events(&killed.pane, exited);
    let Some(PaneEvent::Exited(status)) = events.last() else {
        unreachable!("waited for it")
    };
    assert!(status.signal.is_some(), "{status:?}");
}

#[test]
fn an_immediate_resize_redraw_uses_the_new_grid() -> TestResult {
    let pane = redraw::spawn()?;
    redraw::wait_title(&pane, "ready");
    pane.resize(redraw::AFTER)?;
    redraw::assert_redrawn(&pane);
    Ok(())
}

#[test]
fn a_resize_reaches_the_child() {
    let fixture = spawn("stty size; read _; stty size; exec sleep 5").unwrap();
    wait_text(&fixture.pane, "24 80");
    let size = GridSize {
        cols: 100,
        rows: 30,
        ..SIZE
    };
    fixture.pane.resize(size).unwrap();
    fixture.pane.write(b"\n").unwrap();
    let frame = wait_text(&fixture.pane, "30 100");
    assert_eq!(frame.cols, 100);
    assert_eq!(frame.rows.len(), 30);
    assert!(fixture.pane.resize(GridSize { cols: 0, ..size }).is_err());
}

/// A pane holding `pasted` and `typed` for its script, typed after `patience` at the latest.
fn holding(script: &str, patience: Duration) -> TestResult<Fixture> {
    let config = PaneConfig {
        held_input: Some(HeldInput {
            pasted: b"\x1b[200~pasted\x1b[201~\n".to_vec(),
            typed: b"typed\n".to_vec(),
            patience,
        }),
        ..PaneConfig::new(SIZE)
    };
    spawn_with(script, &config)
}

#[test]
fn held_input_is_pasted_once_the_program_turns_bracketed_paste_on() {
    let fixture = holding(
        r#"sleep 0.3; printf '\033[?2004h'; IFS= read -r line; printf '%s' "$line" > "$DIR/got""#,
        Duration::from_secs(60),
    )
    .unwrap();
    let got = wait_file_containing(&fixture.path("got"), b"pasted");
    assert_eq!(got, b"\x1b[200~pasted\x1b[201~");
}

#[test]
fn held_input_is_typed_when_the_program_never_turns_bracketed_paste_on() {
    let patience = Duration::from_millis(300);
    let started = Instant::now();
    let fixture = holding(r#"IFS= read -r line; printf '%s' "$line" > "$DIR/got""#, patience).unwrap();
    let got = wait_file_containing(&fixture.path("got"), b"typed");
    assert!(started.elapsed() >= patience);
    assert_eq!(got, b"typed");
}

#[test]
fn held_input_is_typed_while_a_clipboard_read_waits_past_its_patience() {
    let fixture = holding(
        r#"printf '\033]52;c;?\007'; IFS= read -r line; printf '%s' "$line" > "$DIR/got""#,
        Duration::from_millis(300),
    )
    .unwrap();
    wait_events(&fixture.pane, |events| {
        events.iter().any(|event| matches!(event, PaneEvent::ClipboardRead(_)))
    });
    // nobody answers the read: the held input must not wait for its 30 s timeout
    let got = wait_file_containing(&fixture.path("got"), b"typed");
    assert_eq!(got, b"typed");
}

#[test]
fn input_written_while_the_input_is_held_goes_in_after_it() {
    let fixture = holding(
        r#"sleep 0.3; printf '\033[?2004h'; IFS= read -r a; IFS= read -r b; printf '%s|%s' "$a" "$b" > "$DIR/got""#,
        Duration::from_secs(60),
    )
    .unwrap();
    fixture.pane.write(b"early\n").unwrap();
    let got = wait_file_containing(&fixture.path("got"), b"|");
    assert_eq!(got, b"\x1b[200~pasted\x1b[201~|early");
}

#[test]
fn input_held_behind_the_held_input_is_refused_past_the_write_limit() {
    let config = PaneConfig {
        held_input: Some(HeldInput {
            pasted: Vec::new(),
            typed: Vec::new(),
            patience: Duration::from_secs(60),
        }),
        write_limit: 8,
        ..PaneConfig::new(SIZE)
    };
    let fixture = spawn_with("exec sleep 30", &config).unwrap();
    fixture.pane.write(b"12345").unwrap();
    assert!(matches!(fixture.pane.write(b"67890"), Err(PaneError::Backpressure)));
    fixture.pane.write(b"678").unwrap();
}

#[test]
fn input_held_behind_the_held_input_is_refused_past_the_reply_cap_and_the_held_input_still_goes_in() {
    let fixture = holding(
        r#"sleep 0.3; printf '\033[?2004h'; IFS= read -r line; printf '%s' "$line" > "$DIR/got""#,
        Duration::from_secs(60),
    )
    .unwrap();
    let flood = vec![b'x'; 16 * 1024 * 1024];
    assert!(matches!(fixture.pane.write(&flood), Err(PaneError::Backpressure)));
    let got = wait_file_containing(&fixture.path("got"), b"pasted");
    assert_eq!(got, b"\x1b[200~pasted\x1b[201~");
}

#[test]
fn writing_to_a_held_pane_whose_child_is_gone_reports_closed() {
    let fixture = holding("exit 0", Duration::from_secs(60)).unwrap();
    wait_events(&fixture.pane, exited);
    assert_eq!(fixture.pane.write(b"x"), Err(PaneError::Closed));
    let key = KeyInput::press(PhysicalKey::new("key_b").unwrap(), Mods::CTRL, "");
    assert_eq!(fixture.pane.key(&key), Err(PaneError::Closed));
    assert!(!fixture.pane.holds_key(&key), "no program saw it go down");
}

/// Typed input, the held input, the form feed of a clear, the terminal's answers and its color scheme report. macOS
/// revokes the terminal when its session leader ends, so no job has it there.
#[cfg(target_os = "linux")]
#[test]
fn a_job_that_an_ended_program_left_reads_nothing_that_its_pane_sends() {
    let fixture = holding(
        r#"stty raw -echo min 0 time 5
        exec 3<&0
        trap '' HUP
        (
            while [ ! -e "$DIR/ask" ]; do sleep 0.02; done
            printf '\033[?2031h\033[?2004h\033[c\033]133;A\007asked'
            while [ ! -e "$DIR/read" ]; do sleep 0.02; done
            cat <&3 > "$DIR/got"
            : > "$DIR/done"
        ) &"#,
        Duration::from_secs(60),
    )
    .unwrap();
    fixture.pane.write(b"early").unwrap();
    wait_events(&fixture.pane, exited);
    assert_eq!(fixture.pane.write(b"late"), Err(PaneError::Closed));
    std::fs::write(fixture.path("ask"), "").unwrap();
    wait_text(&fixture.pane, "asked");
    assert!(fixture.pane.clear_screen());
    for scheme in [ColorScheme::Light, ColorScheme::Dark] {
        fixture.pane.set_color_scheme(scheme);
    }
    std::fs::write(fixture.path("read"), "").unwrap();
    wait_file(&fixture.path("done"), 0);
    let got = std::fs::read(fixture.path("got")).unwrap();
    assert_eq!(got, b"", "{}", String::from_utf8_lossy(&got));
}

#[test]
fn a_program_that_cannot_start_is_a_spawn_error() {
    let dir = tempfile::tempdir().unwrap();
    let command = PaneCommand::new(dir.path().join("no-such-program")).cwd(dir.path());
    let error = ngterm_term::Pane::spawn(&command, &PaneConfig::new(SIZE)).unwrap_err();
    assert!(matches!(error, PaneError::Spawn(_)), "{error:?}");
}

#[test]
fn writing_to_a_pane_whose_child_is_gone_reports_closed() {
    let fixture = spawn("exit 0").unwrap();
    wait_events(&fixture.pane, exited);
    assert_eq!(fixture.pane.write(b"x"), Err(PaneError::Closed));
}

#[test]
fn a_child_that_exits_with_input_pending_releases_the_writer() {
    let config = PaneConfig {
        write_limit: 4096,
        ..PaneConfig::new(SIZE)
    };
    // the child reads nothing, so the writer blocks on a full pty, until the child goes
    let fixture = spawn_with(
        "stty raw -echo; printf ready; read -r _ < /dev/null; exec sleep 1",
        &config,
    )
    .unwrap();
    wait_text(&fixture.pane, "ready");
    while fixture.pane.write(&[b'x'; 1024]).is_ok() {}
    wait_events(&fixture.pane, exited);
    let deadline = Instant::now() + support::DEADLINE;
    while fixture.pane.write(b"x") != Err(PaneError::Closed) {
        assert!(Instant::now() < deadline, "the write never failed");
        std::thread::sleep(Duration::from_millis(5));
    }
    let started = Instant::now();
    drop(fixture);
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn input_beyond_the_queue_limit_is_refused_while_the_child_does_not_read() {
    let config = PaneConfig {
        write_limit: 4096,
        ..PaneConfig::new(SIZE)
    };
    let fixture = spawn_with("stty raw -echo; printf ready; exec sleep 30", &config).unwrap();
    wait_text(&fixture.pane, "ready");
    let chunk = [b'x'; 1024];
    let deadline = Instant::now() + support::DEADLINE;
    loop {
        match fixture.pane.write(&chunk) {
            Ok(()) => {}
            Err(PaneError::Backpressure) => break,
            Err(other) => panic!("{other:?}"),
        }
        assert!(Instant::now() < deadline, "the queue never filled");
    }
    assert!(fixture.pane.queued_input() <= 4096);
}

/// Polls `password_input` until it is `expected`.
fn wait_password_input(fixture: &support::Fixture, expected: bool) {
    let deadline = Instant::now() + support::DEADLINE;
    while fixture.pane.password_input() != expected {
        assert!(Instant::now() < deadline, "password_input never became {expected}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_canonical_read_without_echo_is_password_input() {
    let fixture = spawn(concat!(
        "printf 'user:'; read user; stty -echo; printf 'pw:'; read pw; stty echo; printf done; ",
        "exec sleep 5"
    ))
    .unwrap();
    wait_text(&fixture.pane, "user:");
    assert!(!fixture.pane.password_input(), "an echoed line is not a password");
    fixture.pane.write(b"me\n").unwrap();
    wait_text(&fixture.pane, "pw:");
    wait_password_input(&fixture, true);
    fixture.pane.write(b"secret\n").unwrap();
    wait_text(&fixture.pane, "done");
    wait_password_input(&fixture, false);
}

#[test]
fn raw_input_without_echo_is_not_password_input() {
    let fixture = spawn("stty raw -echo; printf ready; exec sleep 5").unwrap();
    wait_text(&fixture.pane, "ready");
    assert!(
        !fixture.pane.password_input(),
        "a full-screen program reads raw keys, not a password"
    );
}

#[test]
fn config_reload_report_reaches_the_pty_before_a_following_dsr_reply() {
    let mut config = PaneConfig::new(SIZE);
    config.color_scheme = ColorScheme::Dark;
    let fixture = spawn_with(
        concat!(
            "stty raw -echo; printf '\\033[?2031hready'; ",
            "while [ ! -e \"$DIR/go\" ]; do sleep 0.02; done; ",
            "printf '\\033[5n'; dd bs=1 count=13 of=\"$DIR/reply\" 2>/dev/null; printf done; exec sleep 5"
        ),
        &config,
    )
    .unwrap();
    wait_text(&fixture.pane, "ready");
    fixture.pane.config_reloaded(ColorScheme::Dark);
    std::fs::write(fixture.path("go"), b"").unwrap();
    assert_eq!(wait_file(&fixture.path("reply"), 13), b"\x1b[?997;1n\x1b[0n");
    wait_text(&fixture.pane, "done");
}

#[test]
fn color_scheme_queries_are_answered_and_mode_2031_gets_a_report_on_a_change_only() {
    let mut config = PaneConfig::new(SIZE);
    config.color_scheme = ColorScheme::Dark;
    let fixture = spawn_with(
        concat!(
            "stty raw -echo; printf '\\033[?996n'; dd bs=1 count=9 of=\"$DIR/query\" 2>/dev/null; ",
            "while [ ! -e \"$DIR/go\" ]; do sleep 0.02; done; ",
            "printf '\\033[?2031h'; printf ready; dd bs=1 count=9 of=\"$DIR/report\" 2>/dev/null; printf done; ",
            "exec sleep 5"
        ),
        &config,
    )
    .unwrap();
    assert_eq!(
        wait_file(&fixture.path("query"), 9),
        b"\x1b[?997;1n",
        "the query answers dark"
    );
    assert_eq!(fixture.pane.color_scheme(), ColorScheme::Dark);
    // without mode 2031 a change is only remembered: a report of it would read light, not the dark one expected
    fixture.pane.set_color_scheme(ColorScheme::Light);
    assert_eq!(fixture.pane.color_scheme(), ColorScheme::Light);
    std::fs::write(fixture.path("go"), b"").unwrap();
    wait_text(&fixture.pane, "ready");
    // the same scheme again is no change (a report of it would read light too)
    fixture.pane.set_color_scheme(ColorScheme::Light);
    fixture.pane.set_color_scheme(ColorScheme::Dark);
    assert_eq!(fixture.pane.color_scheme(), ColorScheme::Dark);
    assert_eq!(
        wait_file(&fixture.path("report"), 9),
        b"\x1b[?997;1n",
        "one report, for the change made with mode 2031 on"
    );
    wait_text(&fixture.pane, "done");
}
