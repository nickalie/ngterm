//! The `ngterm-session` binary's client commands, each test in a private namespace that only `NGTERM_LIVE_DIR` names,
//! every child run with the test's environment without the live ngterm's `NGTERM_*` and `AGTERM_*` variables:
//! the api commands' output and exit status, and `attach` as a terminal client on a real PTY, the test standing in for
//! the outer terminal (it answers the client's probe, and reads what reaches it): a round trip with a resize, detach
//! and reattach, the gone guard, the role title on a lead change, `NGTERM_LIVE_SESSION`, and (on Unix, where no
//! pseudoconsole answers the program's queries itself, `server::replies`) the reply owner: split queries with two
//! clients attached, the outer terminal's colours, an OSC 52 read relayed.
//!
//! Every session a test leaves is killed through the api at its end, after which the namespace's server stops by
//! itself.

#[expect(
    dead_code,
    reason = "the helpers serve the pane, lead, snapshot, attach, api, client, host and cli tests alike"
)]
mod support;

#[expect(dead_code, reason = "the helpers serve the client, host and cli tests alike")]
mod peer;

#[expect(dead_code, reason = "the helpers serve the cli and e2e tests alike")]
mod binary;

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use binary::{Answers, COLS, Namespace, ROWS, shell_argv, spec, stderr, stdout, with_shell};
use ngterm_core::remote::ssh::ATTACH_FAILED;
use ngterm_session::protocol::{AttachRequest, GridSize, Role};
use peer::Peer;
use support::{TestResult, tagged};

/// The argv of the gone guard (`ngterm-core::remote::ssh`): an attach to a session that is gone ends as it would.
fn gone_guard() -> Vec<&'static str> {
    if cfg!(windows) {
        ngterm_core::remote::origin::WINDOWS_GONE_GUARD.to_vec()
    } else {
        vec!["/bin/sh", "-c", ngterm_core::remote::ssh::GONE_GUARD]
    }
}

#[test]
fn the_api_commands_print_and_exit_as_documented() -> TestResult {
    let namespace = Namespace::new()?;
    without_a_session(&namespace)?;
    namespace.create("cmd", spec(shell_argv()))?;
    with_a_session(&namespace)?;
    let killed = namespace.run(&["kill", "--force", "cmd", "other"], b"", &[])?;
    assert_eq!(killed.status.code(), Some(1), "one of the two was no session");
    assert_eq!(stdout(&killed), "killed session cmd\n");
    assert!(
        stderr(&killed).contains("no live session named other"),
        "{}",
        stderr(&killed)
    );
    assert_eq!(stdout(&namespace.run(&["list", "--short"], b"", &[])?), "");
    Ok(())
}

/// The commands where no server runs: nothing to list, no session to read or kill, usage errors.
fn without_a_session(namespace: &Namespace) -> TestResult {
    let version = namespace.run(&["version"], b"", &[])?;
    assert_eq!(version.status.code(), Some(0));
    assert!(stdout(&version).starts_with("ngterm-session\t"), "{}", stdout(&version));
    // no server: no session, and nothing started
    let empty = namespace.run(&["list"], b"", &[])?;
    assert_eq!(empty.status.code(), Some(0));
    assert_eq!(stdout(&empty), "");
    assert!(
        stderr(&empty).starts_with("no sessions found in "),
        "{}",
        stderr(&empty)
    );
    let missing = namespace.run(&["screen", "none"], b"", &[])?;
    assert_eq!(missing.status.code(), Some(1));
    assert!(
        stderr(&missing).contains("no live session named none"),
        "{}",
        stderr(&missing)
    );
    assert_eq!(namespace.run(&["kill", "none"], b"", &[])?.status.code(), Some(1));
    assert_eq!(namespace.run(&["bogus"], b"", &[])?.status.code(), Some(2));
    assert_eq!(namespace.run(&["screen"], b"", &[])?.status.code(), Some(2));
    let unset = namespace.run(&["list"], b"", &[("NGTERM_LIVE_DIR", "")])?;
    assert_eq!(unset.status.code(), Some(2));
    assert!(
        stderr(&unset).contains("NGTERM_LIVE_DIR is not set"),
        "{}",
        stderr(&unset)
    );
    Ok(())
}

/// The commands on the session `cmd`: listed, typed and printed into, its screen read.
fn with_a_session(namespace: &Namespace) -> TestResult {
    let listed = namespace.run(&["list"], b"", &[])?;
    assert_eq!(listed.status.code(), Some(0));
    assert!(stdout(&listed).starts_with("name=cmd\tpid="), "{}", stdout(&listed));
    assert_eq!(stdout(&namespace.run(&["list", "--short"], b"", &[])?), "cmd\n");
    // the prefix comes before every name
    let prefixed = namespace.run(&["screen", "d"], b"", &[("NGTERM_LIVE_SESSION_PREFIX", "cm")])?;
    assert_eq!(prefixed.status.code(), Some(0), "{}", stderr(&prefixed));

    let typed = namespace.run(&["type", "cmd"], format!("{}\r", tagged("typed")).as_bytes(), &[])?;
    assert_eq!(typed.status.code(), Some(0), "{}", stderr(&typed));
    namespace.screen_until("cmd", |text| text.contains("got:typed"));
    assert_eq!(namespace.run(&["type", "cmd"], b"", &[])?.status.code(), Some(1));
    let printed = namespace.run(&["print", "cmd", "printed", "words"], b"", &[])?;
    assert_eq!(printed.status.code(), Some(0), "{}", stderr(&printed));
    namespace.screen_until("cmd", |text| text.contains("printed words"));
    let from_stdin = namespace.run(&["print", "cmd"], b"from-stdin", &[])?;
    assert_eq!(from_stdin.status.code(), Some(0), "{}", stderr(&from_stdin));
    namespace.screen_until("cmd", |text| text.contains("from-stdin"));

    let screen = namespace.run(&["screen", "--all", "cmd"], b"", &[])?;
    assert_eq!(screen.status.code(), Some(0));
    let text = stdout(&screen);
    let (header, body) = text.split_once('\n').ok_or("no header")?;
    let fields: Vec<&str> = header.split(' ').collect();
    assert_eq!(fields.len(), 6, "{header}");
    assert_eq!(&fields[1..3], [COLS.to_string(), ROWS.to_string()]);
    assert!(body.contains("got:typed") && body.contains("from-stdin"), "{body}");
    Ok(())
}

#[test]
fn attach_round_trips_resizes_detaches_and_reattaches_to_its_snapshot() -> TestResult {
    let namespace = Namespace::new()?;
    let args = with_shell("trip");
    // an inherited session variable set empty is unset: the attach goes ahead
    let unset = [("NGTERM_LIVE_SESSION", "")];
    let mut first = namespace.attach(&args, &unset, &Answers::basic())?;
    first.type_line(&tagged("pong"))?;
    first.expect("got:pong");
    assert_eq!(namespace.session_names(), ["trip"]);

    first.resize(30, 100);
    namespace.screen_until("trip", |text| text.starts_with("100x30\n"));

    // Ctrl+\ detaches and leaves the session running
    first.write(b"\x1c")?;
    assert_eq!(first.wait()?, 0);
    assert_eq!(namespace.session_names(), ["trip"]);

    // a second attach ignores its argv (create-only) and shows the session's screen
    let mut second = namespace.attach(&["trip", "never-run"], &[], &Answers::basic())?;
    second.expect("got:pong");
    second.type_line(&tagged("again"))?;
    second.expect("got:again");
    // the session's program ends: the client exits with its status
    second.type_line("exit")?;
    if cfg!(unix) {
        // the read loop ends at the end of its input
        second.write(b"\x04")?;
    }
    assert_eq!(second.wait()?, 0);
    assert!(namespace.session_names().is_empty());
    Ok(())
}

/// A new font size of a terminal that gives its window's pixels signals the program once for the grid and the cell.
#[cfg(unix)]
#[test]
fn an_attach_whose_terminal_changes_its_font_size_signals_the_program_once() -> TestResult {
    use support::{size_probe, size_report};
    let namespace = Namespace::new()?;
    let args: Vec<String> = std::iter::once("zoomed".to_owned()).chain(size_probe().argv).collect();
    let outer = namespace.attach(&args, &[], &Answers::basic())?;
    let size = |rows, cols, cell_width, cell_height| ngterm_pty::Size {
        rows,
        cols,
        cell_width,
        cell_height,
    };
    // the probe's own answer is over once a change of the pixels alone arrived
    outer.expect("<S");
    outer.resize_with_pixels(size(ROWS, COLS, 7, 15));
    let grid = GridSize { cols: COLS, rows: ROWS };
    outer.expect(&size_report("W", grid, (7, 15)));
    for round in 1..=8_u16 {
        let (cols, cell) = (COLS - round, (7 + u32::from(round), 15));
        let grid = GridSize { cols, rows: ROWS };
        let signals = outer.text().matches("<W").count();
        outer.resize_with_pixels(size(ROWS, cols, cell.0, cell.1));
        outer.expect(&size_report("W", grid, cell));
        // the answer to a key comes after every signal of the resize
        outer.write(b"k")?;
        outer.expect(&size_report("K", grid, cell));
        let text = outer.text();
        assert_eq!(text.matches("<W").count(), signals + 1, "round {round}: {text}");
    }
    Ok(())
}

/// Another terminal that attaches under a full-screen program paints that program first and never the screen under it,
/// which it shows when the program ends.
#[cfg(unix)]
#[test]
fn an_attach_under_a_full_screen_program_shows_the_screen_below_only_after_its_end() -> TestResult {
    use ngterm_ghostty_vt::{FormatOptions, Mode, Region, Terminal};

    let shown = |terminal: &mut Terminal| -> TestResult<String> {
        let text = terminal.format(Region::Viewport, FormatOptions::default())?;
        Ok(String::from_utf8(text.unwrap_or_default())?)
    };
    let namespace = Namespace::new()?;
    let program = "i=1; while [ $i -le 60 ]; do echo below-$i; i=$((i+1)); done; \
                   printf '\\033[?1049h\\033[H\\033[2Jfull screen'; read x; printf '\\033[?1049lafter'; read x";
    let mut first = namespace.attach(&["full", "/bin/sh", "-c", program], &[], &Answers::basic())?;
    first.expect("full screen");
    first.write(b"\x1c")?;
    assert_eq!(first.wait()?, 0);

    let mut second = namespace.attach(&["full"], &[], &Answers::basic())?;
    second.expect("full screen");
    let mut terminal = Terminal::new(COLS, ROWS)?;
    let attached = second.output();
    for bytes in attached.chunks(7) {
        terminal.vt_write(bytes);
        if !terminal.mode(Mode::SYNC_OUTPUT) {
            let painted = shown(&mut terminal)?;
            assert!(!painted.contains("below"), "{painted:?}");
        }
    }
    second.type_line("")?;
    second.expect("after");
    terminal.vt_write(&second.output()[attached.len()..]);
    assert!(!terminal.alternate_screen());
    let left = shown(&mut terminal)?;
    assert!(
        left.contains("below-60\nafter") && !left.contains("full screen"),
        "{left:?}"
    );
    second.type_line("")?;
    assert_eq!(second.wait()?, 0);
    Ok(())
}

/// Both ways of leaving use the same cleanup; only a validated managed nonce keeps the terminal's output.
#[test]
fn managed_cleanup_preserves_output_on_detach_and_program_exit() -> TestResult {
    for nonce in [None, Some(""), Some("invalid;nonce"), Some("pane-1")] {
        for detach in [false, true] {
            check_attach_cleanup(nonce, detach)?;
        }
    }
    Ok(())
}

fn check_attach_cleanup(nonce: Option<&str>, detach: bool) -> TestResult {
    let namespace = Namespace::new()?;
    let extra: Vec<_> = nonce.map(|nonce| ("NGTERM_LIVE_MANAGED", nonce)).into_iter().collect();
    let mut client = namespace.attach(&with_shell("cleanup"), &extra, &Answers::basic())?;
    client.type_line(&tagged("attached"))?;
    client.expect("got:attached");
    let printed = namespace.run(
        &[
            "print",
            "cleanup",
            "\x1b[1;31m\x1b[?1003h\x1b[?1006h\x1b[?1004h\x1b[?2004h\x1b[?2031h\x1b[?2048hcleanup-marker",
        ],
        b"",
        &[],
    )?;
    assert!(printed.status.success(), "{}", stderr(&printed));
    client.expect("cleanup-marker");
    if detach {
        client.write(b"\x1c")?;
    } else {
        client.type_line("exit")?;
        if cfg!(unix) {
            client.write(b"\x04")?;
        }
    }
    assert_eq!(client.wait()?, 0);
    assert_eq!(namespace.session_names().is_empty(), !detach);
    #[cfg(unix)]
    {
        // ConPTY repaints output instead of preserving the client's literal writes: only Unix asserts bytes.
        let managed = nonce == Some("pane-1");
        let cleanup = if managed {
            b"\x1b[0m".as_slice()
        } else {
            b"\x1bc".as_slice()
        };
        let mut expected = cleanup.to_vec();
        if managed {
            expected.extend_from_slice(
                b"\x1b[?9l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[?1004l\x1b[?2004l\x1b[?2031l\x1b[?2048l",
            );
        }
        expected.extend_from_slice(b"\x1b]110\x1b\\\x1b]111\x1b\\\x1b]112\x1b\\");
        client.expect_bytes(&expected);
        let mut terminal = ngterm_ghostty_vt::Terminal::new(COLS, ROWS)?;
        terminal.vt_write(&client.output());
        let text = terminal
            .format(
                ngterm_ghostty_vt::Region::Screen,
                ngterm_ghostty_vt::FormatOptions::default(),
            )?
            .unwrap_or_default();
        assert_eq!(String::from_utf8_lossy(&text).contains("cleanup-marker"), managed);
        for number in [9, 1000, 1002, 1003, 1006, 1004, 2004, 2031, 2048] {
            assert!(
                !terminal.mode(ngterm_ghostty_vt::Mode::dec(number)),
                "mode {number} stayed enabled"
            );
        }
    }
    Ok(())
}

#[test]
fn the_detach_key_goes_to_the_program_when_turned_off() -> TestResult {
    let namespace = Namespace::new()?;
    let off = [("NGTERM_LIVE_NO_DETACH_KEY", "1")];
    if cfg!(windows) {
        let args = with_shell("keyed");
        let mut client = namespace.attach(&args, &off, &Answers::basic())?;
        client.type_line(&tagged("ready"))?;
        client.expect("got:ready");
        // cmd shows the Ctrl+\ it got as ^\
        client.write(b"\x1c")?;
        namespace.screen_until("keyed", |text| text.contains("^\\"));
        client.write(b"\r")?;
        client.type_line(&tagged("still"))?;
        client.expect("got:still");
        assert!(client.child.try_wait()?.is_none(), "Ctrl+\\ detached");
    } else {
        // the program reads its terminal raw, so Ctrl+\ is a byte and no SIGQUIT
        let script = "stty raw -echo; printf 'READY\\r\\n'; \
                      b=$(dd bs=1 count=1 2>/dev/null | od -An -tx1 | tr -d ' \\n'); printf 'GOT:%s\\r\\n' \"$b\"; \
                      sleep 600";
        let mut client = namespace.attach(&["keyed", "/bin/sh", "-c", script], &off, &Answers::basic())?;
        client.expect("READY");
        client.write(b"\x1c")?;
        client.expect("GOT:1c");
        assert!(client.child.try_wait()?.is_none(), "Ctrl+\\ detached");
    }
    Ok(())
}

/// A program that asks for the cursor below a PNG hears the row that the outer terminal shows, and a client that
/// attaches later has the text in that row too.
#[cfg(unix)]
#[test]
fn the_text_below_a_png_is_in_one_row_for_the_program_and_for_each_client() -> TestResult {
    use base64::Engine as _;
    let namespace = Namespace::new()?;
    let png = base64::engine::general_purpose::STANDARD.encode(support::png(8, 8)?);
    let script = format!(
        "stty raw -echo; printf 'above\\r\\n\\033_Ga=T,q=2,f=100,c=20,r=8;{png}\\033\\\\\\r\\n\\033[6n'; \
         r=$(dd bs=1 count=6 2>/dev/null | tr -d '\\033'); printf 'REPORT%s' \"$r\"; sleep 600"
    );
    let row = |client: &binary::Outer| -> TestResult<Option<usize>> {
        client.expect("REPORT");
        let mut terminal = ngterm_ghostty_vt::Terminal::new(COLS, ROWS)?;
        terminal.set_kitty_image_storage_limit(1 << 20)?;
        terminal.vt_write(&client.output());
        let text = terminal.format(
            ngterm_ghostty_vt::Region::Viewport,
            ngterm_ghostty_vt::FormatOptions::default(),
        )?;
        let text = String::from_utf8(text.unwrap_or_default())?;
        Ok(text.lines().position(|line| line.starts_with("REPORT[10;1")))
    };
    let first = namespace.attach(&["picture", "/bin/sh", "-c", &script], &[], &Answers::basic())?;
    assert_eq!(row(&first)?, Some(9), "{}", first.text());
    let second = namespace.attach(&["picture"], &[], &Answers::basic())?;
    assert_eq!(row(&second)?, Some(9), "{}", second.text());
    Ok(())
}

/// Escape or an Alt chord and the keys after it, bunched as a slow link hands them over: what only starts like an
/// answer is typed once the input stays quiet, no answer being due, and a control after it is typed at once.
#[cfg(unix)]
#[test]
fn keys_that_start_like_an_answer_reach_the_program() -> TestResult {
    let namespace = Namespace::new()?;
    let script = "stty raw -echo; printf 'READY\\r\\n'; \
                  b=$(dd bs=1 count=10 2>/dev/null | od -An -tx1 | tr -d ' \\n'); printf 'GOT:%s\\r\\n' \"$b\"; \
                  sleep 600";
    let client = namespace.attach(&["bunched", "/bin/sh", "-c", script], &[], &Answers::basic())?;
    client.expect("READY");
    // Alt+_ and G, the start of a Kitty graphics answer, then a pause past the escape time
    client.write(b"\x1b_G")?;
    std::thread::sleep(Duration::from_millis(300));
    // readline's M-_ and Enter, then Alt+] and 1, the start of an OSC answer, ended by Backspace
    client.write(b"\x1b_\r\x1b]1\x7f")?;
    client.expect("GOT:1b5f471b5f0d1b5d317f");
    Ok(())
}

#[test]
fn an_attach_with_the_guard_to_a_gone_session_fails_with_its_line() -> TestResult {
    let namespace = Namespace::new()?;
    let mut args = vec!["vanished"];
    args.extend(gone_guard());
    let mut client = namespace.attach(&args, &[], &Answers::basic())?;
    if cfg!(unix) {
        // on Windows the pseudoconsole in front of the client repaints what it shows, and may not paint a line the
        // client's reset at its exit clears at once
        client.expect("ngterm: remote session is gone");
    }
    assert_eq!(client.wait()?, 1, "the guard's status");
    assert!(namespace.session_names().is_empty());
    Ok(())
}

/// The far end of an attach from another machine: the line `ngterm-core`'s ssh attach has the far machine's shell run
/// (the last word of `remote::ssh::attach_command`, run by `sh -c` as sshd runs it), under the attach contract's
/// variables of a pane the account may carry, attaches the session it names and types into it, its end leaving the
/// session running; for a session that is gone it prints the guard's line and fails, creating nothing. Unix only: the line is
/// a POSIX shell's, as the far side of an ssh attach is.
#[cfg(unix)]
#[test]
fn the_remote_attach_line_attaches_its_session_and_fails_for_a_gone_one() -> TestResult {
    let namespace = Namespace::new()?;
    let endpoint = ngterm_proto::ControlLiveEndpoint {
        peer: None,
        attach_bridge: None,
        executable: namespace.executable.to_string_lossy().into_owned(),
        socket_directory: namespace.directory.to_string_lossy().into_owned(),
    };
    let remote_line = |daemon: &str| -> TestResult<String> {
        let argv = ngterm_core::remote::ssh::attach_command("far.example", &endpoint, daemon, None)
            .map_err(|error| format!("{error:?}"))?;
        Ok(argv.last().ok_or("no remote command line")?.clone())
    };
    let carried = [
        ("NGTERM_LIVE_SESSION", "outer"),
        ("NGTERM_LIVE_SESSION_PREFIX", "outer."),
    ];
    let name = ngterm_core::live::daemon_name(uuid::Uuid::new_v4());
    namespace.create(&name, spec(shell_argv()))?;
    let mut client = namespace.on_terminal("/bin/sh", &["-c", &remote_line(&name)?], &carried, &Answers::basic())?;
    client.type_line(&tagged("far"))?;
    client.expect("got:far");
    namespace.screen_until(&name, |text| text.contains("got:far"));
    client.kill()?;
    assert_eq!(namespace.session_names(), std::slice::from_ref(&name));

    let gone = ngterm_core::live::daemon_name(uuid::Uuid::new_v4());
    let mut client = namespace.on_terminal("/bin/sh", &["-c", &remote_line(&gone)?], &carried, &Answers::basic())?;
    client.expect("ngterm: remote session is gone");
    assert_eq!(client.wait()?, 1, "the guard's status");
    assert_eq!(namespace.session_names(), [name]);
    Ok(())
}

#[test]
fn an_attach_inside_a_session_is_refused() -> TestResult {
    let namespace = Namespace::new()?;
    let refused = namespace.run(&["attach", "nested"], b"", &[("NGTERM_LIVE_SESSION", "outer")])?;
    assert_eq!(refused.status.code(), Some(1));
    assert!(
        stderr(&refused).contains("inside the live session outer"),
        "{}",
        stderr(&refused)
    );
    assert!(namespace.session_names().is_empty());
    Ok(())
}

/// Unix only: a Windows pseudoconsole between the client and the test passes on only the latest title it was given
/// when it paints, so a role title that the session's own title (its snapshot's) follows at once never reaches the
/// test there.
#[cfg(unix)]
#[test]
fn a_managed_attach_writes_its_role_title_on_every_lead_change() -> TestResult {
    let namespace = Namespace::new()?;
    let args = with_shell("led");
    let first = namespace.attach(
        &args,
        &[("NGTERM_LIVE_MANAGED", "na"), ("NGTERM_LIVE_MANAGED_CLAIM", "1")],
        &Answers::basic(),
    )?;
    first.expect_bytes(b"ngterm-live-role;na:leader:");
    let second = namespace.attach(
        &["led"],
        &[("NGTERM_LIVE_MANAGED", "nb"), ("NGTERM_LIVE_MANAGED_CLAIM", "1")],
        &Answers::basic(),
    )?;
    second.expect_bytes(b"ngterm-live-role;nb:leader:");
    first.expect_bytes(b"ngterm-live-role;na:follower:");
    // an unmanaged attach writes none
    let third = namespace.attach(&["led"], &[], &Answers::basic())?;
    third.type_line(&tagged("third"))?;
    first.expect("got:third");
    assert!(!String::from_utf8_lossy(&third.output()).contains("live-role"));
    Ok(())
}

/// Unix only, as the role title test above.
#[cfg(unix)]
#[test]
fn a_reconnect_attach_takes_back_the_lead_its_reclaim_names() -> TestResult {
    let namespace = Namespace::new()?;
    let dropped = namespace.attach(
        &with_shell("reclaimed"),
        &[("NGTERM_LIVE_MANAGED", "na"), ("NGTERM_LIVE_MANAGED_CLAIM", "1")],
        &Answers::basic(),
    )?;
    dropped.expect_bytes(b"ngterm-live-role;na:leader:");
    let stranger = namespace.attach(
        &["reclaimed"],
        &[("NGTERM_LIVE_MANAGED", "nb"), ("NGTERM_LIVE_MANAGED_RECLAIM", "nz")],
        &Answers::basic(),
    )?;
    stranger.expect_bytes(b"ngterm-live-role;nb:follower:");
    let back = namespace.attach(
        &["reclaimed"],
        &[("NGTERM_LIVE_MANAGED", "nc"), ("NGTERM_LIVE_MANAGED_RECLAIM", "na")],
        &Answers::basic(),
    )?;
    back.expect_bytes(b"ngterm-live-role;nc:leader:");
    dropped.expect_bytes(b"ngterm-live-role;na:follower:");
    back.type_line(&tagged("back"))?;
    back.expect("got:back");
    Ok(())
}

/// The reply owner's tests: the session's program writes queries, prints what comes back as `REPLY<n>:<hex>` lines,
/// and is run by `/bin/sh` with its terminal raw and reads timed (`stty min 0 time 30`, `dd`, `od`).
#[cfg(unix)]
mod owner {
    use super::*;
    use crate::binary::Outer;

    /// A script that waits for a typed line, then writes each query (a `printf` format, which may hold a `sleep`
    /// between two halves) and prints the answer's bytes.
    fn probe_script(queries: &[&str]) -> String {
        use std::fmt::Write as _;
        let mut script = String::from(
            "printf 'READY\\r\\n'; IFS= read -r go; stty raw -echo min 0 time 30; \
             reply() { dd bs=4096 count=1 2>/dev/null | od -An -tx1 | tr -d ' \\n'; }; ",
        );
        for (index, query) in queries.iter().enumerate() {
            let _ = write!(script, "{query}; r=$(reply); printf 'REPLY{index}:%s\\r\\n' \"$r\"; ");
        }
        script.push_str("printf 'DONE\\r\\n'; stty sane; sleep 600");
        script
    }

    /// The ESCs in `bytes`: one per answer (two for one ended by ST).
    fn escapes(bytes: &[u8]) -> usize {
        String::from_utf8_lossy(bytes).matches('\x1b').count()
    }

    fn unhex(hex: &str) -> Vec<u8> {
        (0..hex.len() / 2)
            .filter_map(|at| u8::from_str_radix(hex.get(at * 2..at * 2 + 2)?, 16).ok())
            .collect()
    }

    /// The answer the program printed for query `index`.
    fn reply(client: &Outer, index: usize) -> Vec<u8> {
        let prefix = format!("REPLY{index}:");
        client.expect(&prefix);
        let text = support::wait_for(
            &format!("the whole {prefix} line"),
            || client.text(),
            |text| {
                text.split_once(prefix.as_str())
                    .is_some_and(|(_, rest)| rest.contains('\n'))
            },
        );
        let (_, rest) = text.split_once(prefix.as_str()).unwrap_or_default();
        unhex(rest.lines().next().unwrap_or_default().trim())
    }

    fn attach_probe(namespace: &Namespace, name: &str, queries: &[&str], answers: &Answers) -> TestResult<Outer> {
        let script = probe_script(queries);
        let client = namespace.attach(&[name, "/bin/sh", "-c", &script], &[], answers)?;
        client.expect("READY");
        Ok(client)
    }

    #[test]
    fn split_queries_reach_no_outer_terminal_and_get_one_answer() -> TestResult {
        let namespace = Namespace::new()?;
        let queries = [
            // DA2 cut after its prefix, DECRQM inside its parameters, XTGETTCAP inside its string
            "printf '\\033[>'; sleep 0.3; printf 'c'",
            "printf '\\033[?20'; sleep 0.3; printf '26$p'",
            "printf '\\033P+q54'; sleep 0.3; printf '4e\\033\\\\'",
        ];
        let first = attach_probe(&namespace, "split", &queries, &Answers::basic())?;
        let second = namespace.attach(&["split"], &[], &Answers::basic())?;
        second.expect("READY");
        first.type_line("go")?;
        first.expect("DONE");
        second.expect("DONE");
        let da2 = reply(&first, 0);
        assert!(
            da2.starts_with(b"\x1b[>") && da2.ends_with(b"c"),
            "{:?}",
            String::from_utf8_lossy(&da2)
        );
        assert_eq!(escapes(&da2), 1, "one answer");
        let decrqm = reply(&first, 1);
        assert!(
            decrqm.starts_with(b"\x1b[?2026;") && decrqm.ends_with(b"$y"),
            "{decrqm:?}"
        );
        assert_eq!(escapes(&decrqm), 1, "one answer");
        let xtgettcap = reply(&first, 2);
        assert!(
            xtgettcap.to_ascii_lowercase().starts_with(b"\x1bp1+r544e="),
            "{:?}",
            String::from_utf8_lossy(&xtgettcap)
        );
        assert_eq!(escapes(&xtgettcap), 2, "one answer, ended by ST");
        for client in [&first, &second] {
            let output = String::from_utf8_lossy(&client.output()).into_owned();
            for query in ["\x1b[>c", "26$p", "\x1bP+q", "+q544e"] {
                assert!(!output.contains(query), "{query:?} reached an outer terminal");
            }
        }
        Ok(())
    }

    #[test]
    fn each_dec_status_question_and_the_modify_keys_query_get_one_answer_through_an_attach() -> TestResult {
        let questions = [
            ("\x1b[?15n", "\x1b[?13n"),
            ("\x1b[?25n", "\x1b[?21n"),
            ("\x1b[?26n", "\x1b[?27;0n"),
            ("\x1b[?55n", "\x1b[?50n"),
            ("\x1b[?56n", "\x1b[?57;0n"),
            ("\x1b[?62n", "\x1b[0*{"),
            ("\x1b[?63;7n", "\x1bP7!~0000\x1b\\"),
            ("\x1b[?75n", "\x1b[?70n"),
            ("\x1b[?85n", "\x1b[?83n"),
            ("\x1b[?4m", "\x1b[>4;1m"),
        ];
        let namespace = Namespace::new()?;
        let writes = questions.map(|(query, _)| format!("printf '{}'", query.replace('\x1b', "\\033")));
        let client = attach_probe(
            &namespace,
            "status",
            &writes.each_ref().map(String::as_str),
            &Answers::basic(),
        )?;
        client.type_line("go")?;
        client.expect("DONE");
        let output = String::from_utf8_lossy(&client.output()).into_owned();
        for (index, (query, answer)) in questions.into_iter().enumerate() {
            let got = reply(&client, index);
            assert_eq!(String::from_utf8_lossy(&got), answer, "{query:?}");
            assert!(!output.contains(query), "{query:?} reached the outer terminal");
        }
        Ok(())
    }

    #[test]
    fn the_outer_terminals_colours_answer_osc_10_and_11() -> TestResult {
        let namespace = Namespace::new()?;
        let answers = Answers {
            foreground: Some("rgb:1111/2222/3333"),
            background: Some("rgb:4444/5555/6666"),
            ..Answers::default()
        };
        let queries = ["printf '\\033]10;?\\033\\\\'", "printf '\\033]11;?\\007'"];
        let client = attach_probe(&namespace, "themed", &queries, &answers)?;
        client.type_line("go")?;
        client.expect("DONE");
        let foreground = String::from_utf8_lossy(&reply(&client, 0)).into_owned();
        assert!(foreground.contains("]10;rgb:1111/2222/3333"), "{foreground:?}");
        let background = String::from_utf8_lossy(&reply(&client, 1)).into_owned();
        assert!(background.contains("]11;rgb:4444/5555/6666"), "{background:?}");
        Ok(())
    }

    #[test]
    fn an_osc_52_read_is_relayed_to_the_outer_terminal_and_back() -> TestResult {
        use base64::Engine as _;
        let namespace = Namespace::new()?;
        let answers = Answers {
            clipboard: Some("clip-text"),
            ..Answers::default()
        };
        let client = attach_probe(&namespace, "clip", &["printf '\\033]52;c;?\\007'"], &answers)?;
        client.type_line("go")?;
        client.expect("DONE");
        let answer = String::from_utf8_lossy(&reply(&client, 0)).into_owned();
        let data = base64::engine::general_purpose::STANDARD.encode("clip-text");
        assert!(answer.contains(&format!("]52;c;{data}")), "{answer:?}");
        // the read reached the outer terminal from the client, not from the program
        assert!(String::from_utf8_lossy(&client.output()).contains("\x1b]52;c;?\x1b\\"));
        Ok(())
    }

    /// An outer terminal that asks its user first answers the read late, and over a slow link the answer can come in
    /// two reads with a pause between them: the client waits for it, holds the cut answer, and types none of it.
    #[test]
    fn a_late_osc_52_answer_cut_by_a_pause_is_relayed_whole() -> TestResult {
        use base64::Engine as _;
        let namespace = Namespace::new()?;
        let client = attach_probe(&namespace, "late", &["printf '\\033]52;c;?\\007'"], &Answers::basic())?;
        client.type_line("go")?;
        client.expect_bytes(b"\x1b]52;c;?\x1b\\");
        let data = base64::engine::general_purpose::STANDARD.encode("clip-text");
        let (head, tail) = data.split_at(4);
        // the user's consent takes a while; the pause inside the answer is past the input's escape time
        std::thread::sleep(Duration::from_millis(400));
        client.write(format!("\x1b]52;c;{head}").as_bytes())?;
        std::thread::sleep(Duration::from_millis(300));
        client.write(format!("{tail}\x1b\\").as_bytes())?;
        client.expect("DONE");
        let answer = reply(&client, 0);
        let text = String::from_utf8_lossy(&answer).into_owned();
        assert!(text.contains(&format!("]52;c;{data}")), "{text:?}");
        assert_eq!(
            escapes(&answer),
            1 + usize::from(text.ends_with('\\')),
            "one answer, nothing typed: {text:?}"
        );
        Ok(())
    }

    /// The reply owner's work through to its detach: the program's OSC 52 read relayed to the outer terminal and its
    /// answer back, a Kitty graphics query passed on to the outer terminal (which answers it nothing), and the
    /// program's status report after it answered as before.
    #[test]
    fn a_reply_owner_relays_a_read_and_a_kitty_query_then_detaches() -> TestResult {
        use base64::Engine as _;
        let namespace = Namespace::new()?;
        let answers = Answers {
            clipboard: Some("clip-text"),
            ..Answers::default()
        };
        let queries = [
            "printf '\\033]52;c;?\\007'",
            "printf '\\033_Gi=31,a=q;AAAA\\033\\\\'",
            "printf '\\033[5n'",
        ];
        let mut client = attach_probe(&namespace, "owned", &queries, &answers)?;
        client.type_line("go")?;
        client.expect("DONE");
        let data = base64::engine::general_purpose::STANDARD.encode("clip-text");
        let answer = String::from_utf8_lossy(&reply(&client, 0)).into_owned();
        assert!(answer.contains(&format!("]52;c;{data}")), "{answer:?}");
        assert!(String::from_utf8_lossy(&client.output()).contains("\x1b_Gi=31,a=q;AAAA"));
        assert_eq!(reply(&client, 2), b"\x1b[0n", "the status report after the Kitty query");
        client.write(b"\x1c")?;
        assert_eq!(client.wait()?, 0);
        Ok(())
    }

    /// Upstream zmx patch 0006: a DA query a new session's program writes at once, while the attach that creates it
    /// still waits for its outer terminal's probe, gets one answer, not a second one from the outer terminal.
    #[test]
    fn a_device_attributes_query_at_a_new_sessions_start_gets_one_answer() -> TestResult {
        let namespace = Namespace::new()?;
        let script = "stty raw -echo min 0 time 5; printf '\\033[c\\033[>c'; sleep 2; \
                      r=$(dd bs=4096 count=1 2>/dev/null | od -An -tx1 | tr -d ' \\n'); \
                      stty sane; printf 'REPLY0:%s\\r\\nDONE\\r\\n' \"$r\"; sleep 600";
        let client = namespace.attach(&["first-da", "/bin/sh", "-c", script], &[], &Answers::basic())?;
        client.expect("DONE");
        let answers = reply(&client, 0);
        let shown = String::from_utf8_lossy(&answers).into_owned();
        assert_eq!(escapes(&answers), 2, "one answer per query: {shown:?}");
        assert!(shown.starts_with("\x1b[?62;22;52c\x1b[>"), "{shown:?}");
        assert!(
            !shown.contains("\x1b[?62;22c"),
            "the outer terminal answered too: {shown:?}"
        );
        let output = String::from_utf8_lossy(&client.output()).into_owned();
        // the attach's own probe writes a DA1, so the program's DA2 tells whether its queries reached the outer terminal
        assert!(!output.contains("\x1b[>c"), "the query reached the outer terminal");
        Ok(())
    }
}

/// A scripted server for the reattach tests: the first attach is sent a snapshot and output, then its connection ends
/// without the session's exit; a later one is answered as `again` says. Every attach request is recorded.
fn dropping_peer(
    again: fn(&mut ngterm_session::endpoint::Stream),
) -> TestResult<(Peer, Arc<Mutex<Vec<AttachRequest>>>)> {
    use ngterm_session::protocol::{AttachClientMessage, PROTOCOL_VERSION, read_frame};
    let requests: Arc<Mutex<Vec<AttachRequest>>> = Arc::default();
    let recorded = Arc::clone(&requests);
    let peer = Peer::start(move |mut stream, role| {
        if role != Role::Attach {
            return;
        }
        let Ok(AttachClientMessage::Attach(request)) =
            read_frame(&mut stream).and_then(|frame| frame.message::<AttachClientMessage>(PROTOCOL_VERSION))
        else {
            return;
        };
        let first = {
            let mut requests = recorded.lock().unwrap_or_else(PoisonError::into_inner);
            requests.push(request);
            requests.len() == 1
        };
        if first {
            send_snapshot(&mut stream, b"first-snap", b"first-output");
            // the connection ends here, the session's exit unsent
        } else {
            again(&mut stream);
        }
    })?;
    Ok((peer, requests))
}

/// A snapshot holding `snapshot`, then `output`.
fn send_snapshot(stream: &mut ngterm_session::endpoint::Stream, snapshot: &[u8], output: &[u8]) {
    use ngterm_session::protocol::{AttachServerMessage, write_message};
    let size = GridSize { cols: COLS, rows: ROWS };
    let offset = 100;
    for message in [
        AttachServerMessage::ReplyOwner {
            owner: true,
            generation: 1,
        },
        AttachServerMessage::SnapshotBegin { epoch: 1, offset, size },
        AttachServerMessage::SnapshotChunk {
            epoch: 1,
            data: snapshot.to_vec(),
        },
        AttachServerMessage::SnapshotEnd { epoch: 1 },
        AttachServerMessage::Output {
            offset,
            data: output.to_vec(),
        },
    ] {
        if write_message(stream, &message).is_err() {
            return;
        }
    }
}

#[test]
fn a_connection_that_ends_without_the_exit_is_attached_again_from_a_reset() -> TestResult {
    let (peer, requests) = dropping_peer(|stream| {
        use ngterm_session::protocol::{AttachServerMessage, ExitStatus, write_message};
        send_snapshot(stream, b"second-snap", b"second-output");
        std::thread::sleep(Duration::from_millis(300));
        let _ = write_message(
            stream,
            &AttachServerMessage::Exit {
                status: ExitStatus::Exited { code: 3, signal: None },
            },
        );
        // the exit is read before the connection's end
        std::thread::sleep(Duration::from_secs(2));
    })?;
    let namespace = Namespace::of_peer(peer.directory());
    let mut client = namespace.attach(
        &["dropped", "never-run"],
        &[("NGTERM_LIVE_MANAGED", "nd"), ("NGTERM_LIVE_MANAGED_CLAIM", "1")],
        &Answers::basic(),
    )?;
    assert_eq!(client.wait()?, 3, "{:?}", client.text());
    client.expect("second-snap");
    if cfg!(unix) {
        // the bytes as written (a pseudoconsole repaints them on Windows): the first output, the reset with the
        // colour scheme reports turned on again after its RIS, the second snapshot
        let output = String::from_utf8_lossy(&client.output()).into_owned();
        let second = output.find("second-snap").ok_or("no second snapshot")?;
        let reset = String::from_utf8_lossy(ngterm_session::server::snapshot::RESYNC_RESET).replacen(
            "\x1bc",
            "\x1bc\x1b[?2031h",
            1,
        );
        let reset_at = output.find(&reset).ok_or("no reset")?;
        assert!(
            output.find("first-output").is_some_and(|first| first < reset_at) && reset_at < second,
            "{output:?}"
        );
    }
    let requests = requests.lock().unwrap_or_else(PoisonError::into_inner).clone();
    assert_eq!(requests.len(), 2);
    assert!(requests[0].create.is_some());
    assert_eq!(requests[1].name, "dropped");
    assert!(requests[1].create.is_none(), "a reattach creates nothing");
    assert_eq!(
        requests[1].managed.as_ref().map(|managed| managed.nonce.as_str()),
        Some("nd")
    );
    Ok(())
}

/// A viewer pastes through the bridge as soon as the attach client says hello, which can be before the client
/// attached (its probe unanswered) or read its first snapshot: the server takes a paste only in the snapshot's epoch,
/// so the client holds the paste until then, and the keys typed after it stay behind it.
#[cfg(unix)]
#[test]
fn a_bridge_paste_before_the_first_snapshot_reaches_the_server_in_its_epoch() -> TestResult {
    for answers in [
        Answers::basic(),
        Answers {
            silent: true,
            ..Answers::default()
        },
    ] {
        let received = early_bridge_paste(&answers)?;
        assert_eq!(
            received,
            [
                Received::Paste {
                    epoch: 1,
                    text: "early-paste-text".to_owned()
                },
                Received::Input("after".to_owned()),
            ],
            "{answers:?}"
        );
    }
    Ok(())
}

/// What the scripted server of [`early_bridge_paste`] read from its client.
#[cfg(unix)]
#[derive(Debug, PartialEq, Eq)]
enum Received {
    Paste { epoch: u64, text: String },
    Input(String),
}

/// A bridge attach to a server that answers the attach and sends its snapshot a second later; the outer terminal,
/// answering as `answers` says, pastes through the bridge once the client's hello reaches it, then types. What the
/// server read once it read two messages.
#[cfg(unix)]
fn early_bridge_paste(answers: &Answers) -> TestResult<Vec<Received>> {
    use ngterm_core::attach_bridge::{Envelope, Message, PREFIX, VERSION};
    use ngterm_session::protocol::{
        AttachClientMessage, AttachServerMessage, ClipboardPaste, ClipboardRepresentation, PROTOCOL_VERSION,
        read_frame, write_message,
    };

    let received: Arc<Mutex<Vec<Received>>> = Arc::default();
    let recorded = Arc::clone(&received);
    let peer = Peer::start(move |mut stream, role| {
        let read = |stream: &mut ngterm_session::endpoint::Stream| {
            read_frame(stream).and_then(|frame| frame.message::<AttachClientMessage>(PROTOCOL_VERSION))
        };
        if role != Role::Attach || !matches!(read(&mut stream), Ok(AttachClientMessage::Attach(_))) {
            return;
        }
        let owner = AttachServerMessage::ReplyOwner {
            owner: true,
            generation: 1,
        };
        if write_message(&mut stream, &owner).is_err() {
            return;
        }
        // the attach is answered, its snapshot not yet sent: the window a viewer's early paste falls in
        std::thread::sleep(Duration::from_secs(1));
        send_snapshot(&mut stream, b"snap", b"");
        while let Ok(message) = read(&mut stream) {
            let entry = match message {
                AttachClientMessage::ClipboardPaste { epoch, paste } => Received::Paste {
                    epoch,
                    text: paste
                        .contents
                        .iter()
                        .map(|part| String::from_utf8_lossy(&part.data).into_owned())
                        .collect(),
                },
                AttachClientMessage::Input { data } => Received::Input(String::from_utf8_lossy(&data).into_owned()),
                _ => continue,
            };
            recorded.lock().unwrap_or_else(PoisonError::into_inner).push(entry);
        }
    })?;
    let namespace = Namespace::of_peer(peer.directory());
    let nonce = "early-paste";
    let bridge = format!("{VERSION}:{nonce}");
    let mut client = namespace.on_terminal(
        &namespace.executable.to_string_lossy(),
        &["attach-bridge", "early", "never-run"],
        &[("NGTERM_ATTACH_BRIDGE", bridge.as_str())],
        answers,
    )?;
    client.expect_bytes(PREFIX);
    let paste = Envelope {
        version: VERSION,
        nonce: nonce.to_owned(),
        message: Message::Paste(ClipboardPaste {
            bridge: None,
            contents: vec![ClipboardRepresentation {
                mime: "text/plain".to_owned(),
                data: b"early-paste-text".to_vec(),
            }],
            text_source: true,
            selection: "c".to_owned(),
            allow_unsafe: true,
        }),
    };
    client.write(&paste.encode())?;
    client.write(b"after")?;
    support::wait_for(
        "the paste and the keys after it at the server",
        || received.lock().unwrap_or_else(PoisonError::into_inner).len(),
        |count| *count >= 2,
    );
    // a detach, not a kill: the client's coverage profile is written only when it exits on its own
    client.write(b"\x1c")?;
    assert_eq!(client.wait()?, 0);
    Ok(std::mem::take(
        &mut *received.lock().unwrap_or_else(PoisonError::into_inner),
    ))
}

#[test]
fn a_reattach_to_a_gone_session_fails() -> TestResult {
    let (peer, _) = dropping_peer(|stream| {
        use ngterm_session::protocol::{AttachRefusal, AttachServerMessage, write_message};
        let _ = write_message(
            stream,
            &AttachServerMessage::Refused {
                reason: AttachRefusal::Gone,
                message: "no such session".to_owned(),
            },
        );
    })?;
    let namespace = Namespace::of_peer(peer.directory());
    let mut client = namespace.attach(&["vanishing"], &[], &Answers::basic())?;
    assert_eq!(client.wait()?, 1);
    if cfg!(unix) {
        // printed as the client exits, which a pseudoconsole may not paint before it closes (Windows)
        client.expect("the live session vanishing is gone");
    }
    Ok(())
}

/// A remote attach asks for no session to be made: one under a lost session's name would end the pane that shows it
/// with the guard's status. It shows the guard's line and ends with the guard's status itself.
#[test]
fn an_attach_with_the_gone_guard_never_asks_to_create_the_session() -> TestResult {
    use ngterm_session::protocol::{
        AttachClientMessage, AttachRefusal, AttachServerMessage, PROTOCOL_VERSION, read_frame, write_message,
    };
    let (sender, requests) = std::sync::mpsc::channel();
    let peer = Peer::start(move |mut stream, role| {
        if role != Role::Attach {
            return;
        }
        if let Ok(AttachClientMessage::Attach(request)) =
            read_frame(&mut stream).and_then(|frame| frame.message::<AttachClientMessage>(PROTOCOL_VERSION))
        {
            let _ = sender.send(request);
            let refused = AttachServerMessage::Refused {
                reason: AttachRefusal::Gone,
                message: "no such session".to_owned(),
            };
            let _ = write_message(&mut stream, &refused);
        }
    })?;
    let namespace = Namespace::of_peer(peer.directory());
    let mut args = vec!["vanished"];
    args.extend(gone_guard());
    let mut client = namespace.attach(&args, &[], &Answers::basic())?;
    assert_eq!(client.wait()?, 1);
    let request = requests.recv_timeout(Duration::from_secs(5))?;
    assert_eq!(request.name, "vanished");
    assert!(request.create.is_none(), "the attach asked to create the session");
    if cfg!(unix) {
        // printed as the client exits, which a pseudoconsole may not paint before it closes (Windows)
        client.expect("ngterm: remote session is gone");
    }
    Ok(())
}

/// A path that names no directory yet is fine for every command: the server makes it.
#[test]
fn an_attach_starts_the_namespaces_server() -> TestResult {
    let namespace = Namespace::new()?;
    assert!(!Path::new(&namespace.directory).exists());
    let args = with_shell("started");
    let mut client = namespace.attach(&args, &[], &Answers::basic())?;
    client.type_line(&tagged("up"))?;
    client.expect("got:up");
    client.write(b"\x1c")?;
    assert_eq!(client.wait()?, 0);
    assert_eq!(namespace.session_names(), ["started"]);
    Ok(())
}

/// An attach whose input ends (no terminal: its standard input a closed pipe) detaches, as zmx's does, and leaves
/// the session it created running.
#[test]
fn an_attach_whose_input_ends_detaches_and_leaves_its_session() -> TestResult {
    let namespace = Namespace::new()?;
    let mut args = vec!["attach".to_owned()];
    args.extend(with_shell("piped"));
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let output = namespace.run(&args, b"", &[])?;
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert_eq!(namespace.session_names(), ["piped"]);
    Ok(())
}

/// An attach that cannot write to its outer terminal detaches, leaving its session, and fails saying why.
#[test]
fn an_attach_that_cannot_write_to_its_terminal_detaches_and_fails() -> TestResult {
    use std::process::{Command, Stdio};
    let namespace = Namespace::new()?;
    let mut child = Command::new(&namespace.executable)
        .arg("attach")
        .args(with_shell("unwritten"))
        .env_clear()
        .envs(namespace.environment(&[]))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    // the terminal's output closed, its input held open: the first write fails before the input could end
    drop(child.stdout.take());
    let input = child.stdin.take();
    let output = support::output_within(child, "an attach whose terminal output is closed");
    drop(input);
    let output = output?;
    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr(&output);
    assert!(
        stderr.starts_with(&format!("{ATTACH_FAILED}could not write to the terminal: ")),
        "{stderr}"
    );
    assert_eq!(namespace.session_names(), ["unwritten"]);
    Ok(())
}

/// An attach that cannot reach its namespace's server (the namespace under a file) fails before it attaches.
#[cfg(unix)]
#[test]
fn an_attach_that_cannot_reach_its_server_fails() -> TestResult {
    let root = tempfile::tempdir()?;
    let file = root.path().join("file");
    std::fs::write(&file, b"")?;
    let namespace = Namespace::of_peer(&file.join("live"));
    let output = namespace.run(&["attach", "unreached", "/bin/sh"], b"", &[])?;
    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr(&output);
    assert!(
        stderr.starts_with(&format!(
            "{ATTACH_FAILED}could not connect to the ngterm-session server at "
        )),
        "{stderr}"
    );
    Ok(())
}

#[test]
fn explicit_bridge_invocations_fail_before_attaching_without_a_valid_contract() -> TestResult {
    let namespace = Namespace::new()?;
    for token in ["", "1", "2:nonce", "1:", "1:bad;nonce"] {
        let output = namespace.run(
            &["attach-bridge", "not-created"],
            b"",
            &[("NGTERM_ATTACH_BRIDGE", token)],
        )?;
        assert_eq!(
            output.status.code(),
            Some(i32::from(ngterm_session::server::EXIT_USAGE))
        );
        assert!(stderr(&output).contains("attach-bridge requires"));
    }
    assert!(namespace.session_names().is_empty());
    Ok(())
}

/// How long a client whose terminal stopped reading may take past the close deadline before the test calls it stuck.
#[cfg(unix)]
const LEAVE_LIMIT: Duration = Duration::from_secs(15);

#[cfg(unix)]
#[test]
fn a_session_that_ends_while_its_terminal_reads_nothing_ends_its_client_by_the_close_deadline() -> TestResult {
    let namespace = Namespace::new()?;
    // far more output than the terminal and the connection hold, then the end
    let program = "head -c 3000000 /dev/zero | tr '\\0' x; exit 7";
    let mut client = namespace.attach_unread(&["unread", "/bin/sh", "-c", program])?;
    client.wait_raw();
    let status = client
        .exit_within(LEAVE_LIMIT)?
        .ok_or("the client never left a terminal that stopped reading")?;
    assert_eq!(status.code(), Some(7));
    assert!(client.line_mode()?, "the client left the terminal in raw mode");
    Ok(())
}

/// More output than the client's budget and the terminal's queue hold: the stream's reader waits on the budget and
/// never reads the exit, so the client learns the session's end from the server.
#[cfg(unix)]
#[test]
fn a_session_that_ends_past_its_clients_budget_ends_its_client_by_the_close_deadline() -> TestResult {
    let namespace = Namespace::new()?;
    let program = "head -c 12000000 /dev/zero | tr '\\0' x; exit 7";
    let mut client = namespace.attach_unread(&["over", "/bin/sh", "-c", program])?;
    client.wait_raw();
    let status = client
        .exit_within(LEAVE_LIMIT)?
        .ok_or("the client never left a terminal that stopped reading")?;
    // the exit status when the reader got to it, else the session gone
    assert!(matches!(status.code(), Some(7 | 1)), "{status}");
    assert!(client.line_mode()?, "the client left the terminal in raw mode");
    Ok(())
}

/// A client attached by an app daemon's name to the stand-in the server lists under its old name, its reader held
/// back by the budget: the server still lists the session, so the client stays attached past the close deadline.
#[cfg(unix)]
#[test]
fn a_client_held_back_on_a_stand_in_stays_while_the_server_lists_its_old_name() -> TestResult {
    const DAEMON: &str = "ngterm-00112233445566778899aabbccddeeff";
    const LEGACY: &str = "agterm-00112233445566778899aabbccddeeff";
    let namespace = Namespace::new()?;
    let creator = namespace.attach_unread(&[LEGACY, "/bin/sh", "-c", "yes"])?;
    creator.wait_raw();
    support::wait_for("the stand-in", || namespace.session_names(), |names| *names == [LEGACY]);
    let mut client = namespace.attach_unread(&[DAEMON, "/bin/sh", "-c", "yes"])?;
    client.wait_raw();
    let held = ngterm_session::attach_tty::CLOSE_BUDGET + 4 * Duration::from_millis(500) + Duration::from_secs(2);
    let ended = client.exit_within(held)?;
    assert_eq!(ended, None, "the client took a listed stand-in as gone");
    assert_eq!(namespace.session_names(), [LEGACY]);
    Ok(())
}

/// The detach key on a terminal that stopped reading while output is still queued for it: the client leaves the
/// terminal by the close deadline, in its own mode, and the session stays.
#[cfg(unix)]
#[test]
fn the_detach_key_leaves_a_terminal_that_stopped_reading_by_the_close_deadline() -> TestResult {
    let namespace = Namespace::new()?;
    let marks = tempfile::tempdir()?;
    let (go, done) = (marks.path().join("go"), marks.path().join("done"));
    // more than the terminal holds, less than the client's output queue, so the client still reads the key
    let program = format!(
        "while [ ! -e '{go}' ]; do sleep 0.05; done; head -c {burst} /dev/zero | tr '\\0' x; : > '{done}'; exec sleep 600",
        go = go.display(),
        done = done.display(),
        burst = 32 * 1024,
    );
    let mut client = namespace.attach_unread(&["detached", "/bin/sh", "-c", &program])?;
    client.wait_raw();
    std::fs::write(&go, "")?;
    support::wait_for("the output", || done.exists(), |written| *written);
    // the output reaches the client, and its terminal is full by now
    std::thread::sleep(Duration::from_millis(500));
    client.press(b"\x1c")?;
    let status = client
        .exit_within(ngterm_session::attach_tty::CLOSE_BUDGET + Duration::from_secs(3))?
        .ok_or("the detached client never left a terminal that stopped reading")?;
    assert_eq!(status.code(), Some(0), "{status}");
    assert!(client.line_mode()?, "the client left the terminal in raw mode");
    assert_eq!(namespace.session_names(), ["detached"]);
    Ok(())
}

/// A client of the session "endless" on a terminal that reads nothing, once `yes` there filled its output queue and
/// its budget.
#[cfg(unix)]
fn attach_flooded(namespace: &Namespace) -> TestResult<binary::Unread> {
    let marks = tempfile::tempdir()?;
    let (go, started) = (marks.path().join("go"), marks.path().join("started"));
    let program = format!(
        "while [ ! -e '{go}' ]; do sleep 0.05; done; : > '{started}'; exec yes",
        go = go.display(),
        started = started.display(),
    );
    let client = namespace.attach_unread(&["endless", "/bin/sh", "-c", &program])?;
    client.wait_raw();
    std::fs::write(&go, "")?;
    support::wait_for("the output", || started.exists(), |started| *started);
    std::thread::sleep(Duration::from_millis(500));
    Ok(client)
}

/// The detach key on a terminal that stopped reading while the session's output does not stop: the output the client
/// queued fills its queue, yet the key goes ahead of it, and the client leaves the terminal by the close deadline.
#[cfg(unix)]
#[test]
fn the_detach_key_goes_ahead_of_a_full_output_queue() -> TestResult {
    let namespace = Namespace::new()?;
    let mut client = attach_flooded(&namespace)?;
    client.press(b"\x1c")?;
    let status = client
        .exit_within(ngterm_session::attach_tty::CLOSE_BUDGET + Duration::from_secs(3))?
        .ok_or("the detach key waited behind the output queued for a terminal that stopped reading")?;
    assert_eq!(status.code(), Some(0), "{status}");
    assert!(client.line_mode()?, "the client left the terminal in raw mode");
    assert_eq!(namespace.session_names(), ["endless"]);
    Ok(())
}

/// A lone escape typed on a terminal that stopped reading while the session's output does not stop: its quiet ends
/// while the output queue is full, so the detach key typed after it still detaches.
#[cfg(unix)]
#[test]
fn a_held_escape_is_given_up_ahead_of_a_full_output_queue() -> TestResult {
    let namespace = Namespace::new()?;
    let mut client = attach_flooded(&namespace)?;
    client.press(b"\x1b")?;
    std::thread::sleep(Duration::from_millis(500));
    client.press(b"\x1c")?;
    let status = client
        .exit_within(ngterm_session::attach_tty::CLOSE_BUDGET + Duration::from_secs(3))?
        .ok_or("the escape stayed held, and the detach key went to the session with it")?;
    assert_eq!(status.code(), Some(0), "{status}");
    assert!(client.line_mode()?, "the client left the terminal in raw mode");
    assert_eq!(namespace.session_names(), ["endless"]);
    Ok(())
}

/// Keys typed on a terminal that stopped reading while the session's output does not stop: each goes ahead of the
/// output, yet lets no more output into the queue, so the client's memory does not grow with the keys.
#[cfg(target_os = "linux")]
#[test]
fn keys_ahead_of_a_full_output_queue_keep_the_output_held_back() -> TestResult {
    let namespace = Namespace::new()?;
    let mut client = attach_flooded(&namespace)?;
    let resident = || -> TestResult<u64> {
        let status = std::fs::read_to_string(format!("/proc/{}/status", client.child.id()))?;
        let kib = status
            .lines()
            .find_map(|line| line.strip_prefix("VmRSS:"))
            .and_then(|value| value.trim().trim_end_matches("kB").trim().parse().ok())
            .ok_or("no VmRSS")?;
        Ok(kib)
    };
    let before = resident()?;
    for _ in 0..128 {
        client.press(b"a")?;
        std::thread::sleep(Duration::from_millis(50));
    }
    let grown = resident()?.saturating_sub(before);
    assert!(
        grown < 6 * 1024,
        "the client's memory grew by {grown} KiB with 128 keys: each let more output into the queue"
    );
    client.press(b"\x1c")?;
    let status = client
        .exit_within(ngterm_session::attach_tty::CLOSE_BUDGET + Duration::from_secs(3))?
        .ok_or("the detach key waited behind the output")?;
    assert_eq!(status.code(), Some(0), "{status}");
    Ok(())
}

/// A client stopped while its session ends and its server stops, then resumed on a terminal that still reads nothing:
/// the output it still holds does not keep it from the reattach that fails, and it leaves the terminal by a deadline.
#[cfg(unix)]
#[test]
fn a_client_resumed_after_its_server_stopped_leaves_a_terminal_that_reads_nothing() -> TestResult {
    let namespace = Namespace::new()?;
    let program = "sleep 1; head -c 8000000 /dev/zero | tr '\\0' x";
    let mut client = namespace.attach_unread(&["stopped", "/bin/sh", "-c", program])?;
    support::wait_for(
        "the client's attach",
        || {
            ngterm_session::client::Client::new(&namespace.directory)
                .api()
                .ok()
                .flatten()
                .and_then(|mut api| api.list().ok())
                .is_some_and(|sessions| sessions.iter().any(|session| session.clients == 1))
        },
        |attached| *attached,
    );
    client.signal(libc::SIGSTOP)?;
    // an api call would keep the server up, and the stopped client cannot reap it: its socket is watched instead
    let socket = namespace.directory.join(ngterm_session::endpoint::SOCKET_FILE_NAME);
    support::wait_for("the server's stop", || socket.exists(), |exists| !exists);
    client.signal(libc::SIGCONT)?;
    let status = client
        .exit_within(LEAVE_LIMIT)?
        .ok_or("the resumed client never left a terminal that stopped reading")?;
    assert_eq!(status.code(), Some(1), "{status}");
    assert!(client.line_mode()?, "the client left the terminal in raw mode");
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_signalled_client_restores_its_terminal_at_once_and_ends_by_the_signal() -> TestResult {
    use std::os::unix::process::ExitStatusExt as _;
    let namespace = Namespace::new()?;
    let mut client = namespace.attach_unread(&["signalled", "/bin/sh", "-c", "yes"])?;
    client.wait_raw();
    // the terminal is full by now, and the client waits on it
    std::thread::sleep(Duration::from_millis(500));
    client.signal(libc::SIGTERM)?;
    let status = client
        .exit_within(Duration::from_secs(5))?
        .ok_or("a signalled client waited on a terminal that stopped reading")?;
    assert_eq!(status.signal(), Some(libc::SIGTERM));
    assert!(client.line_mode()?, "the signal left the terminal in raw mode");
    Ok(())
}
