use super::*;
use crate::fakes::{FakeSessionHost, FakeSurface};

#[test]
fn host_errors_preserve_their_messages_without_a_source() {
    let closed: &dyn std::error::Error = &MainLoopClosed;
    assert_eq!(closed.to_string(), "the main loop has shut down");
    assert!(closed.source().is_none());

    for message in [
        "",
        "session not found: ngterm-pane",
        "daemon refused input\ntry again: λ",
    ] {
        let error = HostError(message.to_owned());
        let error: &dyn std::error::Error = &error;
        assert_eq!(error.to_string(), message);
        assert!(error.source().is_none());
    }
}

#[test]
fn command_line_spec_preserves_the_shell_invocation_and_leaves_other_options_empty() {
    for line in ["", r#"printf '%s' "a b" && exit 7"#] {
        let shell = ShellCommand::new(line);
        assert_eq!(
            LaunchSpec::command_line(line),
            LaunchSpec {
                program: shell.program,
                args: shell.args,
                raw_tail: shell.raw_tail,
                env: Vec::new(),
                cwd: None,
                stdin: None,
                capture_stderr: false,
            }
        );
    }
}

#[test]
fn a_batch_forces_every_kill_even_after_a_refusal_or_stale_socket() {
    for outcome in [
        KillOutcome::Killed,
        KillOutcome::StaleSocket,
        KillOutcome::Failed("permission denied".to_owned()),
    ] {
        let host = FakeSessionHost::new();
        let names = ["ngterm-first", "ngterm-next", "ngterm-last"].map(str::to_owned);
        for name in &names {
            host.insert(name, "$ ");
        }
        let all_killed = outcome == KillOutcome::Killed;
        host.set_kill_outcome(&names[0], (!all_killed).then_some(outcome));

        assert_eq!(host.kill_batch(&names), all_killed);
        assert_eq!(host.kills(), names.map(|name| (name, true)));
        assert!(host.session("ngterm-next").is_none());
        assert!(host.session("ngterm-last").is_none());
        assert_eq!(host.session("ngterm-first").is_none(), all_killed);
    }
}

#[test]
fn an_empty_batch_succeeds_without_asking_the_host_to_kill_anything() {
    let host = FakeSessionHost::new();
    host.insert("ngterm-kept", "$ ");
    assert!(host.kill_batch(&[]));
    assert!(host.kills().is_empty());
    assert!(host.session("ngterm-kept").is_some());
}

#[test]
fn a_surface_reads_the_command_line_that_its_shell_reported() {
    let surface = FakeSurface::new("pane");
    assert_eq!(surface.command_line(), CommandLine::default());
    let (at, code) = (Instant::now(), Some(143));
    let mut line = CommandLine::default();
    line.start(at, false);
    line.finish(CommandEnd { at, code });
    line.finish(CommandEnd { at, code: None });
    let ended = line.clone();
    surface.probe().set_command_line(move || ended.clone());
    assert_eq!(surface.command_line().end, Some(CommandEnd { at, code }));
    line.start(at, false);
    assert_eq!(line.end, None, "the next command line");
}

#[test]
fn a_shell_hung_up_only_if_no_command_line_started_or_ended_after_that_report() {
    let at = Instant::now();
    let mut line = CommandLine::default();
    let mut report = |code| {
        line.finish(CommandEnd { at, code });
        line.hung_up
    };
    assert!(!report(Some(0)));
    assert!(!report(Some(129)), "a program hung up");
    assert!(report(Some(HANGUP_REPORT)), "at the prompt");
    assert!(report(None), "a zsh that exits draws its prompt again");
    assert!(!report(Some(1)), "it was a shell in the shell");
    assert!(report(Some(HANGUP_REPORT)));
    line.start(at, false);
    assert!(!line.hung_up);
    line.finish(CommandEnd {
        at,
        code: Some(HANGUP_REPORT),
    });
    assert_eq!(
        line.end.and_then(|end| end.code),
        Some(129),
        "the hangup ended the program too"
    );
}

/// The marks that reach a copy of a command line, and those before it: `C` starts a line, `Ct` tells its text too, `D0`
/// ends it with the code 0, `A` tells no code. At `P`, the program starts, and the process table tells 10 ms too early. A
/// mark comes 100 ms after the one before, or 10 ms with `~`.
#[test]
fn a_copy_of_a_command_line_gets_the_end_of_its_own_program() {
    let start = Instant::now();
    for (before, after, code) in [
        ("A C P", "", None),
        ("A C P", "D0 A C D1 A C", Some(0)),
        ("A C P", "D65665 A", Some(129)),
        ("A C P", "D148 A", Some(148)),
        ("A C P", "D148 A C", None),
        ("A C P", "A C D0 A", None),
        ("A C P A C", "D0 A", None),
        ("A C P D146 A C", "D0 A", Some(0)),
        ("A C", "D0 A C P", None),
        ("A Ct C P", "D0 D0 A Ct", None),
        ("A Ct C P", "D0 D0 A", Some(0)),
        ("A C P D148 A C D0 A C", "D0 A", None),
        ("A C P D0 A C", "D0 A", None),
        ("A C", "D0 P A C", None),
        ("C P", "D0 A", Some(0)),
        ("P C", "D0 A", None),
        ("P", "D0 A", None),
        ("P", "D148 A C D0 A", None),
        ("A C P ~A ~C", "D0 A", None),
        ("A C P ~A ~C ~D0 ~C", "D0 A", None),
        ("A C ~A ~C P", "D0 A", None),
        ("A C A ~C P", "D0 A", None),
        ("A C A C P", "D0 A", Some(0)),
        ("A ~C P", "D0 A", Some(0)),
    ] {
        let (mut line, mut at, mut program) = (CommandLine::default(), start, start);
        let mut send = |line: &mut CommandLine, marks: &str| {
            for mark in marks.split_whitespace() {
                if mark == "P" {
                    program = at.checked_sub(Duration::from_millis(10)).unwrap();
                    continue;
                }
                let (step, mark) = mark.strip_prefix('~').map_or((100, mark), |mark| (10, mark));
                at += Duration::from_millis(step);
                match mark {
                    "C" | "Ct" => line.start(at, mark == "Ct"),
                    end => line.finish(CommandEnd {
                        at,
                        code: end.strip_prefix('D').and_then(|code| code.parse().ok()),
                    }),
                }
            }
        };
        send(&mut line, before);
        let copy = line.clone();
        send(&mut line, after);
        let end = copy.program_end(program, after.contains('C'));
        assert_eq!(end.and_then(|end| end.code), code, "{before} | {after}");
    }
}

/// The marks of [`a_copy_of_a_command_line_gets_the_end_of_its_own_program`] and the start `P` of the program asked about,
/// each one second after the one before, or 10 ms with `~`. At `R`, the app begins to read the marks.
#[test]
fn a_program_can_hold_the_foreground_only_while_its_own_line_runs() {
    let start = Instant::now();
    for (marks, holds) in [
        ("P", true),
        ("A C P", true),
        ("C P", true),
        ("A C P D0", false),
        ("A C P D0 A C", false),
        ("A C D0 P", false),
        ("A C P A", true),
        ("A C P A C D0 A", true),
        ("A C P A C D0 A C", true),
        ("A C P A C A C D0", true),
        ("A C P D0 A C A C D0 A", false),
        ("A C P D148 A C", true),
        ("A C P D0 A C A", false),
        ("A C A P", false),
        // a helper of the prompt
        ("A P C", false),
        ("A C D0 P C", false),
        // a background program between two lines with a shell in their program
        ("A C A C D0 A C P D0 A C A C D0 A", false),
        ("A C A C D0 A C P D0 A C", false),
        // a second shell in the shell of the program
        ("A C P A C D0 A C A", true),
        ("A C P A C D0 A C A C D0 A C", true),
        // the start of a line in the queue is read late
        ("A C D0 ~A ~P ~C", true),
        ("A C D0 ~A ~P ~C D0", false),
        ("A C P ~D0 A C", false),
        // a shell that reports no starts
        ("A P", true),
        ("P A", true),
        ("A P A", true),
        // the app starts again
        ("P R C D0 A", true),
        ("P R D0 A C", true),
        ("R P A C D0 A", false),
        ("P R A C A P C", false),
    ] {
        let (mut line, mut at, mut program) = (CommandLine::default(), start, start);
        for mark in marks.split_whitespace() {
            let (step, mark) = mark.strip_prefix('~').map_or((1000, mark), |mark| (10, mark));
            at += Duration::from_millis(step);
            match mark {
                "C" => line.start(at, false),
                "P" => program = at,
                "R" => line.read_since = Some(at),
                "A" => line.finish(CommandEnd { at, code: None }),
                _ => line.finish(CommandEnd {
                    at,
                    code: mark[1..].parse().ok(),
                }),
            }
        }
        assert_eq!(line.can_hold_foreground(program), holds, "{marks}");
    }
}

#[test]
fn a_command_line_keeps_a_limited_number_of_lines_with_a_shell_in_them() {
    let (mut line, mut at) = (CommandLine::default(), Instant::now());
    for code in [None, Some(0)].repeat(2 * MAX_OUTER_LINES) {
        at += Duration::from_secs(1);
        line.start(at, false);
        line.finish(CommandEnd { at, code });
    }
    assert_eq!(line.outer_lines.len(), MAX_OUTER_LINES);
    let last = at.checked_sub(Duration::from_secs(1)).unwrap();
    assert!(line.can_hold_foreground(last), "the newest stay");
}
