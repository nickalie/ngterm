//! Live sessions through the app across its relaunches: an update handoff, a prune and a confirmed reset. The GPUI
//! build in Live mode on a private Xvfb, else a headless weston (lavapipe), runs a staged `ngterm-session` (a copy of
//! the cargo-built one with a build id staged beside it, as `scripts/stage.sh` stages it, named by the debug build's
//! `NGTERM_SESSION_PATH`):
//!
//! - **The update**: the app quits with a live session running under build A and is relaunched on build B, staged
//!   with an id or in the release layout with none (its built id). Its launch
//!   asks A's server to hand the sessions over (`session_host::update`): B's server runs the same shell (its leader
//!   pid), the pane reattaches with its screen and takes input, the build record says the sessions were handed over,
//!   so a reset finds none predating the build. Before the quit, an orphan session no pane claims is pruned and the
//!   claimed one stays.
//! - **The update from an older protocol**: as the update, from a server that refuses this build's protocol
//!   (`OlderServer`, v0.2.14's). It hands its sessions over, or takes no handoff: then every row stays with the reason
//!   on its screen while its program runs on, the launch reap keeps the session that Recent Closed holds, and a reset
//!   gives each row a new session once the old server stopped.
//! - **The next start after a failed handoff**: with the cause gone, it moves the row and the full-screen program in it.
//! - **The reset**: with every session predating the build's record (seeded: a handoff that failed leaves sessions so),
//!   `live.reset --force` quits the app, which reopens itself, and the reopened instance ends the old session and
//!   starts the pane on a new one. After a handoff that failed at the same protocol, that session runs under a server
//!   of the new build, and a second reset finds nothing.
//!
//! Everything runs in a [`support::Sandbox`] (private bus, state, live-session namespace and Xvfb, else a headless
//! weston); the live sessions are killed through their own namespace's server at the end, and a reopened instance is
//! stopped. Without Xvfb or a seated weston, lavapipe and Ghostty's shell integration it skips (fails under
//! `NGTERM_REQUIRE_DISPLAY_TESTS`).
//!
//! Linux only: the app on a private Xvfb or headless weston with lavapipe, stopped by SIGTERM.

#![cfg(target_os = "linux")]

#[macro_use]
#[expect(dead_code, reason = "the sandbox serves the process tests too")]
mod support;

#[path = "../../ngterm-session/tests/support/older.rs"]
mod older;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime};

use ngterm_host::SessionHost as _;
use ngterm_session::build_id::Staged;
use ngterm_session::client::Client;
use ngterm_session::protocol::{AttachRequest, GridSize, ReplyMetadata, SessionSpec};
use ngterm_session::server::handoff::channel;
use ngterm_session::server::spawn::{HandoffAttempt, StartOptions};
use serde_json::{Value, json};
use support::live::{Sessions, call, eventually, find, ghostty_resources, session_executable, session_host};
use support::{GPUI, NO_SEATED_WESTON, Sandbox, TestResult, have, lavapipe_icd, seated_weston};

/// How long a quit may take.
const QUIT_DEADLINE: Duration = Duration::from_secs(10);

/// A staged root `<sandbox>/<name>` holding a copy of `executable` as `bin/ngterm-session` with the build `id` staged
/// beside it, renamed into place as `scripts/stage.sh` does, or with none, as a release package has it; the staged
/// executable. A child writes the copy, so no child another test forks meanwhile holds it open for writing when it
/// starts (`fakes::copy_executable`).
fn stage(sandbox: &Sandbox, executable: &Path, name: &str, id: Option<&str>) -> TestResult<PathBuf> {
    let staged = sandbox.path(name).join("bin/ngterm-session");
    std::fs::create_dir_all(staged.parent().ok_or("no parent")?)?;
    let temporary = staged.with_extension("new");
    ngterm_host::fakes::copy_executable(executable, &temporary)?;
    std::fs::rename(&temporary, &staged)?;
    if let Some(id) = id {
        Staged::write_beside(&staged, id)?;
    }
    Ok(staged)
}

/// The build id and pid of the namespace's running server.
fn server(dir: &str) -> Option<(String, u32)> {
    let api = Client::new(dir).api().ok()??;
    Some((api.welcome.build, api.welcome.pid))
}

/// A sandbox ready for a Live primary on a private Xvfb, else a headless weston (lavapipe), running the staged session
/// server `staged`, and the guard of its namespace's sessions.
fn live_sandbox(lavapipe: &Path, resources: &Path, staged: &Path, sandbox: &mut Sandbox) -> TestResult<Sessions> {
    if have("Xvfb") {
        sandbox.start_xvfb()?;
    } else {
        sandbox.start_weston()?;
    }
    sandbox.use_software_rendering(lavapipe);
    sandbox.set_env("GHOSTTY_RESOURCES_DIR", resources.to_string_lossy());
    sandbox.set_env(ngterm_session::launch::EXECUTABLE_OVERRIDE, staged.to_string_lossy());
    std::fs::write(sandbox.path("state/settings.json"), r#"{"restoreMode":"live"}"#)?;
    Ok(Sessions {
        executable: staged.to_owned(),
        dir: ngterm_core::live::socket_directory(&sandbox.path("state")),
    })
}

/// A private display the app can run on: Xvfb, as CI has it, else a headless weston with a seat.
fn have_display() -> bool {
    have("Xvfb") || seated_weston().is_some()
}

/// A new session, once its pane runs in a live session; its id.
fn live_session(sandbox: &Sandbox, log: &str) -> TestResult<String> {
    let sid = call(sandbox, "session.new", None, json!({}))?["id"]
        .as_str()
        .ok_or("no session id")?
        .to_owned();
    backed(sandbox, &sid).map_err(|err| format!("{err}\n{}", sandbox.log(log)))?;
    Ok(sid)
}

/// Waits until session `sid`'s panes run in live sessions.
fn backed(sandbox: &Sandbox, sid: &str) -> TestResult {
    eventually("the session live", || {
        call(sandbox, "tree", None, json!({}))
            .ok()
            .filter(|tree| find(tree, sid).is_some_and(|session| session["backedByLive"] == json!(true)))
            .map(|_| ())
    })
}

/// Session `sid`'s left pane's row of `live.list`, once its daemon is observed running.
fn running_row(sandbox: &Sandbox, sid: &str) -> TestResult<Value> {
    eventually("the pane's running daemon", || {
        let listing = call(sandbox, "live.list", None, json!({})).ok()?;
        listing["live"]["entries"]
            .as_array()?
            .iter()
            .find(|row| {
                row["sessionID"] == json!(sid) && row["pane"] == json!("left") && row["observation"] == json!("running")
            })
            .cloned()
    })
}

/// Types a line printing `marker` (split, so the echoed line never matches) into session `sid` and waits for it.
fn print_marker(sandbox: &Sandbox, sid: &str, marker: &str) -> TestResult {
    let (head, tail) = marker.split_at(marker.len() / 2);
    let line = format!("printf '%s%s\\n' {head} {tail}\n");
    call(sandbox, "session.type", Some(sid), json!({ "text": line }))?;
    shows(sandbox, sid, marker)
}

/// Waits until session `sid`'s screen or scrollback holds a line that is `marker`.
fn shows(sandbox: &Sandbox, sid: &str, marker: &str) -> TestResult {
    eventually(&format!("{marker} on the screen of {sid}"), || {
        let text = call(sandbox, "session.text", Some(sid), json!({ "all": true })).ok()?;
        text["text"]
            .as_str()?
            .lines()
            .any(|line| line.trim_end() == marker)
            .then_some(())
    })
}

/// Creates the session `name` running `sleep` in the namespace `dir` through the client library and detaches: a
/// session no pane claims.
fn orphan(dir: &str, executable: &Path, name: &str) -> TestResult {
    let attachment = Client::new(dir)
        .starting(StartOptions::new(executable))
        .attach(AttachRequest {
            name: name.to_owned(),
            create: Some(SessionSpec {
                argv: vec!["/bin/sh".to_owned(), "-c".to_owned(), "exec sleep 600".to_owned()],
                env: vec![("PATH".to_owned(), "/usr/bin:/bin".to_owned())],
                cwd: None,
                tracked_env: Vec::new(),
                hold: None,
            }),
            size: GridSize { cols: 80, rows: 24 },
            managed: None,
            metadata: ReplyMetadata::default(),
        })?;
    attachment.writer.detach()?;
    Ok(())
}

/// The process `pid` runs (a zombie counts as gone).
fn running(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .is_ok_and(|stat| stat.rsplit_once(") ").is_some_and(|(_, rest)| !rest.starts_with('Z')))
}

/// SIGTERMs the primary at `index`, waits for its exit within the quit deadline and checks it quit cleanly.
fn quit(sandbox: &mut Sandbox, index: usize, log: &str) -> TestResult {
    sandbox.terminate(index)?;
    let (status, _) = sandbox.wait_exit(index, QUIT_DEADLINE)?;
    assert_eq!(status.code(), Some(0), "{status:?}\n{}", sandbox.log(log));
    Ok(())
}

#[test]
fn an_update_hands_the_live_sessions_over_to_the_new_build_across_a_relaunch() -> TestResult {
    update_across_a_relaunch("live-update-test build a", Some("live-update-test build b"))
}

/// The release packages carry no staged id (`scripts/package-release.sh`): the new build is the binary alone, and its
/// id is the one it was built with. The old build's id is what a release before that id reported.
#[test]
fn an_update_to_a_release_install_with_no_staged_id_hands_the_live_sessions_over() -> TestResult {
    update_across_a_relaunch("ngterm-session 0.2.14", None)
}

/// The app quits with a live session on build `id_a` and relaunches on build B: staged with `id_b`, or in the release
/// layout without a staged id when `None`.
fn update_across_a_relaunch(id_a: &str, id_b: Option<&str>) -> TestResult {
    if !have_display() {
        skip!("no Xvfb, and {NO_SEATED_WESTON}");
    }
    let Some(lavapipe) = lavapipe_icd() else {
        skip!("no lavapipe ICD (scripts/fetch-lavapipe.sh)");
    };
    let Some(resources) = ghostty_resources() else {
        skip!("no Ghostty shell integration (scripts/build-ghostty-vt.sh)");
    };
    let executable = session_executable()?;
    let mut sandbox = Sandbox::new()?;
    let build_a = stage(&sandbox, &executable, "stage-a", Some(id_a))?;
    let build_b = stage(&sandbox, &executable, "stage-b", id_b)?;
    let id_b = id_b.unwrap_or(ngterm_session::build_id::built());
    let mut sessions = live_sandbox(&lavapipe, &resources, &build_a, &mut sandbox)?;
    let first = sandbox.start_gpui_primary("first.log")?;
    let sid = live_session(&sandbox, "first.log")?;
    print_marker(&sandbox, &sid, "beforeupdate")?;
    let before = running_row(&sandbox, &sid)?;
    let (build, old_server) = server(&sessions.dir).ok_or("no server runs")?;
    assert_eq!(build, id_a);
    prune_an_orphan(&sandbox, &sessions, &before)?;
    quit(&mut sandbox, first, "first.log")?;

    sandbox.set_env(ngterm_session::launch::EXECUTABLE_OVERRIDE, build_b.to_string_lossy());
    sessions.executable.clone_from(&build_b);
    let second = sandbox.start_gpui_primary("second.log")?;
    sandbox.wait_log("second.log", "live sessions handed over to this build")?;
    let (build, new_server) = server(&sessions.dir).ok_or("no server runs after the update")?;
    assert_eq!(build, id_b);
    assert_ne!(new_server, old_server, "a server of the new build runs the sessions");
    backed(&sandbox, &sid)?;
    let after = running_row(&sandbox, &sid)?;
    assert_eq!(
        (&after["daemon"], &after["leaderPID"]),
        (&before["daemon"], &before["leaderPID"]),
        "the same session and shell came through the update"
    );
    shows(&sandbox, &sid, "beforeupdate")?;
    print_marker(&sandbox, &sid, "afterupdate")?;
    let record: Value = serde_json::from_slice(&std::fs::read(sandbox.path("state/session-build.json"))?)?;
    assert_eq!((&record["id"], &record["handedOver"]), (&json!(id_b), &json!(true)));
    let refused = call(&sandbox, "live.reset", None, json!({ "force": true }))
        .err()
        .ok_or("a reset after a committed handoff found sessions to reset")?;
    assert!(
        refused
            .to_string()
            .contains("live.reset found no live session to reset"),
        "{refused}"
    );
    quit(&mut sandbox, second, "second.log")?;
    drop(sessions);
    Ok(())
}

/// The lavapipe ICD and Ghostty's resources, once a display the app can run on is there too; else what is missing.
fn app_tools() -> Result<(PathBuf, PathBuf), String> {
    if !have_display() {
        return Err(format!("no Xvfb, and {NO_SEATED_WESTON}"));
    }
    let lavapipe = lavapipe_icd().ok_or("no lavapipe ICD (scripts/fetch-lavapipe.sh)")?;
    let resources = ghostty_resources().ok_or("no Ghostty shell integration (scripts/build-ghostty-vt.sh)")?;
    Ok((lavapipe, resources))
}

/// An app of build A with its sessions on a server that an [`older::OlderServer`] stands before, and what each row had.
struct OldInstall {
    // the guards end the sessions first, then the stub lets the endpoint go
    front: Sessions,
    real: Sessions,
    older: older::OlderServer,
    sandbox: Sandbox,
    app: usize,
    rows: Vec<(String, Value)>,
    /// The daemon a Recent Closed entry holds, running.
    closed: String,
}

impl OldInstall {
    fn start((lavapipe, resources): &(PathBuf, PathBuf)) -> TestResult<Self> {
        let mut sandbox = Sandbox::new()?;
        let build_a = stage(
            &sandbox,
            &session_executable()?,
            "stage-a",
            Some("ngterm-session 0.2.14"),
        )?;
        let front = live_sandbox(lavapipe, resources, &build_a, &mut sandbox)?;
        let real = Sessions {
            executable: build_a.clone(),
            dir: ngterm_core::live::socket_directory(&sandbox.path("real")),
        };
        let keeper = format!("{}-keeper", ngterm_core::live::daemon_name(uuid::Uuid::nil()));
        orphan(&real.dir, &build_a, &keeper)?;
        let older = older::OlderServer::start(Path::new(&front.dir), Path::new(&real.dir))?;
        let app = sandbox.start_gpui_primary("first.log")?;
        let mut rows = Vec::new();
        for marker in ["firstbefore", "secondbefore"] {
            let sid = live_session(&sandbox, "first.log")?;
            print_marker(&sandbox, &sid, marker)?;
            let row = running_row(&sandbox, &sid)?;
            rows.push((sid, row));
        }
        let closed = close_with_its_daemon_running(&sandbox, &real.dir, &build_a)?;
        assert!(ngterm_session::host::ServerHost::new(&build_a, &real.dir).kill_batch(&[keeper]));
        Ok(Self {
            front,
            real,
            older,
            sandbox,
            app,
            rows,
            closed,
        })
    }

    /// Quits the app, turns its server into an old one and starts the app again on build B, as `layout` stages it.
    fn update(&mut self, hands_over: bool, layout: Layout) -> TestResult {
        quit(&mut self.sandbox, self.app, "first.log")?;
        self.older.grow_old(hands_over)?;
        let executable = session_executable()?;
        let build_b = match layout {
            Layout::Release => stage(&self.sandbox, &executable, "stage-b", None)?,
            Layout::Halfway => {
                let staged = stage(&self.sandbox, &executable, "stage-b", Some("live-update-test build b"))?;
                let mut written = Staged::beside(&staged).ok_or("no staged id")?;
                written.binary.size += 1;
                std::fs::write(
                    self.sandbox.path("stage-b").join(ngterm_session::build_id::STAGED_FILE),
                    written.render(),
                )?;
                assert_eq!(
                    ngterm_session::build_id::expected(&staged),
                    None,
                    "no build is expected"
                );
                staged
            }
            Layout::ReleaseDatedToTheOldestSession => {
                let staged = stage(&self.sandbox, &executable, "stage-b", None)?;
                let oldest = session_host(&self.real.executable, &self.real.dir)
                    .list()?
                    .iter()
                    .filter_map(|record| record.created_at)
                    .min()
                    .ok_or("no session to date")?;
                std::fs::write(
                    self.sandbox.path("state/session-build.json"),
                    json!({ "id": ngterm_session::build_id::built(), "changedAt": oldest }).to_string(),
                )?;
                staged
            }
        };
        self.sandbox
            .set_env(ngterm_session::launch::EXECUTABLE_OVERRIDE, build_b.to_string_lossy());
        self.front.executable = build_b;
        self.app = self.sandbox.start_gpui_primary("second.log")?;
        Ok(())
    }

    /// Every row is there, its program the one from before the update.
    fn check_rows(&self) -> TestResult {
        let tree = call(&self.sandbox, "tree", None, json!({}))?;
        for (sid, before) in &self.rows {
            assert!(find(&tree, sid).is_some(), "the update lost the row {sid}: {tree}");
            let after = running_row(&self.sandbox, sid)?;
            assert_eq!(
                (&after["daemon"], &after["leaderPID"]),
                (&before["daemon"], &before["leaderPID"])
            );
        }
        Ok(())
    }
}

/// How build B is staged for an update from an old server.
#[derive(Clone, Copy)]
enum Layout {
    /// The release layout: no staged id, the built id is expected.
    Release,
    /// As [`Layout::Release`], its build record dated to the second of the oldest session, as a first launch in the
    /// second the old sessions were made dates it: no session predates it by its time.
    ReleaseDatedToTheOldestSession,
    /// A staged id written for another binary (an update caught halfway): no build is expected, so no handoff is
    /// asked for and no build record dates the change.
    Halfway,
}

/// Closes a new session and starts its daemon again, as a row that an update lost leaves it; the daemon's name.
fn close_with_its_daemon_running(sandbox: &Sandbox, dir: &str, executable: &Path) -> TestResult<String> {
    let sid = live_session(sandbox, "first.log")?;
    let daemon = running_row(sandbox, &sid)?["daemon"]
        .as_str()
        .ok_or("no daemon")?
        .to_owned();
    call(sandbox, "session.close", Some(&sid), json!({}))?;
    eventually("the closed session's daemon gone", || {
        let names = support::live::session_host(executable, dir).list().ok()?;
        names.iter().all(|record| record.name != daemon).then_some(())
    })?;
    orphan(dir, executable, &daemon)?;
    Ok(daemon)
}

#[test]
fn an_update_from_an_older_protocol_hands_every_row_and_the_closed_session_over() -> TestResult {
    let tools = match app_tools() {
        Ok(tools) => tools,
        Err(reason) => skip!("{reason}"),
    };
    let mut install = OldInstall::start(&tools)?;
    install.update(true, Layout::Release)?;
    install
        .sandbox
        .wait_log("second.log", "live sessions handed over to this build")?;
    install.check_rows()?;
    let names = install.front.names()?;
    assert!(names.contains(&install.closed), "{names:?}");
    for ((sid, _), marker) in install.rows.iter().zip(["firstbefore", "secondbefore"]) {
        shows(&install.sandbox, sid, marker)?;
        print_marker(&install.sandbox, sid, "afterupdate")?;
    }
    reopen_closed(&install.sandbox, &install.front, &install.closed)?;
    quit(&mut install.sandbox, install.app, "second.log")
}

/// The build record dates the new build to the second of the oldest session, so no old session predates it by its
/// time: the reset still ends every one of them, since the old server runs them.
#[test]
fn an_update_that_the_old_server_refuses_keeps_every_row_and_its_program_until_a_reset() -> TestResult {
    refused_until_a_reset(Layout::ReleaseDatedToTheOldestSession)
}

/// An update caught halfway expects no build: every row shows the reset notice, and the reset ends the sessions that
/// the old server refuses.
#[test]
fn an_update_caught_halfway_keeps_every_row_until_a_reset_ends_the_refused_sessions() -> TestResult {
    refused_until_a_reset(Layout::Halfway)
}

/// An update to build B staged as `layout` that the old server refuses: every row keeps its program and the reset
/// notice, and a reset gives each row a new session.
fn refused_until_a_reset(layout: Layout) -> TestResult {
    let tools = match app_tools() {
        Ok(tools) => tools,
        Err(reason) => skip!("{reason}"),
    };
    let mut install = OldInstall::start(&tools)?;
    let stray = ngterm_core::live::daemon_name(uuid::Uuid::new_v4());
    orphan(&install.front.dir, &install.front.executable, &stray)?;
    install.update(false, layout)?;
    for (sid, _) in &install.rows {
        // a restored row starts its terminal once it is shown
        call(&install.sandbox, "session.select", Some(sid), json!({}))?;
        eventually(&format!("the refusal on the screen of {sid}"), || {
            let text = call(&install.sandbox, "session.text", Some(sid), json!({})).ok()?;
            let unwrapped = text["text"].as_str()?.replace('\n', "");
            unwrapped.contains("ngtermctl live reset").then_some(())
        })?;
    }
    install.check_rows()?;
    let names = install.front.names()?;
    assert!(names.contains(&install.closed), "Recent Closed holds it: {names:?}");
    assert!(!names.contains(&stray), "nothing holds it: {names:?}");

    let app = install.sandbox.child(install.app).id();
    let reset = call(&install.sandbox, "live.reset", None, json!({ "force": true }))?;
    assert_eq!(reset["liveReset"]["pending"], json!(true), "{reset}");
    install.sandbox.wait_exit(install.app, QUIT_DEADLINE)?;
    let reopened = Reopened::find(&install.sandbox, app)?;
    support::wait_for_socket(&install.sandbox.path("state/ngterm.sock"))?;
    stopped(&install.real.dir)?;
    for (sid, before) in &install.rows {
        call(&install.sandbox, "session.select", Some(sid), json!({}))?;
        let new = eventually("the row on a new session", || {
            running_row(&install.sandbox, sid)
                .ok()
                .filter(|row| row["leaderPID"] != before["leaderPID"])
        })?;
        assert_eq!(new["daemon"], before["daemon"]);
        print_marker(&install.sandbox, sid, "afterreset")?;
    }
    drop(reopened);
    Ok(())
}

/// Reopens the newest Recent Closed entry and checks that its pane attaches to the session `closed`, whose program
/// still runs from before the update.
fn reopen_closed(sandbox: &Sandbox, sessions: &Sessions, closed: &str) -> TestResult {
    let leader = session_host(&sessions.executable, &sessions.dir)
        .list()?
        .into_iter()
        .find(|record| record.name == closed)
        .and_then(|record| record.leader_pid)
        .ok_or("the closed session's program does not run")?;
    call(sandbox, "recent.open", None, json!({}))?;
    let row = eventually("the reopened row on its session", || {
        let listing = call(sandbox, "live.list", None, json!({})).ok()?;
        listing["live"]["entries"]
            .as_array()?
            .iter()
            .find(|row| {
                row["daemon"] == json!(closed) && row["state"] == json!("claimed") && row["clients"] == json!(1)
            })
            .cloned()
    })?;
    assert_eq!(row["leaderPID"], json!(leader), "{row}");
    Ok(())
}

/// Waits until the server of the namespace `dir` stopped, which holds the namespace's lock while it listens. It asks the
/// server nothing: a client keeps an empty server from stopping.
fn stopped(dir: &str) -> TestResult {
    eventually("the old server stopped", || {
        let lock = std::fs::File::open(Path::new(dir).join(ngterm_session::endpoint::LOCK_FILE_NAME)).ok()?;
        lock.try_lock().is_ok().then_some(())
    })
}

/// A session no pane claims, in the app's namespace and named as its panes' are, is pruned; the claimed session of
/// `claimed` (a `live.list` row) stays.
fn prune_an_orphan(sandbox: &Sandbox, sessions: &Sessions, claimed: &Value) -> TestResult {
    let name = ngterm_core::live::daemon_name(uuid::Uuid::new_v4());
    orphan(&sessions.dir, &sessions.executable, &name)?;
    eventually("the orphan listed", || {
        let listing = call(sandbox, "live.list", None, json!({})).ok()?;
        listing["live"]["entries"]
            .as_array()?
            .iter()
            .any(|row| row["daemon"] == json!(name) && row["state"] == json!("orphan"))
            .then_some(())
    })?;
    let pruned = call(sandbox, "live.prune", None, json!({}))?;
    assert_eq!(pruned, json!({ "text": format!("killed {name}"), "affected": 1 }));
    let names = sessions.names()?;
    assert!(!names.contains(&name), "{names:?}");
    let daemon = claimed["daemon"].as_str().ok_or("no daemon")?;
    assert!(names.iter().any(|listed| listed == daemon), "{names:?}");
    Ok(())
}

/// The reopened instance of the sandbox's app: the process running the app's executable on the sandbox's state
/// directory, other than `old`; stopped when the guard drops, and only while it still is that process.
struct Reopened {
    pid: u32,
    app: PathBuf,
    state: String,
}

impl Reopened {
    fn find(sandbox: &Sandbox, old: u32) -> TestResult<Self> {
        let app = std::fs::canonicalize(GPUI)?;
        let state = format!("NGTERM_STATE_DIR={}", sandbox.path("state").display());
        let pid = eventually("the reopened app", || {
            let pids = std::fs::read_dir("/proc")
                .ok()?
                .flatten()
                .filter_map(|entry| entry.file_name().to_str()?.parse().ok());
            reopened_pid(pids, &app, &state, old)
        })?;
        Ok(Self { pid, app, state })
    }
}

impl Drop for Reopened {
    fn drop(&mut self) {
        // never a process that is not the sandbox's app, nor one its pid was reused for
        if !runs_app(self.pid, &self.app, &self.state) {
            return;
        }
        if let Ok(pid) = libc::pid_t::try_from(self.pid) {
            // SAFETY: `kill` sends a signal only; the pid ran the sandbox's app a moment ago.
            unsafe { libc::kill(pid, libc::SIGTERM) };
        }
        let deadline = Instant::now() + QUIT_DEADLINE;
        while running(self.pid) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// Whether `pid` runs `app` with `state` (the sandbox's `NGTERM_STATE_DIR=` pair) in its environment.
fn runs_app(pid: u32, app: &Path, state: &str) -> bool {
    let (Ok(exe), Ok(environ)) = (
        std::fs::read_link(format!("/proc/{pid}/exe")),
        std::fs::read(format!("/proc/{pid}/environ")),
    ) else {
        return false;
    };
    exe == app && environ.split(|byte| *byte == 0).any(|pair| pair == state.as_bytes()) && running(pid)
}

/// The first of `pids` other than `old` that runs `app` with `state`. A plain pid, never a [`Reopened`]: a guard
/// built for every process the scan reads and dropped for each one that does not match signals each of them.
fn reopened_pid(pids: impl IntoIterator<Item = u32>, app: &Path, state: &str, old: u32) -> Option<u32> {
    pids.into_iter().find(|&pid| pid != old && runs_app(pid, app, state))
}

/// A `sleep` of the test's own, with `state` in its environment when given; the scan's and the guard's checks read
/// only it, so a regression can reach no other process.
fn bystander(state: Option<&str>) -> TestResult<(std::process::Child, PathBuf)> {
    let mut command = Command::new("sleep");
    command.arg("30");
    if let Some((key, value)) = state.and_then(|state| state.split_once('=')) {
        command.env(key, value);
    }
    let child = command.spawn()?;
    // `exe` names the new program before its environment is in place: wait for both
    let exe = eventually("the bystander's executable", || {
        let exe = std::fs::read_link(format!("/proc/{}/exe", child.id())).ok()?;
        let environ = std::fs::read(format!("/proc/{}/environ", child.id())).ok()?;
        let settled = state.map_or(!environ.is_empty(), |state| {
            environ.split(|byte| *byte == 0).any(|pair| pair == state.as_bytes())
        });
        (exe.ends_with("sleep") && settled).then_some(exe)
    })?;
    Ok((child, exe))
}

#[test]
fn the_scan_for_the_reopened_app_finds_only_the_sandboxs_app_and_signals_nothing() -> TestResult {
    let state = "NGTERM_STATE_DIR=/nonexistent/live-update-scan";
    let (mut stranger, exe) = bystander(None)?;
    assert_eq!(reopened_pid([stranger.id()], &exe, state, 0), None);
    assert!(running(stranger.id()), "the scan signalled a process it did not match");
    let (mut app, exe) = bystander(Some(state))?;
    assert_eq!(reopened_pid([stranger.id(), app.id()], &exe, state, 0), Some(app.id()));
    assert_eq!(
        reopened_pid([app.id()], &exe, state, app.id()),
        None,
        "the old instance is not the reopened one"
    );
    assert!(running(stranger.id()) && running(app.id()));
    for child in [&mut stranger, &mut app] {
        child.kill()?;
        child.wait()?;
    }
    Ok(())
}

#[test]
fn the_reopened_guard_stops_only_the_sandboxs_app() -> TestResult {
    let state = "NGTERM_STATE_DIR=/nonexistent/live-update-guard";
    let (mut stranger, exe) = bystander(None)?;
    drop(Reopened {
        pid: stranger.id(),
        app: exe.clone(),
        state: state.to_owned(),
    });
    assert!(
        running(stranger.id()),
        "the guard signalled a process that is not the sandbox's app"
    );
    stranger.kill()?;
    stranger.wait()?;
    let (mut app, exe) = bystander(Some(state))?;
    drop(Reopened {
        pid: app.id(),
        app: exe,
        state: state.to_owned(),
    });
    assert!(!running(app.id()), "the guard left the sandbox's app running");
    app.wait()?;
    Ok(())
}

/// The old server takes the new build's panes after its handoff failed, so the rows keep their programs; the reset ends
/// them and starts the rows under a server of the new build.
#[test]
fn a_reset_after_a_failed_handoff_moves_the_row_to_the_new_build() -> TestResult {
    let (lavapipe, resources) = match app_tools() {
        Ok(tools) => tools,
        Err(reason) => skip!("{reason}"),
    };
    let (id_a, id_b) = ("live-update-test build a", "live-update-test build b");
    let executable = session_executable()?;
    let mut sandbox = Sandbox::new()?;
    let build_a = stage(&sandbox, &executable, "stage-a", Some(id_a))?;
    let build_b = stage(&sandbox, &executable, "stage-b", Some(id_b))?;
    let mut sessions = live_sandbox(&lavapipe, &resources, &build_a, &mut sandbox)?;
    let first = sandbox.start_gpui_primary("first.log")?;
    let sid = live_session(&sandbox, "first.log")?;
    let before = running_row(&sandbox, &sid)?;
    quit(&mut sandbox, first, "first.log")?;
    // a file where the server makes its handoff channel: each handoff fails, the one the app asks for again too
    let pid = server(&sessions.dir).ok_or("no server runs")?.1;
    std::fs::write(channel(Path::new(&sessions.dir), pid), b"")?;
    let failed = Client::new(&sessions.dir).update(&StartOptions::new(&build_b))?;
    assert!(matches!(failed, Some(HandoffAttempt::Failed { .. })), "{failed:?}");
    // the build record holds whole seconds: the session predates the launch by one
    std::thread::sleep(Duration::from_secs(1));

    sandbox.set_env(ngterm_session::launch::EXECUTABLE_OVERRIDE, build_b.to_string_lossy());
    sessions.executable.clone_from(&build_b);
    let second = sandbox.start_gpui_primary("second.log")?;
    sandbox.wait_log("second.log", "the live sessions stay with the older build")?;
    backed(&sandbox, &sid)?;
    let kept = running_row(&sandbox, &sid)?;
    assert_eq!(
        (&kept["leaderPID"], &kept["outdated"]),
        (&before["leaderPID"], &json!(true))
    );
    assert_eq!(server(&sessions.dir).ok_or("no server runs")?.0, id_a);

    let app = sandbox.child(second).id();
    call(&sandbox, "live.reset", None, json!({ "force": true }))?;
    sandbox.wait_exit(second, QUIT_DEADLINE)?;
    let reopened = Reopened::find(&sandbox, app)?;
    support::wait_for_socket(&sandbox.path("state/ngterm.sock"))?;
    let after = eventually("the pane on a new session", || {
        running_row(&sandbox, &sid)
            .ok()
            .filter(|row| row["leaderPID"] != before["leaderPID"])
    })?;
    assert_eq!(after["outdated"], json!(null), "{after}");
    assert_eq!(server(&sessions.dir).ok_or("no server runs")?.0, id_b);
    let refused = call(&sandbox, "live.reset", None, json!({ "force": true }))
        .err()
        .ok_or("a second reset found sessions to reset")?;
    assert!(
        refused
            .to_string()
            .contains("live.reset found no live session to reset"),
        "{refused}"
    );
    drop(reopened);
    drop(sessions);
    Ok(())
}

/// The server remembers a failed handoff, but the cause can go away: the next start of the app moves the row, with the
/// full-screen program that runs in it and the primary screen to which the program returns.
#[test]
fn the_start_after_a_failed_handoff_moves_a_full_screen_program_when_the_cause_is_gone() -> TestResult {
    let (lavapipe, resources) = match app_tools() {
        Ok(tools) => tools,
        Err(reason) => skip!("{reason}"),
    };
    let (id_a, id_b) = ("live-update-test build a", "live-update-test build b");
    let executable = session_executable()?;
    let mut sandbox = Sandbox::new()?;
    let build_a = stage(&sandbox, &executable, "stage-a", Some(id_a))?;
    let build_b = stage(&sandbox, &executable, "stage-b", Some(id_b))?;
    let mut sessions = live_sandbox(&lavapipe, &resources, &build_a, &mut sandbox)?;
    let first = sandbox.start_gpui_primary("first.log")?;
    let sid = live_session(&sandbox, "first.log")?;
    print_marker(&sandbox, &sid, "beforeupdate")?;
    // a script: an interactive shell can close the quotes and brackets of a typed line by itself
    let program = sandbox.path("full-screen.sh");
    std::fs::write(
        &program,
        "printf '\\033[?1049h\\033[Hfullscreen\\n'; read x; printf '\\033[?1049l'\n",
    )?;
    let line = format!("sh {}\n", program.display());
    call(&sandbox, "session.type", Some(&sid), json!({ "text": line }))?;
    shows(&sandbox, &sid, "fullscreen")?;
    let before = running_row(&sandbox, &sid)?;
    quit(&mut sandbox, first, "first.log")?;

    // a file where the server makes its handoff channel: the handoff fails
    let (_, old_server) = server(&sessions.dir).ok_or("no server runs")?;
    let obstacle = channel(Path::new(&sessions.dir), old_server);
    std::fs::write(&obstacle, b"")?;
    sandbox.set_env(ngterm_session::launch::EXECUTABLE_OVERRIDE, build_b.to_string_lossy());
    sessions.executable.clone_from(&build_b);
    let second = sandbox.start_gpui_primary("second.log")?;
    sandbox.wait_log("second.log", "the live sessions stay with the older build")?;
    backed(&sandbox, &sid)?;
    assert_eq!(running_row(&sandbox, &sid)?["leaderPID"], before["leaderPID"]);
    shows(&sandbox, &sid, "fullscreen")?;
    assert_eq!(server(&sessions.dir), Some((id_a.to_owned(), old_server)));
    quit(&mut sandbox, second, "second.log")?;

    std::fs::remove_file(&obstacle)?;
    let third = sandbox.start_gpui_primary("third.log")?;
    backed(&sandbox, &sid)?;
    assert_eq!(server(&sessions.dir).ok_or("no server runs")?.0, id_b);
    let after = running_row(&sandbox, &sid)?;
    assert_eq!(
        (&after["leaderPID"], &after["outdated"]),
        (&before["leaderPID"], &json!(null))
    );
    shows(&sandbox, &sid, "fullscreen")?;
    call(&sandbox, "session.type", Some(&sid), json!({ "text": "\n" }))?;
    shows(&sandbox, &sid, "beforeupdate")?;
    print_marker(&sandbox, &sid, "afterupdate")?;
    quit(&mut sandbox, third, "third.log")?;
    drop(sessions);
    Ok(())
}

#[test]
fn a_confirmed_reset_reopens_the_app_on_new_sessions() -> TestResult {
    if !have_display() {
        skip!("no Xvfb, and {NO_SEATED_WESTON}");
    }
    let Some(lavapipe) = lavapipe_icd() else {
        skip!("no lavapipe ICD (scripts/fetch-lavapipe.sh)");
    };
    let Some(resources) = ghostty_resources() else {
        skip!("no Ghostty shell integration (scripts/build-ghostty-vt.sh)");
    };
    let executable = session_executable()?;
    let mut sandbox = Sandbox::new()?;
    let id = "live-reset-test build";
    let staged = stage(&sandbox, &executable, "stage", Some(id))?;
    let sessions = live_sandbox(&lavapipe, &resources, &staged, &mut sandbox)?;
    // this build's record dated after every session the test starts: they predate it, as a failed handoff leaves them
    let changed_at = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH)?.as_secs() + 3600;
    std::fs::write(
        sandbox.path("state/session-build.json"),
        json!({ "id": id, "changedAt": changed_at }).to_string(),
    )?;
    let primary = sandbox.start_gpui_primary("primary.log")?;
    let app = sandbox.child(primary).id();
    let sid = live_session(&sandbox, "primary.log")?;
    let before = running_row(&sandbox, &sid)?;
    let old_leader = before["leaderPID"].as_u64().ok_or("no leader")?;
    let reset = call(&sandbox, "live.reset", None, json!({ "force": true }))?;
    assert_eq!(reset["liveReset"]["pending"], json!(true), "{reset}");
    let (status, _) = sandbox.wait_exit(primary, QUIT_DEADLINE)?;
    assert_eq!(status.code(), Some(0), "{status:?}\n{}", sandbox.log("primary.log"));

    let reopened = Reopened::find(&sandbox, app)?;
    support::wait_for_socket(&sandbox.path("state/ngterm.sock"))?;
    backed(&sandbox, &sid)?;
    let after = eventually("the pane on a new session", || {
        running_row(&sandbox, &sid)
            .ok()
            .filter(|row| row["leaderPID"].as_u64().is_some_and(|leader| leader != old_leader))
    })?;
    assert_eq!(after["daemon"], before["daemon"], "the pane keeps its session's name");
    assert!(
        !running(u32::try_from(old_leader)?),
        "the reset ended the old session's shell"
    );
    print_marker(&sandbox, &sid, "afterreset")?;
    drop(reopened);
    drop(sessions);
    Ok(())
}
