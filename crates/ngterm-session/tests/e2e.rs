//! The session server end to end, on every OS, through the `ngterm-session` binary and the client library together:
//! the server is started by the binary's `attach`, detached from it and from the test, and every later step reaches
//! it over its endpoint as ngterm's own clients do. A session is created, attached to, typed into, read with `screen`
//! and detached from; a client killed with its whole process tree leaves the session and the server running, and a
//! reattach through the library starts from a snapshot that shows the very screen `screen` read; `type` reaches the
//! attached client, the client's input reaches `screen`; `print` reaches an attached client; a binary of another
//! build hands the server over on its attach, keeping the screen, the printed text on it; `list`, `kill` (a program
//! that ignores the hangup outlives it, on Unix) and `kill --force` end it all, and the server stops by itself. On
//! Linux and macOS, a session whose script names PowerShell finds .NET's named-mutex directories made first. A
//! session created with a hold runs its program only once a viewer leads it, on Unix through the binary's held runner.
//! A binary staged as another build takes over every session of the old one: each program and screen carries over,
//! and a terminal attached through the handoff is attached again to the new server, its keys reaching the session.
//!
//! Each test has a private namespace that only `NGTERM_LIVE_DIR` names, every child the test's environment without the
//! live ngterm's `NGTERM_*` and `AGTERM_*` variables (`binary::Namespace`); its sessions are killed at its
//! end.

#[expect(
    dead_code,
    reason = "the helpers serve the pane, lead, snapshot, attach, api, client, host, cli and e2e tests alike"
)]
mod support;

#[expect(dead_code, reason = "the helpers serve the cli and e2e tests alike")]
mod binary;

use std::path::Path;
use std::time::Duration;

use binary::{Answers, COLS, Namespace, Outer, ROWS, spec, stderr, stdout, with_shell};
use ngterm_ghostty_vt::Terminal;
use ngterm_session::client::{AttachEvent, AttachReader, Attachment, Client};
use ngterm_session::protocol::{AttachRequest, GridSize, Managed, ReplyMetadata, Screen, Welcome};
use ngterm_session::server::api::read_screen;
use support::{TestResult, script, shown, stage, tagged, wait_for_exit};

/// The session the round trip keeps alive.
const NAME: &str = "e2e";

/// Long enough that a typed command wraps, even in a short checkout path.
const PROMPT: &str = "e2e-ready-e2e-ready-e2e-ready-e2e-ready-e2e-ready-e2e-ready-e2e-ready-e2e-ready-";

/// What a terminal's screen shows, as `screen` prints it without its revision: `cols rows x y alternate`, then the
/// text.
fn view(screen: &Screen) -> String {
    format!(
        "{} {} {} {} {}\n{}",
        screen.columns,
        screen.rows,
        screen.cursor_column,
        screen.cursor_row,
        u8::from(screen.alternate),
        screen.text
    )
}

/// `screen [--all] <name>` through the binary, until its text holds `needle`; what it printed without the revision
/// (as [`view`] puts it).
fn screen_showing(namespace: &Namespace, name: &str, all: bool, needle: &str) -> String {
    let mut args = vec!["screen"];
    if all {
        args.push("--all");
    }
    args.push(name);
    support::wait_for(
        &format!("{needle:?} on the screen of {name}"),
        || {
            namespace
                .run(&args, b"", &[])
                .ok()
                .filter(|output| output.status.success())
                .and_then(|output| Some(stdout(&output).split_once(' ')?.1.to_owned()))
                .unwrap_or_default()
        },
        |screen| screen.split_once('\n').is_some_and(|(_, text)| text.contains(needle)),
    )
}

/// A command's output and, on Windows, the prompt cmd writes after it: nothing more from the command is pending
/// when this screen is compared with a later snapshot.
fn screen_after_command(namespace: &Namespace, word: &str) -> String {
    session_after_command(namespace, NAME, false, word)
}

/// [`screen_after_command`] for the session `name`, its scrollback too when `all`.
fn session_after_command(namespace: &Namespace, name: &str, all: bool, word: &str) -> String {
    let output = format!("got:{word}");
    let needle = if cfg!(windows) {
        format!("{output}\n\n{PROMPT}>")
    } else {
        output
    };
    screen_showing(namespace, name, all, &needle)
}

/// Waits for `list` through the binary to show `name` with `clients` clients attached.
fn wait_for_clients(namespace: &Namespace, name: &str, clients: u32) {
    wait_for_clients_while(namespace, name, clients, || ());
}

/// Waits for the list to show `client` attached to `name` again; fails at once if `client` ends.
fn wait_for_reattach(namespace: &Namespace, name: &str, client: &mut Outer) {
    wait_for_clients_while(namespace, name, 1, || {
        let code = client.exit_code();
        let shown = client.text();
        assert!(
            matches!(code, Ok(None)),
            "the client ended ({code:?}), it showed {shown:?}"
        );
    });
}

/// [`wait_for_clients`], `check` called before each read of the list.
fn wait_for_clients_while(namespace: &Namespace, name: &str, clients: u32, mut check: impl FnMut()) {
    let prefix = format!("name={name}\t");
    let count = format!("\tclients={clients}\t");
    support::wait_for(
        &format!("{name} with {clients} clients in the list"),
        || {
            check();
            namespace
                .run(&["list"], b"", &[])
                .map(|output| stdout(&output))
                .unwrap_or_default()
        },
        |list| {
            list.lines()
                .any(|line| line.starts_with(&prefix) && line.contains(&count))
        },
    );
}

/// `list --short` through the binary.
fn short_list(namespace: &Namespace) -> TestResult<String> {
    let listed = namespace.run(&["list", "--short"], b"", &[])?;
    assert_eq!(listed.status.code(), Some(0), "{}", stderr(&listed));
    Ok(stdout(&listed))
}

/// The running server, asked through the library, and the same server as the binary's `version` reports it.
fn running_server(namespace: &Namespace) -> TestResult<Welcome> {
    let server = namespace.server()?.ok_or("no server runs")?;
    let version = namespace.run(&["version"], b"", &[])?;
    assert_eq!(version.status.code(), Some(0), "{}", stderr(&version));
    let line = format!("server\t{} (pid {})\n", server.build, server.pid);
    assert!(stdout(&version).contains(&line), "{}", stdout(&version));
    Ok(server)
}

/// The text a terminal shows of what `reader` sends until `done` holds for it.
fn read_until(reader: &mut AttachReader, done: impl Fn(&str) -> bool) -> TestResult<String> {
    let mut bytes = Vec::new();
    while !done(&shown(&bytes)) {
        match reader.recv()? {
            Some(AttachEvent::Output { data, .. } | AttachEvent::SnapshotChunk(data)) => bytes.extend_from_slice(&data),
            Some(AttachEvent::Exit(status)) => return Err(format!("the session ended: {status:?}").into()),
            Some(_) => {}
            None => return Err(format!("the stream ended: {:?}", shown(&bytes)).into()),
        }
    }
    Ok(shown(&bytes))
}

fn enter() -> &'static str {
    if cfg!(windows) { "\r" } else { "\n" }
}

#[test]
fn a_session_outlives_its_clients_and_an_update_through_the_binary_and_the_library() -> TestResult {
    let staged = tempfile::tempdir()?;
    let mut namespace = Namespace::new()?;
    namespace.executable = stage(staged.path(), "e2e-a")?;
    assert!(namespace.server()?.is_none(), "a server before the first attach");

    let server = attach_type_read_and_detach(&namespace)?;
    let screen = attach_and_kill_the_client(&namespace, &server)?;
    let attachment = reattach_to_the_same_screen(&namespace, &screen)?;
    type_both_ways(&namespace, attachment)?;
    print_into_an_attached_client(&namespace)?;
    hand_over_on_an_attach_of_another_build(&namespace, staged.path(), &server)?;

    let killed = namespace.run(&["kill", NAME], b"", &[])?;
    assert_eq!(killed.status.code(), Some(0), "{}", stderr(&killed));
    assert_eq!(stdout(&killed), format!("killed session {NAME}\n"));
    assert_eq!(short_list(&namespace)?, "");
    Ok(())
}

/// The binary's `attach` starts the server and creates the session; typed into, read with `screen` and detached from
/// with Ctrl+\, the session runs on with no client. The server, which runs in a process of its own; its welcome.
fn attach_type_read_and_detach(namespace: &Namespace) -> TestResult<Welcome> {
    let prompt = format!("{PROMPT}$G");
    let mut first = namespace.attach(&with_shell(NAME), &[("PROMPT", &prompt)], &Answers::basic())?;
    first.type_line(&tagged("one"))?;
    first.expect("got:one");
    let server = running_server(namespace)?;
    assert_eq!(server.build, "e2e-a");
    assert_ne!(server.pid, std::process::id(), "the server runs in the test");
    assert_ne!(server.pid, first.child.pid(), "the server is the attach");

    let screen = screen_after_command(namespace, "one");
    let header: Vec<&str> = screen.lines().next().unwrap_or_default().split(' ').collect();
    assert_eq!(&header[..2], [COLS.to_string(), ROWS.to_string()], "{screen}");

    first.write(b"\x1c")?;
    assert_eq!(first.wait()?, 0, "the detach's status");
    wait_for_clients(namespace, NAME, 0);
    assert_eq!(short_list(namespace)?, format!("{NAME}\n"));
    Ok(server)
}

/// Another attach through the binary, typed into, then killed with its process tree: the session and its server
/// (the same process) run on, the client gone from the list. The screen then, as [`screen_showing`] reads it.
fn attach_and_kill_the_client(namespace: &Namespace, server: &Welcome) -> TestResult<String> {
    let mut second = namespace.attach(&[NAME], &[], &Answers::basic())?;
    second.expect("got:one");
    second.type_line(&tagged("two"))?;
    second.expect("got:two");
    wait_for_clients(namespace, NAME, 1);

    second.kill()?;
    wait_for_clients(namespace, NAME, 0);
    assert_eq!(running_server(namespace)?.pid, server.pid, "another server serves");
    Ok(screen_after_command(namespace, "two"))
}

/// An attach to the session through the library at the outer terminal's grid; the terminal its snapshot builds.
fn attach_through_the_library(namespace: &Namespace) -> TestResult<(Attachment, Terminal)> {
    let mut attachment = Client::new(&namespace.directory).attach(AttachRequest {
        name: NAME.to_owned(),
        create: None,
        size: GridSize { cols: COLS, rows: ROWS },
        managed: None,
        metadata: ReplyMetadata::default(),
    })?;
    let mut terminal: Option<Terminal> = None;
    loop {
        match attachment.reader.recv()? {
            Some(AttachEvent::SnapshotBegin { size, .. }) => {
                terminal = Some(Terminal::new(size.cols, size.rows).map_err(|err| format!("{err:?}"))?);
            }
            Some(AttachEvent::SnapshotChunk(data)) => {
                terminal.as_mut().ok_or("a chunk before its snapshot")?.vt_write(&data);
            }
            Some(AttachEvent::SnapshotEnd) => break,
            Some(AttachEvent::Exit(status)) => return Err(format!("the session ended: {status:?}").into()),
            Some(_) => {}
            None => return Err("the stream ended before its snapshot".into()),
        }
    }
    Ok((attachment, terminal.ok_or("no snapshot")?))
}

/// A reattach through the library: its snapshot, fed into a terminal of the client's own, shows `screen`, the screen
/// the binary read before. The attachment.
fn reattach_to_the_same_screen(namespace: &Namespace, screen: &str) -> TestResult<Attachment> {
    let (attachment, mut terminal) = attach_through_the_library(namespace)?;
    let shown = read_screen(&mut terminal, 0, false).map_err(|err| format!("{err:?}"))?;
    assert_eq!(view(&shown), screen, "the reattach's screen");
    Ok(attachment)
}

/// `type` through the binary reaches the attached library client, and the client's input reaches `screen`; then it
/// detaches.
fn type_both_ways(namespace: &Namespace, mut attachment: Attachment) -> TestResult {
    let typed = namespace.run(&["type", NAME], format!("{}\r", tagged("three")).as_bytes(), &[])?;
    assert_eq!(typed.status.code(), Some(0), "{}", stderr(&typed));
    read_until(&mut attachment.reader, |text| text.contains("got:three"))?;

    attachment
        .writer
        .input(format!("{}{}", tagged("four"), enter()).as_bytes())?;
    read_until(&mut attachment.reader, |text| text.contains("got:four"))?;
    screen_after_command(namespace, "four");

    attachment.writer.detach()?;
    while attachment.reader.recv()?.is_some() {}
    wait_for_clients(namespace, NAME, 0);
    Ok(())
}

/// The binary staged again as another build: its attach hands the server over to it, and the session, its screen
/// and its scrollback, what `print` wrote into it included, carry over to the new server; the old one ends.
/// Detached at the end.
fn hand_over_on_an_attach_of_another_build(namespace: &Namespace, root: &Path, old: &Welcome) -> TestResult {
    let before = screen_showing(namespace, NAME, true, "printed by-cli");
    assert_eq!(stage(root, "e2e-b")?, namespace.executable);

    let mut third = namespace.attach(&[NAME], &[], &Answers::basic())?;
    third.expect("got:four");
    let new = running_server(namespace)?;
    assert_eq!(new.build, "e2e-b");
    assert_ne!(new.pid, old.pid, "the old server serves");
    wait_for_exit(old.pid, "the old server's end");
    assert_eq!(
        screen_showing(namespace, NAME, true, "got:four"),
        before,
        "the screen after the update, the printed text on it"
    );

    third.type_line(&tagged("five"))?;
    third.expect("got:five");
    third.write(b"\x1c")?;
    assert_eq!(third.wait()?, 0, "the detach's status");
    wait_for_clients(namespace, NAME, 0);
    Ok(())
}

/// `print` through the binary reaches a client attached through the library, as its program's output would, and
/// `screen`; then the client detaches.
fn print_into_an_attached_client(namespace: &Namespace) -> TestResult {
    let (mut attachment, _) = attach_through_the_library(namespace)?;
    let printed = namespace.run(&["print", NAME, "printed", "by-cli"], b"", &[])?;
    assert_eq!(printed.status.code(), Some(0), "{}", stderr(&printed));
    read_until(&mut attachment.reader, |text| text.contains("printed by-cli"))?;
    screen_showing(namespace, NAME, false, "printed by-cli");
    attachment.writer.detach()?;
    while attachment.reader.recv()?.is_some() {}
    Ok(())
}

/// The program of a session that ignores the hangup (Unix) and runs each line typed into it; it prints `ready` once
/// it ignores the hangup.
fn stubborn_argv() -> Vec<String> {
    if cfg!(windows) {
        binary::shell_argv()
            .into_iter()
            .chain(["echo".to_owned(), "ready".to_owned()])
            .collect()
    } else {
        [
            "/bin/sh",
            "-c",
            "trap '' HUP; echo ready; while read line; do eval \"$line\"; done",
        ]
        .map(str::to_owned)
        .to_vec()
    }
}

#[test]
fn kill_and_kill_force_end_the_listed_sessions_and_the_server_stops() -> TestResult {
    let namespace = Namespace::new()?;
    let server = start_from_an_attach_killed_at_once(&namespace)?;
    namespace.create("stubborn", spec(stubborn_argv()))?;
    // its program ignores the hangup from here on, read back from its screen
    screen_showing(&namespace, "stubborn", false, "ready");
    list_both_unattached(&namespace)?;

    let plain = namespace.run(&["kill", "plain"], b"", &[])?;
    assert_eq!(plain.status.code(), Some(0), "{}", stderr(&plain));
    assert_eq!(stdout(&plain), "killed session plain\n");
    assert_eq!(short_list(&namespace)?, "stubborn\n");
    if cfg!(unix) {
        let refused = namespace.run(&["kill", "stubborn"], b"", &[])?;
        assert_eq!(refused.status.code(), Some(1), "the hangup ended it");
        assert!(
            stderr(&refused).contains("did not end after its hangup"),
            "{}",
            stderr(&refused)
        );
        assert_eq!(short_list(&namespace)?, "stubborn\n");
    }
    let forced = namespace.run(&["kill", "--force", "stubborn"], b"", &[])?;
    assert_eq!(forced.status.code(), Some(0), "{}", stderr(&forced));
    assert_eq!(stdout(&forced), "killed session stubborn\n");
    assert_eq!(short_list(&namespace)?, "");

    // no session and no client: the server stops by itself
    wait_for_exit(server.pid, "the idle server's end");
    assert!(namespace.server()?.is_none());
    Ok(())
}

/// The session `plain` created by the binary's `attach`, which starts the server and is then killed with its process
/// tree: the server, detached from it, runs on. Its welcome.
fn start_from_an_attach_killed_at_once(namespace: &Namespace) -> TestResult<Welcome> {
    let mut starter = namespace.attach(&with_shell("plain"), &[], &Answers::basic())?;
    starter.type_line(&tagged("plain"))?;
    starter.expect("got:plain");
    let server = running_server(namespace)?;
    starter.kill()?;
    wait_for_clients(namespace, "plain", 0);
    assert_eq!(running_server(namespace)?.pid, server.pid, "another server serves");
    Ok(server)
}

/// `list` shows `plain` and `stubborn`, in that order, each with its program's pid and no client.
fn list_both_unattached(namespace: &Namespace) -> TestResult {
    let listed = namespace.run(&["list"], b"", &[])?;
    assert_eq!(listed.status.code(), Some(0), "{}", stderr(&listed));
    let lines: Vec<String> = stdout(&listed).lines().map(str::to_owned).collect();
    assert_eq!(lines.len(), 2, "{lines:?}");
    for (line, name) in lines.iter().zip(["plain", "stubborn"]) {
        assert!(line.starts_with(&format!("name={name}\tpid=")), "{line}");
        assert!(line.contains("\tclients=0\tcreated="), "{line}");
    }
    Ok(())
}

/// .NET's named-mutex directories before a session's PowerShell starts (`ngterm-pty`'s `unix::dotnet`), through the
/// server's own spawn: a session whose script names `pwsh` finds them owner-only in its runtime directory, or under
/// its home without one; a runtime directory that does not exist, or a `.dotnet` that others can write, gets nothing
/// more made, and a session without PowerShell gets nothing.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn a_session_that_runs_powershell_finds_the_dotnet_mutex_directories_made_first() -> TestResult {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    const MUTEX_DIRECTORIES: [&str; 3] = [".dotnet", ".dotnet/shm", ".dotnet/lockfiles"];
    let mode = |path: &Path| fs::metadata(path).map(|metadata| metadata.permissions().mode() & 0o777);
    let namespace = Namespace::new()?;
    let root = tempfile::tempdir()?;
    let start = |name: &str, script: &str, runtime: Option<&Path>, home: &Path| -> TestResult {
        let mut spec = spec(vec![
            "/bin/sh".to_owned(),
            "-c".to_owned(),
            format!("echo ready-{name}; {script}; exec cat"),
        ]);
        spec.env
            .retain(|(key, _)| !["XDG_RUNTIME_DIR", "TMPDIR", "HOME"].contains(&key.as_str()));
        spec.env.push(("HOME".to_owned(), home.to_string_lossy().into_owned()));
        spec.cwd = Some(root.path().to_string_lossy().into_owned());
        if let Some(runtime) = runtime {
            for key in ["XDG_RUNTIME_DIR", "TMPDIR"] {
                spec.env.push((key.to_owned(), runtime.to_string_lossy().into_owned()));
            }
        }
        namespace.create(name, spec)?;
        screen_showing(&namespace, name, false, &format!("ready-{name}"));
        Ok(())
    };
    let unused_home = root.path().join("unused-home");

    let runtime = root.path().join("runtime");
    fs::create_dir(&runtime)?;
    start("pwsh", ": pwsh -NoLogo", Some(&runtime), &unused_home)?;
    for below in MUTEX_DIRECTORIES {
        assert_eq!(mode(&runtime.join(below))?, 0o700, "{below}");
    }

    let home = root.path().join("home");
    fs::create_dir(&home)?;
    start("home", ": /usr/bin/pwsh", None, &home)?;
    let shared = home.join(".dotnet/corefx/Runtime/SharedMemory");
    for below in ["", ".dotnet", ".dotnet/shm", ".dotnet/lockfiles"] {
        assert_eq!(mode(&shared.join(below))?, 0o700, "{below}");
    }

    let open = root.path().join("open");
    fs::create_dir_all(open.join(".dotnet"))?;
    fs::set_permissions(open.join(".dotnet"), fs::Permissions::from_mode(0o777))?;
    start("open", ": powershell", Some(&open), &unused_home)?;
    assert_eq!(mode(&open.join(".dotnet"))?, 0o777);
    assert!(!open.join(".dotnet/shm").exists());

    let missing = root.path().join("missing");
    start("missing", ": pwsh", Some(&missing), &unused_home)?;
    assert!(!missing.exists());

    let plain = root.path().join("plain");
    fs::create_dir(&plain)?;
    start("plain", ": bash", Some(&plain), &unused_home)?;
    assert_eq!(fs::read_dir(&plain)?.count(), 0);
    assert!(!unused_home.exists());
    Ok(())
}

#[test]
fn a_held_sessions_program_runs_only_once_a_viewer_leads_it() -> TestResult {
    let namespace = Namespace::new()?;
    let dir = tempfile::tempdir()?;
    let marker = dir.path().join("ran");
    let line = if cfg!(windows) {
        format!("echo ran> \"{}\"", marker.display())
    } else {
        format!("echo ran > '{}'", marker.display())
    };
    let mut held = script(&line);
    held.hold = Some(Duration::from_secs(3600));
    namespace.create("held", held)?;
    std::thread::sleep(Duration::from_millis(500));
    assert!(!marker.exists(), "the program ran before a viewer led");

    let viewer = Client::new(&namespace.directory).attach(AttachRequest {
        name: "held".to_owned(),
        create: None,
        size: GridSize { cols: COLS, rows: ROWS },
        managed: Some(Managed {
            nonce: "viewer".to_owned(),
            claim: true,
            reclaim: None,
        }),
        metadata: ReplyMetadata::default(),
    })?;
    support::wait_for(
        "the held program's marker",
        || std::fs::read_to_string(&marker).unwrap_or_default(),
        |text| text.trim_end() == "ran",
    );
    drop(viewer);
    Ok(())
}

#[test]
fn a_handoff_to_another_staged_build_keeps_every_session_and_an_attached_terminal() -> TestResult {
    let staged = tempfile::tempdir()?;
    let mut namespace = Namespace::new()?;
    namespace.executable = stage(staged.path(), "many-a")?;
    let prompt = format!("{PROMPT}$G");
    let prompted = [("PROMPT", prompt.as_str())];
    let mut attached = namespace.attach(&with_shell("attached"), &prompted, &Answers::basic())?;
    attached.type_line(&tagged("attached-before"))?;
    attached.expect("got:attached-before");
    let mut detached = namespace.attach(&with_shell("detached"), &prompted, &Answers::basic())?;
    detached.type_line(&tagged("detached-before"))?;
    detached.expect("got:detached-before");
    detached.write(b"\x1c")?;
    assert_eq!(detached.wait()?, 0, "the detach's status");
    wait_for_clients(&namespace, "detached", 0);
    let old = running_server(&namespace)?;
    assert_eq!(old.build, "many-a");
    let programs = session_programs(&namespace)?;
    let screens = [
        session_after_command(&namespace, "attached", true, "attached-before"),
        session_after_command(&namespace, "detached", true, "detached-before"),
    ];

    // a root of its own: Windows cannot replace the executable the attached client still runs
    let update = tempfile::tempdir()?;
    namespace.executable = stage(update.path(), "many-b")?;
    let mut again = namespace.attach(&["detached"], &[], &Answers::basic())?;
    again.expect("got:detached-before");
    let new = running_server(&namespace)?;
    assert_eq!(new.build, "many-b");
    assert_ne!(new.pid, old.pid, "the old server serves");
    wait_for_exit(old.pid, "the old server's end");
    assert_eq!(
        session_programs(&namespace)?,
        programs,
        "the same programs after the handoff"
    );
    assert_eq!(
        [
            session_after_command(&namespace, "attached", true, "attached-before"),
            session_after_command(&namespace, "detached", true, "detached-before"),
        ],
        screens,
        "the screens after the handoff"
    );

    // the terminal attached through the handoff is attached again to the new server, and its keys reach the session
    wait_for_reattach(&namespace, "attached", &mut attached);
    attached.type_line(&tagged("attached-after"))?;
    attached.expect("got:attached-after");
    screen_showing(&namespace, "attached", false, "got:attached-after");
    again.type_line(&tagged("detached-after"))?;
    again.expect("got:detached-after");
    again.write(b"\x1c")?;
    assert_eq!(again.wait()?, 0, "the detach's status");
    Ok(())
}

/// Each session's name and its program's pid, as `list` through the binary shows them.
fn session_programs(namespace: &Namespace) -> TestResult<Vec<String>> {
    let listed = namespace.run(&["list"], b"", &[])?;
    assert_eq!(listed.status.code(), Some(0), "{}", stderr(&listed));
    Ok(stdout(&listed)
        .lines()
        .map(|line| line.split('\t').take(2).collect::<Vec<_>>().join("\t"))
        .collect())
}
