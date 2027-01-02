//! The `live.*` group (upstream's `zmx.*`), the live launch seeds, the pane finalizer, the lead book's reads and
//! typing, `session.lead`, `session.restart`'s live flow and `live.reset`, over a [`FakeSessionHost`] (upstream's
//! `ControlServer+Zmx`, `ZmxLaunch`, `PaneLead`, `ControlServer+Restart` and `LiveResetCoordinator` behaviors).

use std::path::Path;
use std::sync::{Arc, Mutex, mpsc};

use ngterm_host::fakes::{FakeProcessTable, FakeSessionHost, FakeSurface, FakeSurfaceProbe};
use ngterm_host::{
    HostError, KillOutcome, LiveScreen, LiveSessionRecord, ProcessRecord, ProcessStat, SessionHost, Surface,
};
use ngterm_proto::command::{LiveCmd, RecentCmd, SessionCmd};
use ngterm_proto::{Args, Command, ControlLiveEndpoint, Request, Response};
use serde_json::{Value, json};
use uuid::Uuid;

use super::held_interactions::present;
use super::recent::ReadOnly;
use super::remote::{node, set_lead};
use super::{Fixture, UNKNOWN, args, failure, logged, wire};
use crate::commands::live::DAEMON_END_PROBE_TIMEOUT;
use crate::commands::live::listing::ListingWait;
use crate::dispatch::Dispatched;
use crate::live::daemon_name;
use crate::live::support::Inputs;
use crate::model::{CompanionOptions, NewSession, StatusPane};
use crate::pane_env::uuid_string;
use crate::persist::RestoreMode;
use crate::polls::{self, Polls};
use crate::remote::hub::SUPPORTED_KINDS;
use crate::restore::mode::RestoreLaunchDecision;
use crate::{Core, LiveInstall, PaneReplacement};

/// A live launch over a fake host: the first session's primary pane is a live terminal.
pub(super) struct Live {
    pub(super) fixture: Fixture,
    pub(super) host: Arc<FakeSessionHost>,
    pub(super) resources: tempfile::TempDir,
    pub(super) session: Uuid,
    pub(super) left: Uuid,
    pub(super) probe: FakeSurfaceProbe,
}

/// A resources directory holding the zsh integration a wrap checks for.
pub(super) fn resources() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let integration = dir.path().join("shell-integration/zsh");
    std::fs::create_dir_all(&integration).unwrap();
    std::fs::write(integration.join(".zshenv"), "").unwrap();
    dir
}

pub(super) fn install<H: SessionHost + 'static>(core: &mut Core, host: &Arc<H>, resources: &Path, mode: RestoreMode) {
    core.set_restore_launch(RestoreLaunchDecision::new(mode, None));
    core.install_live_sessions(LiveInstall {
        host: Arc::clone(host) as Arc<dyn SessionHost>,
        endpoint: ControlLiveEndpoint {
            peer: None,
            attach_bridge: None,
            executable: "/opt/ngterm/bin/ngterm-session".to_owned(),
            socket_directory: "/tmp/ngterm-live-test".to_owned(),
        },
        wrap: Inputs {
            executable: crate::live::test_executable(resources, "sh"),
            login_shell: Some("/bin/zsh".to_owned()),
            resources_dir: Some(resources.to_path_buf()),
            state_dir: resources.join("state"),
            ..Inputs::default()
        },
        state_dir: resources.to_path_buf(),
        outdated_before: None,
    });
}

pub(super) fn live_with(extra: usize, mode: RestoreMode) -> Live {
    live_over(Fixture::new(extra), mode)
}

/// [`live_with`] over a fixture the caller built.
fn live_over(mut fixture: Fixture, mode: RestoreMode) -> Live {
    let host = Arc::new(FakeSessionHost::new());
    let resources = resources();
    install(&mut fixture.core, &host, resources.path(), mode);
    // longer than any stop of the test process: a test of a wait that runs out sets its own
    fixture.core.live.restart_waits.shell = std::time::Duration::from_secs(3600);
    fixture.core.live.listing_wait = ListingWait(std::time::Duration::from_secs(3600));
    let session = fixture.sessions[0];
    let left = fixture.store().session(session).unwrap().pane_identity;
    let surface = FakeSurface::new(uuid_string(left)).with_live_session(true);
    let probe = surface.probe();
    let slot = fixture
        .store_mut()
        .and_then(|store| store.session_mut(session))
        .unwrap()
        .pane_slot_mut(StatusPane::Left);
    slot.replace(Box::new(surface));
    Live {
        fixture,
        host,
        resources,
        session,
        left,
        probe,
    }
}

pub(super) fn live() -> Live {
    live_with(0, RestoreMode::Live)
}

impl Live {
    fn send(&mut self, cmd: LiveCmd, target: Option<&str>, edit: impl FnOnce(&mut Args)) -> Response {
        self.fixture.send(Command::Live(cmd), target, args(edit))
    }

    pub(super) fn core(&mut self) -> &mut Core {
        &mut self.fixture.core
    }

    /// Every kill the host got, also those of the panes that the last commit removed.
    pub(super) fn kills(&self) -> Vec<(String, bool)> {
        self.fixture.core.finish_pane_ends();
        self.host.kills()
    }

    /// Adds a shown split whose terminal is live, and returns its identity.
    pub(super) fn split(&mut self) -> Uuid {
        let session = self.session;
        let store = self.fixture.store_mut().unwrap();
        store.set_split_visibility(session, true, None);
        let found = store.session_mut(session).unwrap();
        let identity = found.split_pane_identity.unwrap();
        found.pane_slot_mut(StatusPane::Right).replace(Box::new(
            FakeSurface::new(uuid_string(identity)).with_live_session(true),
        ));
        identity
    }
}

/// What a case does to a request's args.
type Edit = fn(&mut Args);

pub(super) fn result(response: &Response) -> Value {
    assert!(response.ok, "{response:?}");
    response.result.clone().unwrap_or(Value::Null)
}

/// The rows of `live.list` claimed by `session`, by pane.
fn rows(response: &Response, session: Uuid) -> Vec<Value> {
    result(response)["live"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["sessionID"] == json!(wire(session)))
        .cloned()
        .collect()
}

// MARK: - live.list

#[test]
fn every_command_needs_this_instance_s_session_host() {
    let mut fixture = Fixture::new(0);
    for cmd in [LiveCmd::List, LiveCmd::Prune] {
        assert_eq!(
            fixture.send(Command::Live(cmd), None, Args::default()),
            failure("live sessions are unavailable in this instance")
        );
    }
    let screen = fixture.send(
        Command::Live(LiveCmd::Screen),
        None,
        args(|a| a.name = Some("ngterm-x".to_owned())),
    );
    assert_eq!(screen, failure("live sessions are unavailable in this instance"));
    assert_eq!(
        fixture.send(Command::Live(LiveCmd::Reset), None, args(|a| a.force = Some(true))),
        failure("live.reset is not supported on this platform")
    );
}

#[test]
fn the_list_joins_claims_against_the_observed_daemons() {
    let mut live = live_with(0, RestoreMode::None);
    let daemon = daemon_name(live.left);
    let response = live.send(LiveCmd::List, None, |_| {});
    let inventory = &result(&response)["live"];
    assert_eq!(
        inventory["restore"],
        json!({"configured": "none", "requestedAtLaunch": "none", "active": "none", "restartRequired": false})
    );
    assert_eq!(inventory["inventoryComplete"], json!(true));
    assert_eq!(
        inventory["endpoint"],
        json!({"executable": "/opt/ngterm/bin/ngterm-session", "socketDirectory": "/tmp/ngterm-live-test"})
    );
    // outside live a pane still claims its daemon name; nothing runs, so it is observed absent
    let row = &rows(&response, live.session)[0];
    assert_eq!(row["daemon"], json!(daemon));
    assert_eq!(
        (&row["state"], &row["observation"], &row["pane"], &row["windowState"]),
        (&json!("claimed"), &json!("absent"), &json!("left"), &json!("open"))
    );
    assert!(row.get("clients").is_none() && row.get("leaderPID").is_none());

    live.host.set_record(&daemon, Some(1), Some(4242), Some(10));
    live.host.set_record("notes", Some(0), Some(7), None);
    let response = live.send(LiveCmd::List, None, |_| {});
    let row = &rows(&response, live.session)[0];
    assert_eq!(
        (&row["observation"], &row["clients"], &row["leaderPID"]),
        (&json!("running"), &json!(1), &json!(4242))
    );
    let entries = result(&response)["live"]["entries"].clone();
    let foreign: Vec<&Value> = entries
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["daemon"] == "notes")
        .collect();
    assert_eq!(foreign[0]["state"], json!("foreign"));

    live.host.fail_list("down");
    assert_eq!(
        live.send(LiveCmd::List, None, |_| {}),
        failure("could not read the live session list")
    );
}

// MARK: - closed windows in the claim walk

/// What one answer of `live.list` says about its inventory.
fn complete(live: &mut Live) -> bool {
    result(&live.send(LiveCmd::List, None, |_| {}))["live"]["inventoryComplete"] == json!(true)
}

/// A live launch with a state directory and one more window, local and closed, whose snapshot file is at the path.
fn with_closed_window() -> (Live, tempfile::TempDir, Uuid, std::path::PathBuf) {
    let (mut live, state) = persisted();
    let core = live.core();
    let closed = core.library_mut().new_window(Some("closed"));
    core.commit();
    core.close_window(closed);
    core.commit();
    let file = core.persistence.as_ref().unwrap().window_path(closed);
    (live, state, closed, file)
}

fn persisted() -> (Live, tempfile::TempDir) {
    let mut live = live();
    let state = tempfile::tempdir().unwrap();
    live.core().persistence = Some(crate::persist::LibraryPersistence::new(state.path()));
    (live, state)
}

/// A remote window's panes are its server's and no file holds them, so a closed one hides nothing from the walk.
#[test]
fn a_closed_remote_window_keeps_the_prune_and_the_reap_working_and_logs_nothing() {
    let (mut live, _state) = persisted();
    let core = live.core();
    let (window, _) = core.library_mut().new_remote_window("box");
    core.close_window(window);
    core.commit();
    assert!(!core.library().is_open(window));
    let orphan = daemon_name(Uuid::from_u128(1));
    live.host.set_record(&daemon_name(live.left), Some(0), Some(12), None);
    let log = logged(|| {
        live.host.set_record(&orphan, Some(0), Some(11), None);
        assert!(complete(&mut live));
        assert_eq!(result(&live.send(LiveCmd::Prune, None, |_| {}))["affected"], json!(1));
        live.host.set_record(&orphan, Some(0), Some(11), None);
        live.core().run_live_launch();
    });
    let killed: Vec<String> = live.kills().into_iter().map(|(name, _)| name).collect();
    assert_eq!(killed, [orphan.clone(), orphan]);
    assert!(!log.contains("claim walk"), "{log}");
}

type Break = fn(&Path);

/// The ways a window's file fails to load.
const BREAKS: [(&str, Break); 4] = [
    ("missing", |file| std::fs::remove_file(file).unwrap()),
    ("damaged", |file| std::fs::write(file, "{ not json").unwrap()),
    ("another version", |file| {
        std::fs::write(file, r#"{"version": 999, "workspaces": []}"#).unwrap();
    }),
    ("unreadable", |file| {
        std::fs::remove_file(file).unwrap();
        std::fs::create_dir(file).unwrap();
    }),
];

/// Gives the pane that closed window `closed` saved a live session with no client, and returns the pane.
fn saved_pane(live: &mut Live, closed: Uuid) -> Uuid {
    let persistence = live.core().persistence.as_ref().unwrap();
    let saved = persistence.read_window_checked(closed).unwrap();
    let pane = saved.workspaces[0].sessions[0].pane_identity.unwrap();
    live.host.set_record(&daemon_name(pane), Some(0), Some(11), None);
    pane
}

/// Saves open window `window` over the file that one of [`BREAKS`] broke.
fn save_over(live: &mut Live, window: Uuid, file: &Path) {
    if file.is_dir() {
        std::fs::remove_dir(file).unwrap();
    }
    assert!(live.core().save_window(window));
}

/// A local window always has a file, so a missing, damaged or unreadable one hides panes: their live sessions are
/// never taken for orphans.
#[test]
fn a_closed_local_window_without_a_readable_file_blocks_the_prune_and_the_reap() {
    for (name, break_file) in BREAKS {
        let (mut live, _state, closed, file) = with_closed_window();
        let pane = saved_pane(&mut live, closed);
        assert!(complete(&mut live), "{name}");
        break_file(&file);
        let listed = result(&live.send(LiveCmd::List, None, |_| {}));
        assert_eq!(listed["live"]["inventoryComplete"], json!(false), "{name}");
        let row = listed["live"]["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["daemon"] == json!(daemon_name(pane)))
            .unwrap();
        assert_eq!(row["state"], json!("unknown"), "{name}");
        assert!(!live.send(LiveCmd::Prune, None, |_| {}).ok, "{name}");
        live.core().run_live_launch();
        assert!(live.kills().is_empty(), "{name}");
    }
}

/// Opens the library from the state directory again, as the next launch does, and runs that launch's live steps.
fn relaunch(live: &mut Live, state: &Path) {
    let core = live.core();
    core.finish_pane_ends();
    let mut persistence = crate::persist::LibraryPersistence::new(state);
    core.library = persistence.bootstrap("/home/u");
    core.persistence = Some(persistence);
    core.run_live_launch();
}

/// A window whose file did not load opens empty, and that tree is saved over the file. It says nothing about the panes
/// the file held: not in that launch, not in the next one, and not while the window is closed.
#[test]
fn a_window_that_lost_its_saved_tree_blocks_the_reap_and_the_prune_until_it_is_deleted() {
    for (name, break_file) in BREAKS {
        let (mut live, state, window, file) = with_closed_window();
        saved_pane(&mut live, window);
        let core = live.core();
        core.open_window(window);
        core.commit();
        let library = &mut core.library;
        assert!(core.persistence.as_mut().unwrap().save_all_checked(library), "{name}");
        break_file(&file);
        for launch in 1..=3 {
            relaunch(&mut live, state.path());
            assert!(live.core().library().is_open(window), "{name}");
            assert!(live.kills().is_empty(), "{name}: launch {launch}");
            save_over(&mut live, window, &file);
        }
        live.core().close_window(window);
        live.core().commit();
        assert!(!live.send(LiveCmd::Prune, None, |_| {}).ok, "{name}: closed");
        assert!(live.kills().is_empty(), "{name}");
        live.core().remove_window(window);
        live.core().commit();
        assert!(complete(&mut live), "{name}: deleted");
    }
}

/// Adds a session to open window `window`, its pane a live session with no client, and returns its daemon.
fn newer_session(live: &mut Live, window: Uuid) -> String {
    let store = live.core().library_mut().store_mut(window).unwrap();
    let workspace = store.workspaces()[0].id();
    let session = store.add_session(workspace, NewSession::at_cwd("/srv")).unwrap();
    let daemon = daemon_name(store.session(session).unwrap().pane_identity);
    live.core().commit();
    live.host.set_record(&daemon, Some(0), Some(21), None);
    daemon
}

/// How a window's last save comes about.
type End = fn(&mut Core, Uuid);

const ENDS: [(&str, End); 3] = [
    ("close", |core, window| {
        core.close_window(window);
        core.commit();
    }),
    ("quit", |core, _| {
        core.save_all();
    }),
    ("crash", |_, _| {}),
];

/// A live launch with a state directory and one more window, local, open and saved.
fn with_saved_window() -> (Live, tempfile::TempDir, Uuid) {
    let (mut live, state, window, _) = with_closed_window();
    live.core().open_window(window);
    live.core().commit();
    assert!(live.core().save_window(window));
    (live, state, window)
}

/// Deletes window `window`, after which the walk is complete, also at the next launch, and that launch ends `daemon`.
fn assert_deletion_frees(live: &mut Live, state: &Path, window: Uuid, daemon: &str, name: &str) {
    live.core().remove_window(window);
    live.core().commit();
    assert!(complete(live), "{name}: deleted");
    relaunch(live, state);
    assert!(complete(live), "{name}: the launch after it");
    assert!(
        live.kills().iter().any(|(killed, _)| killed == daemon),
        "{name}: deleted"
    );
}

/// Launches with an orphan session, which that launch ends, and returns every session it ended.
fn ended_with_an_orphan(live: &mut Live, state: &Path, name: &str) -> Vec<String> {
    let orphan = daemon_name(Uuid::from_u128(1));
    live.host.set_record(&orphan, Some(0), Some(11), None);
    relaunch(live, state);
    assert!(complete(live), "{name}");
    let ended: Vec<String> = live.kills().into_iter().map(|(killed, _)| killed).collect();
    assert!(ended.contains(&orphan), "{name}: {ended:?}");
    ended
}

/// The next launch ends nothing and lists unindexed window `window` as a closed one, until its deletion.
fn assert_unindexed_blocks_until_deleted(live: &mut Live, state: &Path, window: Uuid, daemon: &str, name: &str) {
    relaunch(live, state);
    assert!(live.kills().is_empty(), "{name}");
    assert!(!complete(live), "{name}");
    assert!(!live.core().library().is_open(window), "{name}");
    assert_deletion_frees(live, state, window, daemon, name);
}

/// The file a failed save leaves is older than the window's last sessions: the next launches end none of them, also
/// once the old tree is saved again, until the window is deleted.
#[test]
fn a_session_newer_than_a_failed_last_save_survives_the_next_launches() {
    for (name, end) in ENDS {
        let (mut live, state, window) = with_saved_window();
        let guard = ReadOnly::new(&state.path().join("windows"));
        let daemon = newer_session(&mut live, window);
        end(live.core(), window);
        drop(guard);
        for launch in 1..=3 {
            relaunch(&mut live, state.path());
            assert!(live.kills().is_empty(), "{name}: launch {launch}");
            assert!(!complete(&mut live), "{name}: launch {launch}");
            live.core().open_window(window);
            assert!(live.core().save_all(), "{name}: launch {launch}");
        }
        relaunch(&mut live, state.path());
        assert_deletion_frees(&mut live, state.path(), window, &daemon, name);
    }
}

/// A failed save that a later one made good leaves nothing behind, so the next launch still ends the orphans.
#[test]
fn a_save_that_lands_after_a_failed_one_keeps_the_reap_working() {
    for (name, end) in ENDS {
        let (mut live, state, window) = with_saved_window();
        let guard = ReadOnly::new(&state.path().join("windows"));
        let daemon = newer_session(&mut live, window);
        drop(guard);
        assert!(live.core().save_window(window));
        end(live.core(), window);
        let ended = ended_with_an_orphan(&mut live, state.path(), name);
        assert!(!ended.contains(&daemon), "{name}: {ended:?}");
    }
}

/// A failed last save that loses no pane hides nothing: the next launch still ends the orphans, and only them.
#[test]
fn a_failed_last_save_without_a_newer_pane_keeps_the_reap_working() {
    for (name, end) in ENDS {
        let (mut live, state, window) = with_saved_window();
        saved_pane(&mut live, window);
        let guard = ReadOnly::new(&state.path().join("windows"));
        assert!(!live.core().save_window(window), "{name}");
        end(live.core(), window);
        drop(guard);
        let ended = ended_with_an_orphan(&mut live, state.path(), name);
        assert_eq!(ended.len(), 1, "{name}: {ended:?}");
    }
}

/// Puts the index of the state directory in a state, given what it held before.
type SetIndex = fn(&Path, &[u8]);

/// A new window whose file and index entry both failed is known only by its failed save: the next launch ends nothing
/// and lists it, and its deletion lets the reap work again.
#[test]
fn a_new_window_that_nothing_saved_blocks_the_reap_until_it_is_deleted() {
    let indexes: [(&str, SetIndex); 3] = [
        ("old index", |state, before| {
            std::fs::write(state.join("windows.json"), before).unwrap();
        }),
        ("no index", |state, _| {
            std::fs::remove_file(state.join("windows.json")).unwrap();
        }),
        ("nothing else", |state, _| {
            std::fs::remove_file(state.join("windows.json")).unwrap();
            std::fs::remove_dir_all(state.join("windows")).unwrap();
        }),
    ];
    for (name, set_index) in indexes {
        let (mut live, state, _) = with_saved_window();
        let before = std::fs::read(state.path().join("windows.json")).unwrap();
        let guard = ReadOnly::new(&state.path().join("windows"));
        let window = live.core().library_mut().new_window(Some("new"));
        let file = live.core().persistence.as_ref().unwrap().window_path(window);
        // the Windows guard covers only files that exist
        std::fs::create_dir(&file).ok();
        let daemon = newer_session(&mut live, window);
        live.core().save_all();
        drop(guard);
        let _ = std::fs::remove_dir(&file);
        set_index(state.path(), &before);
        assert_unindexed_blocks_until_deleted(&mut live, state.path(), window, &daemon, name);
    }
}

/// Removes window `window` from the index of the state directory.
fn unindex(state: &Path, window: Uuid) {
    let file = state.join("windows.json");
    let mut index: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    let windows = index["windows"].as_array_mut().unwrap();
    let before = windows.len();
    windows.retain(|entry| entry["id"] != json!(uuid_string(window)));
    assert_eq!(windows.len(), before - 1);
    std::fs::write(&file, index.to_string()).unwrap();
}

/// The index can miss a window whose own file hides panes, with no mark: the next launch lists it, and its deletion lets
/// the reap work again.
#[test]
fn an_unindexed_window_whose_file_hides_panes_blocks_the_reap_until_it_is_deleted() {
    for name in ["recorded loss", "damaged file", "pane without an identity"] {
        let (mut live, state, window, file) = with_closed_window();
        let daemon = daemon_name(saved_pane(&mut live, window));
        let saved = std::fs::read_to_string(&file).unwrap();
        let hidden = match name {
            "pane without an identity" => saved.replace("\"paneIdentity\"", "\"unknown\""),
            _ => "{ not json".to_owned(),
        };
        std::fs::write(&file, hidden).unwrap();
        if name == "recorded loss" {
            live.core().open_window(window);
            save_over(&mut live, window, &file);
        }
        unindex(state.path(), window);
        assert_unindexed_blocks_until_deleted(&mut live, state.path(), window, &daemon, name);
    }
}

/// A crash can leave the file of a new window and an index without it: the next launch lists the window, and its session
/// opens with it.
#[test]
fn an_unindexed_window_with_a_complete_file_comes_back_with_its_session() {
    let (mut live, state, window, _) = with_closed_window();
    let pane = saved_pane(&mut live, window);
    unindex(state.path(), window);
    relaunch(&mut live, state.path());
    assert!(live.kills().is_empty());
    assert!(complete(&mut live));
    assert!(live.core().library().windows().iter().any(|info| info.id == window));
    assert!(!live.core().library().is_open(window));
    live.core().open_window(window);
    let store = live.core().library().store(window).unwrap();
    assert_eq!(store.sessions().next().unwrap().pane_identity, pane);
    assert_deletion_frees(&mut live, state.path(), window, &daemon_name(pane), "complete file");
}

/// A write to the state directory, and if it landed.
#[cfg(unix)]
type Write = fn(&mut Core) -> bool;

/// The disk refuses every write at the close: this run still knows, and records it with the next write of any kind
/// that lands.
#[cfg(unix)]
#[test]
fn a_failed_save_the_disk_could_not_record_is_recorded_with_the_next_write() {
    let writes: [(&str, Write); 3] = [
        ("every window", Core::save_all),
        ("a remote window", |core| {
            let (remote, _) = core.library_mut().new_remote_window("box");
            core.library_mut().store_mut(remote).unwrap().catalog_mirrored = true;
            core.save_window(remote)
        }),
        ("the index", |core| {
            core.persistence.as_mut().unwrap().save_index(&core.library)
        }),
    ];
    for (name, write) in writes {
        let (mut live, state, window) = with_saved_window();
        let guards = [state.path().join("windows"), state.path().to_owned()].map(|dir| ReadOnly::new(&dir));
        newer_session(&mut live, window);
        live.core().close_window(window);
        live.core().commit();
        assert!(!complete(&mut live), "{name}");
        assert!(!live.send(LiveCmd::Prune, None, |_| {}).ok, "{name}");
        drop(guards);
        assert!(write(live.core()), "{name}");
        relaunch(&mut live, state.path());
        assert!(!complete(&mut live), "{name}");
        assert!(live.kills().is_empty(), "{name}");
    }
}

/// How many lines the walks log about `window` in `steps` and in three lists after it.
fn walk_lines(live: &mut Live, window: Uuid, steps: impl FnOnce(&mut Live)) -> usize {
    logged(|| {
        steps(live);
        for _ in 0..3 {
            complete(live);
        }
    })
    .lines()
    .filter(|line| line.contains("could not read the window") && line.contains(&window.to_string()))
    .count()
}

#[test]
fn a_window_opened_without_its_file_is_logged_once() {
    let (mut live, _state, window, file) = with_closed_window();
    std::fs::write(&file, "{ not json").unwrap();
    let opened = walk_lines(&mut live, window, |live| {
        live.core().open_window(window);
        live.core().commit();
    });
    assert_eq!(opened, 1);
    assert!(!live.send(LiveCmd::Prune, None, |_| {}).ok);
    let closed = walk_lines(&mut live, window, |live| {
        save_over(live, window, &file);
        live.core().close_window(window);
        live.core().commit();
    });
    assert_eq!(closed, 0, "the same loss, now read from the file");
}

#[test]
fn an_unreadable_window_is_logged_once_until_its_state_changes() {
    let (mut live, _state, closed, file) = with_closed_window();
    let good = std::fs::read(&file).unwrap();
    let lines = |live: &mut Live| walk_lines(live, closed, |_| {});
    assert_eq!(lines(&mut live), 0);
    std::fs::write(&file, "{ not json").unwrap();
    assert_eq!(lines(&mut live), 1);
    assert_eq!(lines(&mut live), 0);
    std::fs::remove_file(&file).unwrap();
    assert_eq!(lines(&mut live), 1, "another failure is another state");
    std::fs::write(&file, &good).unwrap();
    assert_eq!(lines(&mut live), 0);
    std::fs::remove_file(&file).unwrap();
    assert_eq!(lines(&mut live), 1, "a file that failed again after a good read");
}

#[test]
fn an_unlisted_windows_directory_is_logged_once() {
    let (mut live, state) = persisted();
    let windows = state.path().join("windows");
    std::fs::write(&windows, "not a directory").unwrap();
    let error = std::fs::read_dir(&windows).unwrap_err().to_string();
    let log = logged(|| {
        for _ in 0..3 {
            assert!(!complete(&mut live));
        }
    });
    assert_eq!(
        log.matches("could not enumerate the windows directory").count(),
        1,
        "{log}"
    );
    assert!(log.contains(&error), "{log}");
}

// MARK: - live.prune

#[test]
fn prune_kills_only_detached_orphans_and_reports_each() {
    let mut live = live();
    assert_eq!(
        result(&live.send(LiveCmd::Prune, None, |_| {})),
        json!({"text": "no orphan daemons", "affected": 0})
    );
    let (orphan, stale, busy) = (
        daemon_name(Uuid::from_u128(1)),
        daemon_name(Uuid::from_u128(2)),
        daemon_name(Uuid::from_u128(3)),
    );
    live.host.set_record(&orphan, Some(0), Some(11), None);
    live.host.set_record(&stale, Some(0), Some(12), None);
    live.host.set_record(&busy, Some(1), Some(13), None);
    live.host.set_record(&daemon_name(live.left), Some(0), Some(14), None);
    live.host.set_kill_outcome(&stale, Some(KillOutcome::StaleSocket));
    let response = live.send(LiveCmd::Prune, None, |_| {});
    assert_eq!(
        result(&response),
        json!({
            "text": format!(
                "killed {orphan}; {stale}: cleaned up a stale socket, the daemon may still be running"
            ),
            "affected": 1
        })
    );
    // never forced, and never the claimed pane's or an attached one
    assert_eq!(live.kills(), [(orphan, false), (stale, false)]);
}

/// Closes the live session for good, with a split, a scratch-less companion and another workspace's session, and lists
/// each one's daemon as still running: what a close leaves when its kill did not reach the server. The daemons, the
/// closed session's own first.
fn closed_with_their_daemons_running(live: &mut Live) -> Vec<String> {
    let split = live.split();
    let (session, left) = (live.session, live.left);
    let store = live.fixture.store_mut().unwrap();
    let companion = store
        .add_companion(session, CompanionOptions::default(), "/home/u")
        .unwrap();
    let companion = store.session(companion).unwrap().pane_identity;
    let workspace = store.add_workspace("other");
    let other = store.add_session(workspace, NewSession::at_cwd("/tmp")).unwrap();
    let other = store.session(other).unwrap().pane_identity;
    assert!(store.close_session(session).is_some());
    assert!(store.remove_workspace(workspace).is_some());
    live.core().commit();
    live.core().finish_pane_ends();
    let daemons = [left, split, companion, other].map(daemon_name).to_vec();
    for daemon in &daemons {
        live.host.set_record(daemon, Some(0), Some(11), None);
    }
    daemons
}

fn killed(live: &Live) -> std::collections::BTreeSet<String> {
    live.kills().into_iter().map(|(name, _)| name).collect()
}

/// A row that an update lost sits in Recent Closed while its program runs on: the next launch and a prune leave it, so
/// a reopen finds the program.
#[test]
fn the_reap_and_the_prune_keep_the_sessions_that_recent_closed_reopens() {
    let (mut live, state) = persisted();
    closed_with_their_daemons_running(&mut live);
    let before = live.kills().len();
    relaunch(&mut live, state.path());
    let orphan = daemon_name(Uuid::from_u128(1));
    live.host.set_record(&orphan, Some(0), Some(12), None);
    assert_eq!(
        result(&live.send(LiveCmd::Prune, None, |_| {})),
        json!({"text": format!("killed {orphan}; kept 4 that Recent Closed can reopen"), "affected": 1})
    );
    assert_eq!(
        result(&live.send(LiveCmd::Prune, None, |_| {})),
        json!({"text": "no orphan daemons; kept 4 that Recent Closed can reopen", "affected": 0})
    );
    assert_eq!(live.kills()[before..], [(orphan, false)]);

    let entry = live
        .core()
        .library()
        .recent_closed_items()
        .into_iter()
        .find(|item| item.session.is_some())
        .unwrap()
        .id;
    let opened = live
        .fixture
        .send(Command::Recent(RecentCmd::Open), Some(&wire(entry)), Args::default());
    assert!(opened.ok, "{opened:?}");
    let left = live.left;
    let library = live.core().library();
    let reopened = library
        .windows()
        .iter()
        .filter_map(|window| library.store(window.id))
        .flat_map(crate::model::AppStore::sessions)
        .any(|session| session.pane_identity == left);
    assert!(reopened, "the reopened row attaches to the same session");
}

#[test]
fn the_reap_ends_a_closed_session_once_recent_closed_lets_it_go() {
    let (mut live, state) = persisted();
    let daemons = closed_with_their_daemons_running(&mut live);
    let cleared = live
        .fixture
        .send(Command::Recent(RecentCmd::Clear), None, Args::default());
    assert!(cleared.ok, "{cleared:?}");
    relaunch(&mut live, state.path());
    let killed = killed(&live);
    assert!(daemons.iter().all(|daemon| killed.contains(daemon)), "{killed:?}");
}

/// A session that only Recent Closed holds keeps an outdated session server up, so a reset ends it too and says so.
#[test]
fn a_reset_ends_the_outdated_sessions_that_recent_closed_holds() {
    let (mut live, state) = persisted();
    let daemons = closed_with_their_daemons_running(&mut live);
    for daemon in &daemons {
        live.host.set_record(daemon, Some(0), Some(11), Some(50));
    }
    live.core().save_restore_mode(RestoreMode::Live);
    live.core().live.outdated_before = Some(100);
    let response = live.send(LiveCmd::Reset, None, |a| a.force = Some(true));
    let reply = result(&response);
    assert_eq!(reply["liveReset"]["panes"], json!(daemons.len()));
    let body = reply["text"].as_str().unwrap();
    assert!(
        body.ends_with(" 3 of them are closed: their programs end, and Recent Closed opens them again without them."),
        "{body}"
    );
    assert!(live.core().arm_live_reset_on_quit());
    relaunch(&mut live, state.path());
    let killed = killed(&live);
    assert!(daemons.iter().all(|daemon| killed.contains(daemon)), "{killed:?}");
}

#[test]
fn the_reset_dialog_counts_a_closed_session_and_leaves_out_a_current_one() {
    let (mut live, _state) = persisted();
    let daemons = closed_with_their_daemons_running(&mut live);
    live.core().save_restore_mode(RestoreMode::Live);
    live.core().live.outdated_before = Some(100);
    assert_eq!(
        live.core().prepare_live_reset(),
        Err(crate::ResetRefusal::NothingToReset)
    );
    live.host.set_record(&daemons[3], Some(0), Some(11), Some(50));
    let body = live.core().prepare_live_reset().unwrap().body;
    assert!(
        body.ends_with(" 1 of them is closed: its programs end, and Recent Closed opens it again without them."),
        "{body}"
    );
}

/// The list that cannot be read may hold any daemon.
#[test]
fn an_unreadable_recent_closed_list_blocks_the_reap_and_the_prune() {
    for (name, break_file) in &BREAKS[1..] {
        let (mut live, state) = persisted();
        let orphan = daemon_name(Uuid::from_u128(1));
        live.core().commit();
        let file = live
            .core()
            .persistence
            .as_ref()
            .unwrap()
            .recent_closed_store()
            .path()
            .to_path_buf();
        std::fs::write(&file, "").unwrap();
        break_file(&file);
        relaunch(&mut live, state.path());
        live.host.set_record(&orphan, Some(0), Some(11), None);
        live.core().run_live_launch();
        let refused = live.send(LiveCmd::Prune, None, |_| {});
        assert!(
            refused
                .error
                .as_deref()
                .is_some_and(|error| error.starts_with("could not read the recent closed list")),
            "{name}: {refused:?}"
        );
        assert!(live.kills().is_empty(), "{name}");
    }
}

// MARK: - live.kill

#[test]
fn kill_refuses_in_upstream_s_order() {
    let mut live = live();
    let sid = wire(live.session);
    let cases: [(Option<&str>, Edit, String); 7] = [
        (
            None,
            |a| (a.pane, a.force) = (Some("left".to_owned()), Some(true)),
            "live.kill requires an explicit --target".to_owned(),
        ),
        (
            Some("S"),
            |a| a.force = Some(true),
            "live.kill requires --pane left|right".to_owned(),
        ),
        (
            Some("S"),
            |a| (a.pane, a.force) = (Some("scratch".to_owned()), Some(true)),
            "live.kill requires --pane left|right".to_owned(),
        ),
        (
            Some("S"),
            |a| a.pane = Some("left".to_owned()),
            "live.kill requires --force".to_owned(),
        ),
        (
            Some("active"),
            |a| (a.pane, a.force) = (Some("left".to_owned()), Some(true)),
            "live.kill needs a session id; 'active' is not accepted".to_owned(),
        ),
        (
            Some(UNKNOWN),
            |a| (a.pane, a.force) = (Some("left".to_owned()), Some(true)),
            format!("no left pane daemon for session {UNKNOWN}"),
        ),
        (
            Some("S"),
            |a| (a.pane, a.force) = (Some("right".to_owned()), Some(true)),
            "no right pane daemon for session S".to_owned(),
        ),
    ];
    for (target, edit, error) in cases {
        let target = target.map(|target| if target == "S" { sid.as_str() } else { target });
        assert_eq!(
            live.send(LiveCmd::Kill, target, edit),
            failure(&error.replace("session S", &format!("session {sid}"))),
            "{target:?}"
        );
    }
    let window = live.send(LiveCmd::Kill, Some(&sid), |a| {
        (a.pane, a.force, a.window) = (Some("left".to_owned()), Some(true), Some("active".to_owned()));
    });
    assert_eq!(window, failure("live.kill needs a window id; 'active' is not accepted"));
    let other = live.send(LiveCmd::Kill, Some(&sid), |a| {
        (a.pane, a.force, a.window) = (Some("left".to_owned()), Some(true), Some(UNKNOWN.to_owned()));
    });
    assert_eq!(other, failure(&format!("no such window: {UNKNOWN}")));
    // claimed, but no daemon runs
    let absent = live.send(LiveCmd::Kill, Some(&sid), |a| {
        (a.pane, a.force) = (Some("left".to_owned()), Some(true));
    });
    assert_eq!(absent, failure(&format!("{} is not running", daemon_name(live.left))));
    assert!(live.kills().is_empty());
}

#[test]
fn a_confirmed_kill_closes_the_split_and_is_not_finalized_twice() {
    let mut live = live();
    let split = live.split();
    let daemon = daemon_name(split);
    live.host.set_record(&daemon, Some(1), Some(20), None);
    let sid = wire(live.session);
    let response = live.send(LiveCmd::Kill, Some(&sid), |a| {
        (a.pane, a.force) = (Some("bottom".to_owned()), Some(true));
    });
    assert_eq!(
        result(&response),
        json!({"id": sid, "text": format!("killed {daemon}"), "pane": "right"})
    );
    let _ = live.core().commit();
    let session = live.fixture.store().session(live.session).unwrap();
    assert!(!session.split.exists && session.split_pane_identity.is_none());
    // the forced kill only: the split's removal does not ask the host to kill a name that is gone
    assert_eq!(live.kills(), [(daemon, true)]);
}

/// Upstream's `zmx.kill.pane` cases: the pinned form checks its token after the kill refusals and before any kill.
#[test]
fn a_pinned_kill_requires_its_token_and_refuses_one_that_is_no_longer_that_pane() {
    let mut live = live();
    let split = live.split();
    let daemon = daemon_name(split);
    live.host.set_record(&daemon, Some(1), Some(20), None);
    let sid = wire(live.session);
    let pinned = |live: &mut Live, token: Option<&str>| {
        live.send(LiveCmd::KillPane, Some(&sid), |a| {
            (a.pane, a.force, a.pane_id) = (Some("right".to_owned()), Some(true), token.map(str::to_owned));
        })
    };
    assert_eq!(
        live.send(LiveCmd::KillPane, None, |a| (a.pane, a.force) =
            (Some("left".to_owned()), Some(true))),
        failure("live.kill.pane requires an explicit --target")
    );
    assert_eq!(
        live.send(LiveCmd::KillPane, Some(&sid), |a| a.pane = Some("left".to_owned())),
        failure("live.kill.pane requires --force")
    );
    assert_eq!(pinned(&mut live, None), failure("live.kill.pane requires --pane-id"));
    assert_eq!(
        pinned(&mut live, Some("  ")),
        failure("live.kill.pane requires --pane-id")
    );
    let left = uuid_string(live.left);
    assert_eq!(
        pinned(&mut live, Some(&left)),
        failure(&format!("pane {left} is no longer the right pane; nothing was killed"))
    );
    assert!(live.kills().is_empty());
    let response = pinned(&mut live, Some(&uuid_string(split)));
    assert_eq!(
        result(&response),
        json!({"id": sid, "text": format!("killed {daemon}"), "pane": "right"})
    );
    assert_eq!(live.kills(), [(daemon, true)]);
}

#[test]
fn a_killed_parent_respawns_and_its_new_daemon_ends_with_the_session() {
    let mut live = live();
    let parent = live.session;
    let options = CompanionOptions {
        select: false,
        ..CompanionOptions::default()
    };
    let companion = live
        .fixture
        .store_mut()
        .unwrap()
        .add_companion(parent, options, "/home/u")
        .unwrap();
    let daemon = daemon_name(live.left);
    live.host.set_record(&daemon, Some(1), Some(20), None);
    let sid = wire(parent);
    let response = live.send(LiveCmd::Kill, Some(&sid), |a| {
        (a.pane, a.force) = (Some("left".to_owned()), Some(true));
    });
    assert!(response.ok, "{response:?}");
    let _ = live.core().commit();
    let session = live.fixture.store().session(parent).unwrap();
    assert_eq!((session.primary_respawns(), session.pane_identity), (1, live.left));
    assert!(!session.surface.is_present(), "the frontend mounts the fresh terminal");
    assert_eq!(live.kills(), [(daemon.clone(), true)]);

    // the respawned shell runs a new daemon under the same name, which the parent's close ends like any other
    let companion = live.fixture.store().session(companion).unwrap().pane_identity;
    live.fixture.store_mut().unwrap().close_session(parent);
    let _ = live.core().commit();
    let names: Vec<String> = live.kills().into_iter().map(|(name, _)| name).collect();
    assert_eq!(names, [daemon.clone(), daemon_name(companion), daemon]);
}

#[test]
fn an_unconfirmed_kill_leaves_the_pane() {
    let mut live = live();
    let daemon = daemon_name(live.left);
    live.host.set_record(&daemon, Some(1), Some(20), None);
    live.host.set_kill_outcome(&daemon, Some(KillOutcome::StaleSocket));
    let sid = wire(live.session);
    let kill = |live: &mut Live| {
        live.send(LiveCmd::Kill, Some(&sid), |a| {
            (a.pane, a.force) = (Some("left".to_owned()), Some(true));
        })
    };
    assert_eq!(
        kill(&mut live),
        failure(&format!(
            "{daemon} did not confirm the kill; the session host cleaned up a stale socket and the daemon may still \
             be running"
        ))
    );
    live.host
        .set_kill_outcome(&daemon, Some(KillOutcome::Failed("busy".to_owned())));
    assert_eq!(kill(&mut live), failure(&format!("could not kill {daemon}: busy")));
    assert!(live.fixture.store().session(live.session).is_some());
}

// MARK: - live.screen

#[test]
fn screen_reads_the_daemon_grid_by_name() {
    let mut live = live();
    let cases: [(Edit, &str); 4] = [
        (|_| {}, "live.screen requires a daemon name"),
        (
            |a| a.name = Some("two words".to_owned()),
            "live.screen requires a daemon name",
        ),
        (
            |a| (a.name, a.all, a.lines) = (Some("ngterm-x".to_owned()), Some(true), Some(3)),
            "use either --all or --lines, not both",
        ),
        (
            |a| (a.name, a.lines) = (Some("ngterm-x".to_owned()), Some(0)),
            "--lines must be greater than 0",
        ),
    ];
    for (edit, error) in cases {
        assert_eq!(live.send(LiveCmd::Screen, None, edit), failure(error));
    }
    assert_eq!(
        live.send(LiveCmd::Screen, None, |a| a.name = Some("ngterm-x".to_owned())),
        failure("could not read the live session screen of ngterm-x")
    );
    live.host.insert("ngterm-x", "two\nthree\n");
    live.host.set_scrollback("ngterm-x", "one\n");
    assert_eq!(
        result(&live.send(LiveCmd::Screen, None, |a| a.name = Some(" ngterm-x ".to_owned()))),
        json!({"text": "two\nthree\n"})
    );
    assert_eq!(
        result(&live.send(LiveCmd::Screen, None, |a| (a.name, a.lines) =
            (Some("ngterm-x".to_owned()), Some(2)))),
        json!({"text": "two\nthree"})
    );
}

// MARK: - the finalizer

#[test]
fn a_soft_closed_session_ends_its_daemons_only_once_the_close_is_final() {
    let mut live = live();
    let split = live.split();
    let session = live.session;
    assert!(live.fixture.store_mut().unwrap().soft_close_session(session));
    // a soft close holds the daemons for its undo window; making it final ends both
    let _ = live.core().commit();
    assert!(live.kills().is_empty(), "killed inside the undo window");
    live.core().library_mut().finalize_all_pending_closes();
    let _ = live.core().commit();
    let mut killed: Vec<(String, bool)> = live.kills();
    killed.sort();
    let mut expected = vec![(daemon_name(live.left), true), (daemon_name(split), true)];
    expected.sort();
    assert_eq!(killed, expected);
}

#[test]
fn a_hard_closed_session_ends_its_daemons_at_once() {
    let mut live = live();
    let sid = wire(live.session);
    // one target closes for good
    assert!(live.fixture.session(SessionCmd::Close, Some(&sid), Args::default()).ok);
    let _ = live.core().commit();
    assert_eq!(live.kills(), [(daemon_name(live.left), true)]);
}

#[test]
fn a_closed_split_ends_only_its_daemon() {
    let mut live = live();
    let split = live.split();
    let sid = wire(live.session);
    assert!(
        live.fixture
            .session(SessionCmd::SplitClose, Some(&sid), Args::default())
            .ok
    );
    let _ = live.core().commit();
    assert_eq!(live.kills(), [(daemon_name(split), true)]);
}

// MARK: - live seeds

#[test]
fn a_live_launch_wraps_the_pane_in_its_daemon() {
    let mut live = live();
    let token = uuid_string(live.left);
    let seed = live.fixture.core.request_pane_spawn(live.session, &token).unwrap();
    assert!(seed.live && !seed.wait_after_command && seed.initial_input.is_none());
    // the attach as data is what the shell line runs: the in-process attach and the CLI's agree
    let attach = seed.attach.clone().unwrap();
    assert_eq!(attach.session, daemon_name(live.left));
    assert_eq!(
        seed.command.as_deref(),
        Some(crate::live::support::settled(&crate::command_restore::shell_quoted_line(&attach.arguments())).as_str())
    );
    let command = seed.command.unwrap();
    let executable = crate::live::test_executable(live.resources.path(), "sh");
    let attach = crate::command_restore::shell_quoted_line(&[executable.to_str().unwrap(), "attach"]);
    assert!(command.contains(&format!("; exec {attach} '")), "{command}");
    assert!(command.contains(&daemon_name(live.left)), "{command}");
    let env = |key: &str| {
        seed.env
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.clone())
    };
    assert_eq!(env("NGTERM_PANE_ID"), Some(token));
    assert_eq!(env("SHELL").as_deref(), Some("/bin/zsh"));
    assert!(env("NGTERM_LIVE_MANAGED").is_some_and(|nonce| nonce.len() == 32));
    assert_eq!(
        env("NGTERM_LIVE_MANAGED_CLAIM"),
        None,
        "a launch attach never claims the lead"
    );
}

/// upstream's v0.39.0 behavior change: a live `--command` session runs its command as the pane's ending creation (no
/// login shell after it) and holds on `--wait`.
#[test]
fn a_live_command_session_ends_its_pane_with_the_command_and_holds_on_wait() {
    let mut live = live();
    let session = live.session;
    let found = live.fixture.store_mut().unwrap().session_mut(session).unwrap();
    found.launch.command = Some("lazygit --path 'two words'".to_owned());
    found.launch.wait = true;
    let token = uuid_string(live.left);
    let seed = live.fixture.core.request_pane_spawn(session, &token).unwrap();
    assert!(seed.live && seed.wait_after_command);
    let attach = seed.attach.unwrap();
    let ending = crate::live::replay::render_ending(
        "lazygit --path 'two words'",
        crate::live::shell_integration::LoginShell::Zsh,
    );
    assert_eq!(attach.argv, ["/bin/zsh", "-lic", ending.as_str()]);
}

/// Lazy restore: a dormant Live session's daemon runs on unattached, so the tree reads it as live-backed, and
/// `live.present` and `session.restart` wake it rather than refuse it as not live.
#[test]
fn a_dormant_live_session_reads_as_backed_and_wakes_for_present_and_restart() {
    let mut live = live_with(2, RestoreMode::Live);
    let dormant = [live.fixture.sessions[1], live.fixture.sessions[2]];
    let tokens: Vec<String> = dormant.iter().map(|id| make_dormant(&mut live, *id)).collect();
    let tree = live.core().tree(None).unwrap();
    let node = tree
        .workspaces
        .iter()
        .flat_map(|workspace| &workspace.sessions)
        .find(|node| node.id == uuid_string(dormant[0]))
        .unwrap();
    assert_eq!(node.backed_by_live, Some(true));
    assert_eq!(node.realized, Some(false));

    assert!(live.send(LiveCmd::Present, Some(&uuid_string(dormant[0])), |_| {}).ok);
    let restart = live.fixture.session(
        SessionCmd::Restart,
        Some(&uuid_string(dormant[1])),
        args(|a| a.pane = Some("left".to_owned())),
    );
    assert_eq!(restart.error.as_deref(), Some("session not realized"));
    let grants = live.core().take_spawn_grants();
    let woken: Vec<(Uuid, String)> = grants
        .iter()
        .map(|grant| (grant.session, grant.token.clone()))
        .collect();
    assert_eq!(
        woken,
        vec![(dormant[0], tokens[0].clone()), (dormant[1], tokens[1].clone())]
    );
    assert!(
        grants.iter().all(|grant| grant.seed.live),
        "each attaches to its daemon"
    );
}

/// Makes `id` a restored session not shown yet, its main terminal not up: answers the terminal's token.
pub(super) fn make_dormant(live: &mut Live, id: Uuid) -> String {
    let session = live.fixture.store_mut().unwrap().session_mut(id).unwrap();
    session.was_restored = true;
    let token = uuid_string(session.pane_identity);
    let _ = session
        .pane_slot_mut(StatusPane::Left)
        .replace(Box::new(FakeSurface::new(token.clone()).with_realized(false)));
    assert_eq!(live.core().request_pane_spawn(id, &token), None, "dormant");
    token
}

/// Outside Live a dormant pane has no daemon to restart in: refused as upstream refuses it, and left asleep.
#[test]
fn a_restart_outside_live_refuses_a_dormant_pane_without_waking_it() {
    let mut live = live_with(1, RestoreMode::None);
    let dormant = live.fixture.sessions[1];
    make_dormant(&mut live, dormant);
    let restart = live.fixture.session(
        SessionCmd::Restart,
        Some(&uuid_string(dormant)),
        args(|a| a.pane = Some("left".to_owned())),
    );
    assert_eq!(
        restart.error.as_deref(),
        Some("session.restart needs Live sessions mode; this pane has no live shell to replace")
    );
    assert_eq!(live.core().take_spawn_grants(), Vec::new(), "still dormant");
}

/// A confirmed kill of a dormant pane's daemon closes the pane, as its exit would have once attached: a later wake
/// must not attach anew and start the killed program again.
#[test]
fn a_confirmed_kill_closes_a_dormant_pane() {
    let mut live = live_with(1, RestoreMode::Live);
    let dormant = live.fixture.sessions[1];
    let identity = live.fixture.store().session(dormant).unwrap().pane_identity;
    make_dormant(&mut live, dormant);
    let daemon = daemon_name(identity);
    live.host.set_record(&daemon, Some(0), Some(20), None);
    let response = live.send(LiveCmd::Kill, Some(&uuid_string(dormant)), |a| {
        (a.pane, a.force) = (Some("left".to_owned()), Some(true));
    });
    assert!(response.ok, "{response:?}");
    let _ = live.core().commit();
    assert!(
        live.fixture.store().session(dormant).is_none(),
        "the pane's close closed its session"
    );
    live.core().wake_shown_sessions();
    assert_eq!(live.core().take_spawn_grants(), Vec::new());
}

/// A restart retried while the woken pane's terminal is still starting answers `session not realized` again, as
/// upstream's unrealized Live view does, never the refusal a pane outside Live gets.
#[test]
fn a_restart_retried_while_the_woken_pane_starts_is_still_not_realized() {
    let mut live = live_with(1, RestoreMode::Live);
    let dormant = live.fixture.sessions[1];
    make_dormant(&mut live, dormant);
    let restart = |live: &mut Live| {
        live.fixture.session(
            SessionCmd::Restart,
            Some(&uuid_string(dormant)),
            args(|a| a.pane = Some("left".to_owned())),
        )
    };
    assert_eq!(restart(&mut live).error.as_deref(), Some("session not realized"));
    assert_eq!(live.core().take_spawn_grants().len(), 1, "woken");
    assert_eq!(restart(&mut live).error.as_deref(), Some("session not realized"));
}

/// A hidden split has no terminal mounted: a confirmed kill of its daemon leaves the session and its main pane's
/// daemon alone.
#[test]
fn a_confirmed_kill_of_a_dormant_hidden_split_leaves_the_session() {
    let mut live = live_with(1, RestoreMode::Live);
    let dormant = live.fixture.sessions[1];
    make_dormant(&mut live, dormant);
    let store = live.fixture.store_mut().unwrap();
    store.set_split_visibility(dormant, true, None);
    store.set_split_visibility(dormant, false, None);
    let split = store
        .session(dormant)
        .unwrap()
        .split_pane_identity
        .expect("a hidden split");
    let daemon = daemon_name(split);
    live.host.set_record(&daemon, Some(0), Some(20), None);
    let response = live.send(LiveCmd::Kill, Some(&uuid_string(dormant)), |a| {
        (a.pane, a.force) = (Some("right".to_owned()), Some(true));
    });
    assert!(response.ok, "{response:?}");
    let _ = live.core().commit();
    assert!(live.fixture.store().session(dormant).is_some());
    assert_eq!(live.kills(), [(daemon, true)], "only the split's daemon");
}

/// The settings as each launch finds them, through the store and the decision to the reap.
#[test]
fn a_launch_that_cannot_tell_its_restore_mode_ends_no_live_session() {
    let cases: [(&str, Break, Option<&str>); 5] = [
        ("absent", |_| {}, None),
        (
            "none",
            |file| std::fs::write(file, r#"{"restoreMode":"none"}"#).unwrap(),
            None,
        ),
        (
            "unreadable",
            |file| std::fs::create_dir(file).unwrap(),
            Some("could not be read"),
        ),
        (
            "damaged",
            |file| std::fs::write(file, r#"{"restoreMode":"live",}x"#).unwrap(),
            Some("could not be decoded"),
        ),
        (
            "unknown mode",
            |file| std::fs::write(file, r#"{"restoreMode":"Live"}"#).unwrap(),
            Some("unknown restore mode"),
        ),
    ];
    for (name, write, skipped) in cases {
        let (mut live, state) = persisted();
        let store = crate::persist::SettingsStore::new(state.path());
        write(&store.path());
        let daemon = daemon_name(live.left);
        live.host.set_record(&daemon, Some(0), Some(11), None);
        let settings = store.load();
        let decision = RestoreLaunchDecision::new(settings.effective_restore_mode(), None)
            .with_mode_unknown(settings.restore_mode_unknown.map(|unknown| unknown.reason));
        live.core().set_restore_launch(decision);

        let log = logged(|| live.core().run_live_launch());

        let expected = if skipped.is_some() {
            Vec::new()
        } else {
            vec![(daemon, true)]
        };
        assert_eq!(live.kills(), expected, "{name}");
        match skipped {
            Some(reason) => assert!(
                log.contains("skipping the live-session reap") && log.contains(reason),
                "{name}: {log}"
            ),
            None => assert!(!log.contains("skipping"), "{name}: {log}"),
        }
    }
}

#[test]
fn a_fallback_or_ordinary_launch_runs_a_plain_shell() {
    for (requested, reason) in [
        (RestoreMode::Live, Some("no session server".to_owned())),
        (RestoreMode::None, None),
    ] {
        let mut live = live();
        live.core()
            .set_restore_launch(RestoreLaunchDecision::new(requested, reason));
        let token = uuid_string(live.left);
        let seed = live.fixture.core.request_pane_spawn(live.session, &token).unwrap();
        assert!(
            !seed.live && seed.command.is_none() && seed.env.is_empty(),
            "{requested:?}"
        );
    }
}

// MARK: - the tree's backing (upstream's `AppStoreTreeProjectionTests` hidden-split cases, #762)

/// Gives `id` a split hidden since the launch: it exists with its identity, laid out nowhere, no terminal mounted.
fn hide_split_since_launch(live: &mut Live, id: Uuid) -> Uuid {
    let store = live.fixture.store_mut().unwrap();
    store.set_split_visibility(id, true, None);
    store.set_split_visibility(id, false, None);
    let session = store.session(id).unwrap();
    assert!(session.split.exists && !session.split_surface.is_present());
    session.split_pane_identity.expect("a hidden split")
}

/// Puts a realized terminal in `id`'s pane `role`, a live-session client or not.
fn mount_realized(live: &mut Live, id: Uuid, role: StatusPane, backed: bool) {
    let session = live.fixture.store_mut().unwrap().session_mut(id).unwrap();
    let identity = match role {
        StatusPane::Right => session.split_pane_identity.unwrap(),
        _ => session.pane_identity,
    };
    let _ = session.pane_slot_mut(role).replace(Box::new(
        FakeSurface::new(uuid_string(identity)).with_live_session(backed),
    ));
}

/// The tree's `backedByLive` of session `id`, then of its `right` surface.
fn tree_backing(live: &mut Live, id: Uuid) -> (Option<bool>, Option<bool>) {
    let tree = live.core().tree(None).unwrap();
    let node = tree
        .workspaces
        .iter()
        .flat_map(|workspace| &workspace.sessions)
        .find(|node| node.id == uuid_string(id))
        .unwrap();
    let right = node
        .surfaces
        .iter()
        .flatten()
        .find(|surface| surface.kind == "right")
        .and_then(|surface| surface.backed_by_live);
    (node.backed_by_live, right)
}

/// The tree's `liveAttribution` of session `id`, then its `splitLiveAttribution`.
fn tree_attribution(live: &mut Live, id: Uuid) -> (Option<String>, Option<String>) {
    let tree = live.core().tree(None).unwrap();
    let node = tree
        .workspaces
        .iter()
        .flat_map(|workspace| &workspace.sessions)
        .find(|node| node.id == uuid_string(id))
        .unwrap();
    (node.live_attribution.clone(), node.split_live_attribution.clone())
}

/// Upstream reads the attribution off the pane's own view (`liveAttributions`): a pane with no terminal mounted gets
/// none, though `backedByLive` takes its sibling's (`zmxBacking(for:)`).
#[test]
fn a_pane_with_no_terminal_gets_no_live_attribution() {
    let unknown = Some("unknown".to_owned());
    let mut live = live();
    let session = live.session;
    mount_realized(&mut live, session, StatusPane::Left, true);
    hide_split_since_launch(&mut live, session);
    assert_eq!(tree_backing(&mut live, session), (Some(true), Some(true)));
    assert_eq!(
        tree_attribution(&mut live, session),
        (unknown.clone(), None),
        "hidden split"
    );
    mount_realized(&mut live, session, StatusPane::Right, true);
    let found = live.fixture.store_mut().unwrap().session_mut(session).unwrap();
    found.split.focused = true;
    drop(found.pane_slot_mut(StatusPane::Left).take());
    assert_eq!(tree_backing(&mut live, session), (Some(true), Some(true)));
    assert_eq!(tree_attribution(&mut live, session), (None, unknown), "hidden primary");
}

/// Upstream's `liveHostStale` and `splitLiveHostStale` (#972): set beside the attribution of a pane whose session
/// server is of an earlier login, omitted otherwise.
#[test]
fn a_pane_on_a_server_of_an_earlier_login_reports_its_host_stale() {
    let mut live = live();
    let session = live.session;
    let split = live.split();
    mount_realized(&mut live, session, StatusPane::Left, true);
    for pane in [live.left, split] {
        live.host.set_record(&daemon_name(pane), Some(1), Some(100), Some(50));
    }
    let stale = |live: &mut Live| {
        let tree = live.core().tree(None).unwrap();
        let node = tree
            .workspaces
            .iter()
            .flat_map(|workspace| &workspace.sessions)
            .find(|node| node.id == uuid_string(session))
            .unwrap();
        (node.live_host_stale, node.split_live_host_stale)
    };
    assert_eq!(stale(&mut live), (None, None));
    live.host.set_earlier_host(&daemon_name(live.left), true);
    assert_eq!(stale(&mut live), (Some(true), None));
    live.host.set_earlier_host(&daemon_name(split), true);
    assert_eq!(stale(&mut live), (Some(true), Some(true)));
    live.host.fail_list("down");
    assert_eq!(stale(&mut live), (None, None), "no listing, no claim");
}

/// The tree puts the top-level sessions last and the sidebar order puts them first.
#[test]
fn each_tree_row_reports_the_live_fields_of_its_own_session() {
    let mut live = live();
    let top = live.session;
    let moved = live.fixture.session(
        SessionCmd::Move,
        Some(&wire(top)),
        args(|a| a.workspace = Some("root".to_owned())),
    );
    assert!(moved.ok, "{moved:?}");
    let named = live.fixture.add_session(live.fixture.workspace);
    let store = live.fixture.store_mut().unwrap();
    store.set_split_visibility(named, true, None);
    let split = store.session(named).unwrap().split_pane_identity.unwrap();
    mount_realized(&mut live, top, StatusPane::Left, true);
    mount_realized(&mut live, named, StatusPane::Left, false);
    mount_realized(&mut live, named, StatusPane::Right, true);
    for (pane, leader) in [(live.left, 100), (split, 200)] {
        live.host
            .set_record(&daemon_name(pane), Some(1), Some(leader), Some(50));
        live.host.set_earlier_host(&daemon_name(pane), true);
    }
    let left = live.left;
    set_lead(live.core(), left, "follower");
    let _presenter = present(&mut live, &SUPPORTED_KINDS);

    let mut row = |id| {
        let node = node(&mut live.fixture, id);
        let session = [
            "backedByLive",
            "liveAttribution",
            "splitLiveAttribution",
            "liveHostStale",
            "splitLiveHostStale",
        ]
        .map(|field| node[field].clone());
        let surfaces: Vec<_> = node["surfaces"]
            .as_array()
            .unwrap()
            .iter()
            .map(|surface| ["kind", "backedByLive", "remote"].map(|field| surface[field].clone()))
            .collect();
        (session, surfaces)
    };
    let (yes, no, none) = (json!(true), json!(false), Value::Null);
    let unknown = json!("unknown");
    assert_eq!(
        row(top),
        (
            [yes.clone(), unknown.clone(), none.clone(), yes.clone(), none.clone()],
            vec![[json!("left"), yes.clone(), yes.clone()]]
        )
    );
    assert_eq!(
        row(named),
        (
            [no.clone(), none.clone(), unknown, none.clone(), yes.clone()],
            vec![[json!("left"), no, none.clone()], [json!("right"), yes, none]]
        )
    );
}

#[test]
fn a_hidden_unrealized_split_takes_the_primarys_backing() {
    for backed in [true, false] {
        let mut live = live();
        let session = live.session;
        mount_realized(&mut live, session, StatusPane::Left, backed);
        hide_split_since_launch(&mut live, session);
        assert_eq!(
            tree_backing(&mut live, session),
            (Some(backed), Some(backed)),
            "{backed}"
        );
    }
}

#[test]
fn a_hidden_unrealized_primary_takes_the_focused_splits_backing() {
    let mut live = live();
    let session = live.session;
    hide_split_since_launch(&mut live, session);
    mount_realized(&mut live, session, StatusPane::Right, true);
    let found = live.fixture.store_mut().unwrap().session_mut(session).unwrap();
    found.split.focused = true;
    drop(found.pane_slot_mut(StatusPane::Left).take());
    assert_eq!(tree_backing(&mut live, session), (Some(true), Some(true)));
}

#[test]
fn a_realized_unbacked_split_still_clears_the_session_backing() {
    let mut live = live();
    let session = live.session;
    hide_split_since_launch(&mut live, session);
    mount_realized(&mut live, session, StatusPane::Right, false);
    assert_eq!(tree_backing(&mut live, session), (Some(false), Some(false)));
}

/// A relaunched Live session whose split stayed hidden: waking it grants its main pane alone (the deck mounts no
/// terminal for a pane it does not lay out, so the split never asks), and the tree reads both panes as backed by the
/// launch's disposition, dormant and woken alike, while a confirmed kill of the split's daemon closes nothing.
#[test]
fn a_woken_session_with_a_hidden_split_reads_as_backed() {
    let mut live = live_with(1, RestoreMode::Live);
    let dormant = live.fixture.sessions[1];
    let split = hide_split_since_launch(&mut live, dormant);
    let token = make_dormant(&mut live, dormant);
    assert_eq!(tree_backing(&mut live, dormant), (Some(true), Some(true)), "dormant");
    live.core().wake_session(dormant);
    let grants: Vec<(Uuid, String)> = live
        .core()
        .take_spawn_grants()
        .into_iter()
        .map(|grant| (grant.session, grant.token))
        .collect();
    assert_eq!(grants, [(dormant, token)], "the main pane alone");
    assert!(
        !live
            .fixture
            .store()
            .session(dormant)
            .unwrap()
            .split_surface
            .is_present()
    );
    assert_eq!(tree_backing(&mut live, dormant), (Some(true), Some(true)), "woken");
    let daemon = daemon_name(split);
    live.host.set_record(&daemon, Some(0), Some(20), None);
    let response = live.send(LiveCmd::Kill, Some(&uuid_string(dormant)), |a| {
        (a.pane, a.force) = (Some("right".to_owned()), Some(true));
    });
    assert!(response.ok, "{response:?}");
    let _ = live.core().commit();
    let session = live.fixture.store().session(dormant).expect("the session stays");
    assert!(session.split.exists, "no client of the killed daemon to close");
}

/// Outside Live a hidden split takes the primary's plain shell: the session reads as not backed.
#[test]
fn a_hidden_split_outside_live_reads_as_not_backed() {
    let mut live = live_with(1, RestoreMode::None);
    let dormant = live.fixture.sessions[1];
    hide_split_since_launch(&mut live, dormant);
    make_dormant(&mut live, dormant);
    assert_eq!(tree_backing(&mut live, dormant), (Some(false), Some(false)));
}

// MARK: - the lead

/// Feeds the role report `role` of the live pane's current attachment.
pub(super) fn report(live: &mut Live, token: &str, nonce: &str, role: &str, generation: u32) -> bool {
    let title = format!("ngterm-live-role;{nonce}:{role}:{generation}");
    live.fixture
        .core
        .report_pane(live.session, token, &crate::PaneReport::Title(title))
}

/// Spawns the live pane, which begins its attachment, and returns its nonce.
pub(super) fn spawn_live(live: &mut Live) -> String {
    let token = uuid_string(live.left);
    let seed = live.fixture.core.request_pane_spawn(live.session, &token).unwrap();
    seed.env
        .into_iter()
        .find(|(key, _)| key == "NGTERM_LIVE_MANAGED")
        .map(|(_, nonce)| nonce)
        .unwrap()
}

#[test]
fn a_pane_without_a_reported_role_has_no_lead_to_take() {
    let mut live = live();
    let sid = wire(live.session);
    assert_eq!(
        live.fixture.session(SessionCmd::Lead, Some(&sid), Args::default()),
        failure("pane has no lead to take")
    );
}

#[test]
fn a_malformed_report_under_a_reserved_prefix_is_never_the_title_of_the_row() {
    let mut live = live();
    let token = uuid_string(live.left);
    let mut reported = |title: &str| {
        let (session, report) = (live.session, crate::PaneReport::Title(title.to_owned()));
        live.core().report_pane(session, &token, &report);
        live.fixture.store().session(live.session).unwrap().osc_title.clone()
    };
    assert_eq!(reported("vim").as_deref(), Some("vim"));
    for title in [
        "ngterm-live-role;foo",
        "ngterm-live-role;",
        "zmx-role;foo",
        "zmx-role;n:leader:x",
    ] {
        assert_eq!(reported(title).as_deref(), Some("vim"), "{title}");
    }
    assert_eq!(
        reported("zmx-roles").as_deref(),
        Some("zmx-roles"),
        "a title of a program"
    );
}

#[test]
fn a_leading_pane_answers_lead_and_reads_and_types_through_its_daemon() {
    let mut live = live();
    let token = uuid_string(live.left);
    let nonce = spawn_live(&mut live);
    let daemon = daemon_name(live.left);
    live.host.insert(&daemon, "from the daemon\n");
    live.probe.set_lines(["from the surface"]);
    // a report for another attachment is dropped; the title never reaches the session
    assert!(!report(&mut live, &token, "other", "leader", 1));
    assert!(report(&mut live, &token, &nonce, "leader", 1));
    let session = live.fixture.store().session(live.session).unwrap();
    assert_eq!(session.osc_title, None);
    let sid = wire(live.session);
    assert_eq!(
        live.fixture.session(SessionCmd::Lead, Some(&sid), Args::default()),
        Response::with_result(json!({"id": sid}))
    );
    let tree = result(&live.fixture.send(Command::Tree, None, Args::default()));
    let surfaces = &tree["tree"]["workspaces"][0]["sessions"][0]["surfaces"];
    assert_eq!(surfaces[0]["lead"], json!("leader"));
    // the viewport of a pane that leads is its own; the full buffer is the daemon's
    let text = |live: &mut Live, all| {
        result(
            &live
                .fixture
                .session(SessionCmd::Text, Some(&sid), args(|a| a.all = all)),
        )["text"]
            .clone()
    };
    assert_eq!(text(&mut live, None), json!("from the surface"));
    assert_eq!(text(&mut live, Some(true)), json!("from the daemon\n"));
    let lines = live
        .fixture
        .session(SessionCmd::Text, Some(&sid), args(|a| a.lines = Some(1)));
    assert_eq!(result(&lines)["text"], json!("from the daemon"));
    // typing takes the daemon's acknowledged path, the final Return paced
    assert!(
        live.fixture
            .session(SessionCmd::Type, Some(&sid), args(|a| a.text = Some("ls\n".to_owned())))
            .ok
    );
    assert_eq!(live.host.session(&daemon).unwrap().typed, b"ls\r");
    assert!(live.probe.typed().is_empty());
}

#[test]
fn a_follower_is_covered_and_taken_over_with_the_claim() {
    let mut live = live();
    let token = uuid_string(live.left);
    let nonce = spawn_live(&mut live);
    assert!(report(&mut live, &token, &nonce, "follower", 1));
    let cover = live.core().pane_lead_cover(&token).unwrap();
    assert_eq!(
        (cover.title, cover.offers_takeover, cover.asked),
        ("In use from another machine", true, false)
    );
    let sid = wire(live.session);
    // a covered pane's own surface answers nothing
    assert_eq!(
        live.fixture.session(SessionCmd::Copy, Some(&sid), Args::default()),
        failure("pane is covered while another machine leads it; take the lead first (session lead)")
    );
    assert!(live.fixture.session(SessionCmd::Lead, Some(&sid), Args::default()).ok);
    let replacements = live.core().take_pane_replacements();
    assert_eq!(replacements.len(), 1);
    let fresh = &replacements[0];
    assert_eq!((fresh.session, fresh.token.as_str()), (live.session, token.as_str()));
    assert!(
        fresh
            .command
            .ends_with("'/bin/sh' '-c' 'printf '\\''%s\\n'\\'' '\\''ngterm: session is gone'\\''; exit 1'")
    );
    assert!(
        fresh
            .env
            .iter()
            .any(|(key, value)| key == "NGTERM_LIVE_MANAGED_CLAIM" && value == "1")
    );
    // covered until the fresh attach reports, and asked once
    assert_eq!(live.core().pane_lead_cover(&token).unwrap().title, "Taking over…");
    assert!(!live.fixture.core.take_pane_lead(live.session, &token));
}

#[test]
fn an_unowned_report_reattaches_without_the_claim() {
    let mut live = live();
    let token = uuid_string(live.left);
    let nonce = spawn_live(&mut live);
    assert!(report(&mut live, &token, &nonce, "unowned", 1));
    let replacements = live.core().take_pane_replacements();
    assert_eq!(replacements.len(), 1);
    assert!(
        !replacements[0]
            .env
            .iter()
            .any(|(key, _)| key == "NGTERM_LIVE_MANAGED_CLAIM")
    );
}

/// A lead mirror left in the window holding its session attaches again without the claim, under an attachment whose
/// reports the core reads in place of the one that went with the old holder, taking back the lead of the attach it ran.
#[test]
fn a_reseated_lead_mirror_attaches_again_under_a_fresh_attachment_without_the_claim() {
    let mut live = live();
    let token = uuid_string(live.left);
    let nonce = spawn_live(&mut live);
    assert!(report(&mut live, &token, &nonce, "leader", 1));
    let session = live.session;
    assert!(live.core().reseat_lead_mirror(session, &token, Some(&nonce)));
    let replacements = live.core().take_pane_replacements();
    assert_eq!(replacements.len(), 1);
    assert!(!claims(&replacements[0]));
    assert!(
        replacements[0]
            .env
            .iter()
            .any(|(key, value)| key == "NGTERM_LIVE_MANAGED_RECLAIM" && *value == nonce)
    );
    let pane = live.left;
    let fresh = live.core().live.leads.nonce(pane).unwrap().to_owned();
    assert_ne!(fresh, nonce);
    assert!(!report(&mut live, &token, &nonce, "follower", 2));
    assert!(report(&mut live, &token, &fresh, "follower", 2));
    assert!(live.core().pane_lead_cover(&token).is_some());
}

/// The fresh attach an unowned report started, which claims nothing: its nonce.
fn unowned_retry(live: &mut Live, token: &str, nonce: &str) -> String {
    assert!(report(live, token, nonce, "unowned", 1));
    assert_eq!(live.core().take_pane_replacements().len(), 1);
    let pane = Uuid::parse_str(token).unwrap();
    live.core().live.leads.nonce(pane).unwrap().to_owned()
}

fn claims(replacement: &crate::PaneReplacement) -> bool {
    replacement
        .env
        .iter()
        .any(|(key, value)| key == "NGTERM_LIVE_MANAGED_CLAIM" && value == "1")
}

/// Upstream's #1066: a reattach that claims nothing reads "Reconnecting…", not "Taking over…", and still offers the
/// takeover its key or click queues.
#[test]
fn a_reattach_without_the_claim_reads_reconnecting() {
    let mut live = live();
    let token = uuid_string(live.left);
    let nonce = spawn_live(&mut live);
    unowned_retry(&mut live, &token, &nonce);
    let cover = live.core().pane_lead_cover(&token).unwrap();
    assert_eq!(
        (cover.title, cover.offers_takeover, cover.asked),
        ("Reconnecting…", true, false)
    );
}

/// Upstream's #1071: `session lead` during a reattach that claims nothing answers ok and takes the lead on the first
/// report, where it used to leave the pane a follower.
#[test]
fn session_lead_during_a_reconnect_takes_the_lead_on_the_first_report() {
    let mut live = live();
    let token = uuid_string(live.left);
    let nonce = spawn_live(&mut live);
    let fresh = unowned_retry(&mut live, &token, &nonce);
    let sid = wire(live.session);
    assert!(live.fixture.session(SessionCmd::Lead, Some(&sid), Args::default()).ok);
    assert!(
        live.core().take_pane_replacements().is_empty(),
        "the attach under way stays"
    );
    assert!(report(&mut live, &token, &fresh, "follower", 1));
    let replacements = live.core().take_pane_replacements();
    assert_eq!(replacements.len(), 1);
    assert!(claims(&replacements[0]), "the first report takes the lead");
    assert_eq!(live.core().pane_lead_cover(&token).unwrap().title, "Taking over…");
}

/// Upstream's #1071 and #1095: a key or a click on a reconnecting cover queues the claim as `session lead` does, and
/// a takeover already on its way asks for nothing more.
#[test]
fn a_key_on_a_reconnecting_cover_queues_the_claim() {
    let mut live = live();
    let token = uuid_string(live.left);
    let nonce = spawn_live(&mut live);
    let fresh = unowned_retry(&mut live, &token, &nonce);
    assert!(live.fixture.core.take_pane_lead(live.session, &token));
    assert!(live.core().take_pane_replacements().is_empty());
    assert!(live.core().pane_lead_cover(&token).unwrap().asked);
    // the first report already leads: nothing more to ask
    assert!(report(&mut live, &token, &fresh, "leader", 1));
    assert!(live.core().take_pane_replacements().is_empty());
    assert_eq!(live.core().pane_lead_cover(&token), None);
    assert!(
        !live.fixture.core.take_pane_lead(live.session, &token),
        "an uncovered pane"
    );
    assert!(
        !live.fixture.core.retry_pane_reconnect(&token),
        "not waiting to reconnect"
    );
    assert!(!live.fixture.core.retry_pane_reconnect("not-a-pane"));
}

#[test]
fn a_key_on_a_reconnecting_cover_takes_over_a_follower_report() {
    let mut live = live();
    let token = uuid_string(live.left);
    let nonce = spawn_live(&mut live);
    let fresh = unowned_retry(&mut live, &token, &nonce);
    assert!(live.fixture.core.take_pane_lead(live.session, &token));
    assert!(report(&mut live, &token, &fresh, "follower", 1));
    let replacements = live.core().take_pane_replacements();
    assert!(replacements.len() == 1 && claims(&replacements[0]));
    let cover = live.core().pane_lead_cover(&token).unwrap();
    assert_eq!(
        (cover.title, cover.offers_takeover, cover.asked),
        ("Taking over…", false, true)
    );
    assert!(
        !live.fixture.core.take_pane_lead(live.session, &token),
        "a takeover on its way"
    );
}

/// Upstream's `remotePaneStopped` on a held exit: a `--wait` pane whose command ended holds its terminal, and with
/// its daemon gone its reads and cover fall back to that terminal.
#[test]
fn a_held_live_pane_reads_its_own_terminal_once_its_daemon_ended() {
    for role in ["leader", "follower"] {
        let mut live = live();
        let token = uuid_string(live.left);
        let nonce = spawn_live(&mut live);
        assert!(report(&mut live, &token, &nonce, role, 1));
        live.probe.set_lines(["held output"]);
        live.probe.set_cursor_column(Some(3));
        // the session server forgot the ended daemon: nothing answers by name
        let sid = wire(live.session);
        let text = |live: &mut Live| {
            live.fixture
                .session(SessionCmd::Text, Some(&sid), args(|a| a.all = Some(true)))
        };
        assert_reads_before_the_held_report(&mut live, &sid, role == "leader");
        assert!(live.fixture.core.pane_held(live.session, &token), "{role}");
        assert_eq!(result(&text(&mut live))["text"], json!("held output"), "{role}");
        assert_eq!(
            result(&cursor(&mut live, &sid))["cursor"],
            json!({"column": 3}),
            "{role}"
        );
        assert_eq!(live.core().pane_lead_cover(&token), None, "{role}");
        assert_eq!(live.core().pane_lead(&token), None, "{role}");
        // a second held report changes nothing
        assert!(!live.fixture.core.pane_held(live.session, &token), "{role}");
    }
}

/// A leader's failed daemon read keeps upstream's refusal while the daemon may still run (the listing fails, or
/// lists it with its leader): only a daemon that has ended hands the read to the pane's own terminal, and the
/// listing that asks has a short limit of its own.
#[test]
fn a_leader_whose_daemon_may_still_run_keeps_the_failed_read() {
    let mut live = live();
    let token = uuid_string(live.left);
    let nonce = spawn_live(&mut live);
    assert!(report(&mut live, &token, &nonce, "leader", 1));
    live.probe.set_lines(["held output"]);
    live.probe.set_cursor_column(Some(3));
    let name = daemon_name(live.left);
    live.host.set_record(&name, Some(1), Some(100), None);
    live.host.fail_screen(&name, "the session server is busy");
    let sid = wire(live.session);
    assert_reads_before_the_held_report(&mut live, &sid, false);
    live.host.fail_list("the session server is busy");
    live.host.set_record(&name, Some(1), None, None);
    assert_reads_before_the_held_report(&mut live, &sid, false);
    // the server lists an ended daemon with no leader until it forgets it
    live.host.heal_list();
    assert_reads_before_the_held_report(&mut live, &sid, true);
    let listings = live.host.bounded_listings();
    assert!(!listings.is_empty());
    assert!(listings.iter().all(|&timeout| timeout == DAEMON_END_PROBE_TIMEOUT));
}

fn cursor(live: &mut Live, sid: &str) -> Response {
    live.fixture.send(
        Command::Surface(ngterm_proto::command::SurfaceCmd::Cursor),
        Some(&format!("surface:{sid}:left")),
        Args::default(),
    )
}

/// The reads of a pane whose daemon gives no screen, before its held report lands: from its own terminal (a leader
/// whose daemon ended), or refused.
fn assert_reads_before_the_held_report(live: &mut Live, sid: &str, from_own_terminal: bool) {
    let all = live
        .fixture
        .session(SessionCmd::Text, Some(sid), args(|a| a.all = Some(true)));
    let lines = live
        .fixture
        .session(SessionCmd::Text, Some(sid), args(|a| a.lines = Some(1)));
    let cursor = cursor(live, sid);
    if from_own_terminal {
        assert_eq!(result(&all)["text"], json!("held output"));
        assert_eq!(result(&lines)["text"], json!("held output"));
        assert_eq!(result(&cursor)["cursor"], json!({"column": 3}));
    } else {
        assert_eq!(all, failure("failed to read surface buffer"));
        assert_eq!(lines, failure("failed to read surface buffer"));
        assert_eq!(cursor, failure("failed to read cursor position"));
    }
}

// MARK: - session.restart

/// Runs `dispatched` step by step, calling `between` before each pending step.
#[track_caller]
pub(super) fn drive(
    core: &mut Core,
    mut dispatched: Dispatched,
    mut between: impl FnMut(&mut Core, usize),
) -> Response {
    let mut step = 0;
    let mut polls = Polls::new("the command never settled");
    loop {
        match dispatched {
            Dispatched::Done(response) => return response,
            Dispatched::Pending { resume, .. } => {
                between(core, step);
                polls.again();
                step += 1;
                dispatched = resume(core);
            }
        }
    }
}

#[test]
fn a_restart_ends_the_old_shell_and_rebuilds_the_pane_on_its_daemon() {
    let mut live = live();
    let token = uuid_string(live.left);
    let daemon = daemon_name(live.left);
    live.host.set_record(&daemon, Some(1), Some(100), None);
    let job = ProcessRecord {
        pid: 101,
        started: 7,
        group: 101,
        foreground: 101,
    };
    live.host.set_job(100, vec![job]);
    let request = Request {
        cmd: Command::Session(SessionCmd::Restart),
        target: Some(wire(live.session)),
        args: Some(args(|a| {
            (a.pane, a.command) = (Some("left".to_owned()), Some("cat".to_owned()));
        })),
    };
    let dispatched = live.core().begin(&request);
    let host = Arc::clone(&live.host);
    let session = live.session;
    let response = drive(live.core(), dispatched, |core, step| {
        // the old program ignores the hangup until its grace ends and it is killed; the new shell shows up after the
        // rebuild
        if step == 0 {
            assert!(core.live.claimed_exits.contains(&token));
            assert!(!core.pane_exited(session, &token), "the dying client closed the pane");
        }
        if let Some(replacement) = core.take_pane_replacements().first() {
            // upstream's `testARestartCommandStillReturnsToTheLoginShell`: the line hands the pane back to a login
            // shell, unlike a pane's own creation command
            let argv = &replacement.attach.as_ref().unwrap().argv;
            assert!(
                argv[2].contains("cat") && argv[2].contains("'builtin' 'exec'"),
                "{argv:?}"
            );
            assert!(argv[2].contains(" -il"), "{argv:?}");
            host.set_record(&daemon, Some(1), Some(200), None);
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    });
    assert_eq!(
        result(&response),
        json!({
            "id": wire(live.session),
            "text": "restarted left pane: shell 100 -> 200",
            "pane": "left",
            "restart": {"paneID": token, "oldPid": 100, "newPid": 200}
        })
    );
    assert_eq!(live.kills(), [(daemon_name(live.left), true)]);
    assert_eq!(live.host.ended(), [job]);
    assert!(live.core().live.claimed_exits.is_empty());
}

/// Upstream's held restart (`ServerActionsRestartTests`): on `ngterm-headless` a restart sent with the attach intent
/// holds the new program, announces the new shell at once so a viewer can attach and let it run, and confirms only
/// once the program ran.
#[test]
fn a_held_restart_confirms_only_once_its_program_ran() {
    let mut live = live();
    live.core().set_presenter_only();
    let daemon = daemon_name(live.left);
    live.host.set_record(&daemon, Some(1), Some(100), None);
    let request = Request {
        cmd: Command::Session(SessionCmd::Restart),
        target: Some(wire(live.session)),
        args: Some(args(|a| {
            (a.pane, a.command) = (Some("left".to_owned()), Some("cat".to_owned()));
            a.attach_pending = Some(true);
        })),
    };
    let dispatched = live.core().begin(&request);
    let host = Arc::clone(&live.host);
    let table = |argv: &[&str]| {
        let table = FakeProcessTable::default();
        table.insert(
            ProcessStat {
                pid: 200,
                ppid: 1,
                pgrp: 200,
                session: 200,
            },
            Some(argv),
        );
        Box::new(table)
    };
    let (mut held_steps, mut ran) = (0, false);
    let response = drive(live.core(), dispatched, |core, _| {
        if let Some(replacement) = core.take_pane_replacements().first() {
            assert!(replacement.attach.as_ref().unwrap().hold, "the new program is not held");
            host.set_record(&daemon, Some(1), Some(200), None);
            core.set_process_table(table(&["/opt/ngterm-session", "held", "--", "/bin/zsh"]), None);
        } else if listed(core, &daemon) == Some(200) && !ran {
            held_steps += 1;
            if held_steps == 3 {
                core.set_process_table(table(&["/bin/zsh", "-il"]), None);
                ran = true;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    });
    assert!(ran, "confirmed while the program was held: {response:?}");
    assert_eq!(result(&response)["restart"]["newPid"], json!(200));
}

/// Upstream's `watch` keeps a held restart's wait while its session is parked in undo and confirms it there.
#[test]
fn a_held_restart_whose_session_is_parked_in_undo_still_confirms() {
    let mut live = live();
    live.core().set_presenter_only();
    let daemon = daemon_name(live.left);
    let session = live.session;
    live.host.set_record(&daemon, Some(1), Some(100), None);
    let request = Request {
        cmd: Command::Session(SessionCmd::Restart),
        target: Some(wire(session)),
        args: Some(args(|a| {
            (a.pane, a.command) = (Some("left".to_owned()), Some("cat".to_owned()));
            a.attach_pending = Some(true);
        })),
    };
    let dispatched = live.core().begin(&request);
    let host = Arc::clone(&live.host);
    let table = |argv: &[&str]| {
        let table = FakeProcessTable::default();
        table.insert(
            ProcessStat {
                pid: 200,
                ppid: 1,
                pgrp: 200,
                session: 200,
            },
            Some(argv),
        );
        Box::new(table)
    };
    let (mut held_steps, mut parked) = (0, false);
    let response = drive(live.core(), dispatched, |core, _| {
        if !core.take_pane_replacements().is_empty() {
            host.set_record(&daemon, Some(1), Some(200), None);
            core.set_process_table(table(&["/opt/ngterm-session", "held", "--", "/bin/zsh"]), None);
        } else if listed(core, &daemon) == Some(200) {
            held_steps += 1;
            if held_steps == 1 {
                let store = core.library_mut().store_for_session_mut(session).unwrap();
                parked = store.soft_close_session(session);
            } else if held_steps == 3 {
                core.set_process_table(table(&["/bin/zsh", "-il"]), None);
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    });
    assert!(parked);
    assert_eq!(result(&response)["restart"]["newPid"], json!(200), "{response:?}");
}

/// Upstream's `aHeldReplacementIsAnnouncedAtOnceAndConfirmedOnlyOnceItRuns`, the failing side: a held program that
/// ends before it ran fails the restart with upstream's string for a replacement it could not verify.
#[test]
fn a_held_restart_whose_program_never_ran_is_not_verified() {
    let mut live = live();
    live.core().set_presenter_only();
    let daemon = daemon_name(live.left);
    live.host.set_record(&daemon, Some(1), Some(100), None);
    let request = Request {
        cmd: Command::Session(SessionCmd::Restart),
        target: Some(wire(live.session)),
        args: Some(args(|a| {
            (a.pane, a.command) = (Some("left".to_owned()), Some("cat".to_owned()));
            a.attach_pending = Some(true);
        })),
    };
    let dispatched = live.core().begin(&request);
    let host = Arc::clone(&live.host);
    let mut held_seen = false;
    let response = drive(live.core(), dispatched, |core, _| {
        if !core.take_pane_replacements().is_empty() {
            host.set_record(&daemon, Some(1), Some(200), None);
            let table = FakeProcessTable::default();
            table.insert(
                ProcessStat {
                    pid: 200,
                    ppid: 1,
                    pgrp: 200,
                    session: 200,
                },
                Some(&["/opt/ngterm-session", "held", "--", "cat"]),
            );
            core.set_process_table(Box::new(table), None);
        } else if listed(core, &daemon) == Some(200) && !held_seen {
            held_seen = true;
            host.set_record(&daemon, Some(1), Some(300), None);
            core.set_process_table(Box::new(FakeProcessTable::default()), None);
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    });
    assert!(held_seen, "{response:?}");
    assert_eq!(response.error.as_deref(), Some(UNVERIFIED));
}

/// Upstream's reply for a replacement not seen running in time (`b374388f`).
pub(super) const UNVERIFIED: &str =
    "the old shell ended (pid 100) and the replacement was requested but could not be verified in time";

fn listed(core: &Core, daemon: &str) -> Option<i32> {
    core.live
        .host()?
        .list()
        .ok()?
        .into_iter()
        .find(|record| record.name == daemon)?
        .leader_pid
}

/// The restart kills the daemon each viewer is attached to, so the viewer's attach ends on its exit prompt; the
/// restart's new shell is published as a respawn, which attaches the viewer again.
#[test]
fn a_restart_publishes_the_new_shell_as_a_respawn_to_the_viewers() {
    use super::remote::{OLDER_KINDS, subscribe_listing};

    let mut live = live();
    let daemon = daemon_name(live.left);
    live.host.set_record(&daemon, Some(1), Some(100), None);
    let session = live.session;
    let (_, viewer) = subscribe_listing(live.core(), session, "mirror", &OLDER_KINDS);
    let epoch = viewer.last("snapshot").unwrap()["snapshot"]["respawns"]["epoch"].clone();
    let request = Request {
        cmd: Command::Session(SessionCmd::Restart),
        target: Some(wire(session)),
        args: Some(args(|a| {
            (a.pane, a.command) = (Some("left".to_owned()), Some("cat".to_owned()));
        })),
    };
    let dispatched = live.core().begin(&request);
    let host = Arc::clone(&live.host);
    let response = drive(live.core(), dispatched, |core, _| {
        if !core.take_pane_replacements().is_empty() {
            host.set_record(&daemon, Some(1), Some(200), None);
        }
    });
    assert_eq!(result(&response)["restart"]["newPid"], 200);
    live.core().commit();

    let frames = viewer.frames("pane.respawn");
    assert_eq!(frames.len(), 1, "{:?}", viewer.kinds());
    assert_eq!(
        frames[0]["respawn"],
        json!({"epoch": epoch, "generations": {&daemon: 1}})
    );
    let (_, later) = subscribe_listing(live.core(), session, "mirror", &OLDER_KINDS);
    assert_eq!(
        later.last("snapshot").unwrap()["snapshot"]["respawns"]["generations"],
        json!({daemon: 1}),
        "a viewer that connects after the restart learns of it from its snapshot"
    );
}

/// A host whose kill waits for the test to release it, as a real HUP handler can wait for the app's control reply.
struct BlockedKillHost {
    inner: Arc<FakeSessionHost>,
    entered: mpsc::SyncSender<()>,
    release: Mutex<mpsc::Receiver<()>>,
}

impl SessionHost for BlockedKillHost {
    fn is_available(&self) -> bool {
        self.inner.is_available()
    }

    fn list(&self) -> Result<Vec<LiveSessionRecord>, HostError> {
        self.inner.list()
    }

    fn kill(&self, name: &str, force: bool) -> KillOutcome {
        self.entered.send(()).unwrap();
        polls::recv(&self.release.lock().unwrap(), "the test never released the kill");
        self.inner.kill(name, force)
    }

    fn screen(&self, name: &str, all: bool) -> Result<LiveScreen, HostError> {
        self.inner.screen(name, all)
    }

    fn type_input(&self, name: &str, bytes: &[u8]) -> Result<(), HostError> {
        self.inner.type_input(name, bytes)
    }

    fn list_within(&self, _timeout: std::time::Duration) -> Result<Vec<LiveSessionRecord>, HostError> {
        self.list()
    }

    fn kill_batch(&self, names: &[String]) -> bool {
        ngterm_host::fakes::kill_each(self, names)
    }

    fn foreground_job(&self, shell: i32) -> Option<Vec<ProcessRecord>> {
        self.inner.foreground_job(shell)
    }

    fn job_running(&self, job: &[ProcessRecord]) -> bool {
        self.inner.job_running(job)
    }

    fn end_job(&self, job: &[ProcessRecord]) {
        self.inner.end_job(job);
    }
}

pub(super) fn block_kills(live: &mut Live) -> (mpsc::Receiver<()>, mpsc::SyncSender<()>) {
    let (entered, wait) = mpsc::sync_channel(1);
    let (release, released) = mpsc::sync_channel(1);
    let blocked = Arc::new(BlockedKillHost {
        inner: Arc::clone(&live.host),
        entered,
        release: Mutex::new(released),
    });
    install(
        &mut live.fixture.core,
        &blocked,
        live.resources.path(),
        RestoreMode::Live,
    );
    (wait, release)
}

/// The restart's wait in the tests of a session server that stalls: below the client's own 3 s call timeout.
const SHORT_WAIT: std::time::Duration = std::time::Duration::from_secs(1);

/// How far into the restart's wait the other requests come: their listings have at most the rest of the wait.
const INTO_THE_WAIT: std::time::Duration = std::time::Duration::from_millis(100);

/// The listings of other callers on the main loop (Reset Live Sessions) and the restart's own later ones take no longer
/// than the reply has left, so a stalled server cannot hold the reply past its wait while the pane's own attach, which
/// waits on that server too, gives up.
#[test]
fn main_loop_listings_during_a_restart_s_wait_take_no_longer_than_the_reply_has_left() {
    let mut live = live();
    live.core().save_restore_mode(RestoreMode::Live);
    live.core().live.restart_waits = crate::commands::restart_follow::RestartWaits {
        shell: SHORT_WAIT,
        follow: SHORT_WAIT,
        ..Default::default()
    };
    live.core().live.clock.hold();
    let dispatched = begin_restart(&mut live);
    let host = Arc::clone(&live.host);
    let mut before = None;
    let response = drive(live.core(), dispatched, |core, _| {
        let launched = !core.take_pane_replacements().is_empty();
        if launched || before.is_some() {
            core.live.clock.advance(INTO_THE_WAIT);
        }
        if launched {
            let bounded = host.bounded_listings().len();
            before = Some(bounded);
            let _ = core.prepare_live_reset();
            assert!(
                host.bounded_listings().len() > bounded,
                "the reset made no bounded listing"
            );
        }
    });
    assert_eq!(response.error.as_deref(), Some(UNVERIFIED));
    let listings = host
        .bounded_listings()
        .split_off(before.expect("the restart launched no replacement"));
    let left = SHORT_WAIT.saturating_sub(INTO_THE_WAIT);
    assert!(
        listings.iter().all(|timeout| *timeout <= left),
        "a main-loop listing could outlast the {left:?} left of the reply's wait: {listings:?}"
    );
}

/// A held restart of the left pane on `cat`, which waits for its new shell to run the program.
fn begin_held_restart(live: &mut Live) -> Dispatched {
    live.core().set_presenter_only();
    live.host.set_record(&daemon_name(live.left), Some(1), Some(100), None);
    let request = Request {
        cmd: Command::Session(SessionCmd::Restart),
        target: Some(wire(live.session)),
        args: Some(args(|a| {
            (a.pane, a.command) = (Some("left".to_owned()), Some("cat".to_owned()));
            a.attach_pending = Some(true);
        })),
    };
    live.core().begin(&request)
}

/// The daemon now leads with the new shell 200, which waits in its hold.
fn hold_new_shell(core: &mut Core, host: &FakeSessionHost, daemon: &str) {
    host.set_record(daemon, Some(1), Some(200), None);
    let table = FakeProcessTable::default();
    table.insert(
        ProcessStat {
            pid: 200,
            ppid: 1,
            pgrp: 200,
            session: 200,
        },
        Some(&["/opt/ngterm-session", "held", "--", "cat"]),
    );
    core.set_process_table(Box::new(table), None);
}

/// A listing that fails while a held restart still has time (another restart's reply due, a stalled server) does not
/// end it unverified: its shell ran, and the next listing shows that.
#[test]
fn a_held_restart_whose_listing_fails_once_confirms_its_shell_on_the_next() {
    let mut live = live();
    let dispatched = begin_held_restart(&mut live);
    let (host, daemon) = (Arc::clone(&live.host), daemon_name(live.left));
    let mut launched = false;
    let mut failed = false;
    let response = drive(live.core(), dispatched, |core, _| {
        if !core.take_pane_replacements().is_empty() {
            launched = true;
            hold_new_shell(core, &host, &daemon);
        } else if launched && !failed {
            failed = true;
            core.set_process_table(Box::new(FakeProcessTable::default()), None);
            host.fail_list("the server did not answer");
        } else if failed {
            host.heal_list();
        }
    });
    assert_eq!(result(&response)["restart"]["newPid"], json!(200), "{response:?}");
}

#[test]
fn a_restart_serves_shutdown_mail_while_the_session_host_kill_is_waiting() {
    use ngterm_proto::command::MsgCmd;
    let mut live = live();
    let (wait, release) = block_kills(&mut live);
    let pane = live.left;
    let token = wire(pane);
    let session = live.session;
    let address = format!("{}:{token}", wire(session));
    let nonce = spawn_live(&mut live);
    assert!(report(&mut live, &token, &nonce, "leader", 1));
    let dispatched = begin_restart(&mut live);
    polls::recv(&wait, "the kill never started");
    assert!(live.core().live.claimed_exits.contains(&token));
    assert!(
        !live.core().pane_exited(session, &token),
        "the dying attachment closed the pane"
    );
    assert!(!report(&mut live, &token, &nonce, "unowned", 2));
    assert!(live.core().take_pane_replacements().is_empty());
    let response = live.fixture.send(
        Command::Msg(MsgCmd::Send),
        None,
        args(|a| {
            a.body = Some("sent while the old program ends".to_owned());
            a.recipients = Some(vec![address.clone()]);
        }),
    );
    assert_eq!(result(&response)["delivered"], json!([address]));
    assert_eq!(live.core().library.messages.pending(pane), 1);
    release.send(()).unwrap();
    let host = Arc::clone(&live.host);
    let daemon = daemon_name(live.left);
    let response = drive(live.core(), dispatched, |core, _| {
        if !core.take_pane_replacements().is_empty() {
            assert_eq!(core.library.messages.pending(pane), 0);
            host.set_record(&daemon, Some(1), Some(200), None);
        }
    });
    assert!(response.ok, "{response:?}");
    assert_eq!(live.core().library.messages.pending(pane), 0);
    assert!(live.core().live.claimed_exits.is_empty());
    assert!(live.core().live.pending_kill_exits.is_empty());
}

#[test]
fn overlapping_restarts_wait_for_the_previous_kill_and_replacement() {
    let mut live = live();
    live.core().live.clock.hold();
    let (wait, release) = block_kills(&mut live);
    let token = wire(live.left);
    let nonce = spawn_live(&mut live);
    assert!(report(&mut live, &token, &nonce, "leader", 1));
    let first = begin_restart(&mut live);
    polls::recv(&wait, "the kill never started");
    let request = Request {
        cmd: Command::Session(SessionCmd::Restart),
        target: Some(wire(live.session)),
        args: Some(args(|a| {
            (a.pane, a.command) = (Some("left".to_owned()), Some("cat".to_owned()));
        })),
    };
    let second = live.core().begin(&request);
    let second = resume_restart(live.core(), second);
    assert_restart_waiting(&mut live, &wait, &token, &nonce);
    release.send(()).unwrap();
    let first = install_restart_as(&mut live, first, 200);
    assert!(!live.core().live.claimed_exits.contains(&token));
    // A installed its replacement, but has not polled for its new shell yet. B must still wait here.
    let second = resume_restart(live.core(), second);
    assert!(matches!(wait.try_recv(), Err(mpsc::TryRecvError::Empty)));
    let first = drive(live.core(), first, |_, _| {});
    assert_eq!(result(&first)["restart"]["oldPid"], 100);
    assert_eq!(result(&first)["restart"]["newPid"], 200);
    let second = resume_restart(live.core(), second);
    polls::recv(&wait, "the kill never started");
    assert!(live.core().live.claimed_exits.contains(&token));
    let session = live.session;
    assert!(!live.core().pane_exited(session, &token));
    assert!(live.fixture.store().session(session).is_some());
    release.send(()).unwrap();
    let second = finish_restart_as(&mut live, second, 300);
    assert_eq!(result(&second)["restart"]["oldPid"], 200);
    assert_eq!(result(&second)["restart"]["newPid"], 300);
    assert_eq!(
        live.kills(),
        [(daemon_name(live.left), true), (daemon_name(live.left), true)]
    );
    assert_restart_idle(live.core());
    let identity = live.left;
    assert!(live.core().live.leads.snapshot(identity).is_some());
}

fn assert_restart_waiting(live: &mut Live, wait: &mpsc::Receiver<()>, token: &str, nonce: &str) {
    assert!(
        matches!(wait.try_recv(), Err(mpsc::TryRecvError::Empty)),
        "a second kill started"
    );
    assert!(live.core().live.claimed_exits.contains(token));
    assert!(!report(live, token, nonce, "unowned", 2));
    assert!(live.core().take_pane_replacements().is_empty());
}

fn resume_restart(core: &mut Core, dispatched: Dispatched) -> Dispatched {
    let Dispatched::Pending { resume, .. } = dispatched else {
        panic!("restart was not pending")
    };
    resume(core)
}

fn assert_restart_idle(core: &Core) {
    assert!(core.live.claimed_exits.is_empty());
    assert!(core.live.pending_kill_exits.is_empty());
    assert!(core.live.restarting.lock().unwrap().is_empty());
}

/// Stop just after the frontend installs a replacement, before the restart's first new-shell observation.
fn install_restart_as(live: &mut Live, mut dispatched: Dispatched, leader: i32) -> Dispatched {
    let mut polls = Polls::new("restart did not rebuild");
    loop {
        let Dispatched::Pending { resume, .. } = dispatched else {
            panic!("restart ended before rebuilding")
        };
        dispatched = resume(live.core());
        let replacements = live.core().take_pane_replacements();
        if let Some(replacement) = replacements.first() {
            assert_eq!(replacements.len(), 1);
            live.core().pane_replaced(replacement);
            live.host
                .set_record(&daemon_name(live.left), Some(1), Some(leader), None);
            return dispatched;
        }
        polls.again();
    }
}

#[test]
fn a_dropped_restart_poll_releases_the_pane_for_another_restart() {
    let mut live = live();
    let first = begin_restart(&mut live);
    let first = install_restart_as(&mut live, first, 200);
    drop(first);
    assert!(live.core().live.restarting.lock().unwrap().is_empty());
    let request = Request {
        cmd: Command::Session(SessionCmd::Restart),
        target: Some(wire(live.session)),
        args: Some(args(|a| {
            (a.pane, a.command) = (Some("left".to_owned()), Some("cat".to_owned()));
        })),
    };
    let second = live.core().begin(&request);
    let response = finish_restart_as(&mut live, second, 300);
    assert_eq!(result(&response)["restart"]["oldPid"], 200);
    assert_eq!(result(&response)["restart"]["newPid"], 300);
    assert!(live.core().live.restarting.lock().unwrap().is_empty());
}

/// A host that misbehaves in one way a real process table or kill worker can.
#[derive(Clone, Copy, Default)]
struct Quirks {
    /// The process table cannot be read.
    unreadable_table: bool,
    /// The kill worker dies before it answers.
    dying_kill: bool,
    /// How many kills the old program outlives, which ignores its hangup too.
    kills_missed: usize,
    /// How long the main loop stands still after each kill that the old program outlives.
    stall: std::time::Duration,
}

struct QuirkyHost {
    inner: Arc<FakeSessionHost>,
    quirks: Quirks,
    kills_sent: std::sync::atomic::AtomicUsize,
}

impl SessionHost for QuirkyHost {
    fn is_available(&self) -> bool {
        self.inner.is_available()
    }

    fn list(&self) -> Result<Vec<LiveSessionRecord>, HostError> {
        self.inner.list()
    }

    fn kill(&self, name: &str, force: bool) -> KillOutcome {
        assert!(!self.quirks.dying_kill, "the kill worker dies");
        self.inner.kill(name, force)
    }

    fn screen(&self, name: &str, all: bool) -> Result<LiveScreen, HostError> {
        self.inner.screen(name, all)
    }

    fn type_input(&self, name: &str, bytes: &[u8]) -> Result<(), HostError> {
        self.inner.type_input(name, bytes)
    }

    fn foreground_job(&self, shell: i32) -> Option<Vec<ProcessRecord>> {
        if self.quirks.unreadable_table {
            return None;
        }
        self.inner.foreground_job(shell)
    }

    fn job_running(&self, job: &[ProcessRecord]) -> bool {
        self.inner.job_running(job)
    }

    fn end_job(&self, job: &[ProcessRecord]) {
        let sent = self.kills_sent.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if sent >= self.quirks.kills_missed {
            self.inner.end_job(job);
        } else {
            std::thread::sleep(self.quirks.stall);
        }
    }

    fn list_within(&self, _timeout: std::time::Duration) -> Result<Vec<LiveSessionRecord>, HostError> {
        self.list()
    }

    fn kill_batch(&self, names: &[String]) -> bool {
        ngterm_host::fakes::kill_each(self, names)
    }
}

/// [`live`] whose session host has `quirks`, the old shell listed as pid 100.
fn quirky_live(quirks: Quirks) -> Live {
    let mut live = live();
    let host = Arc::new(QuirkyHost {
        inner: Arc::clone(&live.host),
        quirks,
        kills_sent: std::sync::atomic::AtomicUsize::new(0),
    });
    install(&mut live.fixture.core, &host, live.resources.path(), RestoreMode::Live);
    live.host.set_record(&daemon_name(live.left), Some(1), Some(100), None);
    live
}

/// [`live`] whose session host cannot read the process table.
pub(super) fn live_with_unreadable_table() -> Live {
    quirky_live(Quirks {
        unreadable_table: true,
        ..Quirks::default()
    })
}

const SHORT_KILL: std::time::Duration = std::time::Duration::from_millis(500);

fn shorten_kill_wait(live: &mut Live) {
    live.core().live.restart_waits.kill = SHORT_KILL;
}

/// Runs a restart of the main pane with `exit` to its answer, `between` before each pending step.
fn run_restart(live: &mut Live, between: impl FnMut(&mut Core, usize)) -> Response {
    let request = Request {
        cmd: Command::Session(SessionCmd::Restart),
        target: Some(wire(live.session)),
        args: Some(args(|a| {
            (a.pane, a.command) = (Some("left".to_owned()), Some("exit".to_owned()));
        })),
    };
    let dispatched = live.core().begin(&request);
    drive(live.core(), dispatched, between)
}

/// Upstream's restart refuses a pane whose live wrap cannot be built before it touches anything.
#[test]
fn a_restart_without_a_usable_wrap_is_refused_before_anything_ends() {
    let mut live = live();
    live.host.set_record(&daemon_name(live.left), Some(1), Some(100), None);
    std::fs::remove_file(live.resources.path().join("shell-integration/zsh/.zshenv")).unwrap();
    let response = run_restart(&mut live, |_, _| {});
    assert_eq!(response, failure("live sessions are unavailable for this pane"));
    assert!(live.kills().is_empty());
}

/// A pane that moved while the restart waited for its old shell is left alone.
#[test]
fn a_pane_that_moved_before_its_old_shell_showed_up_is_not_restarted() {
    let mut live = live();
    live.core().live.clock.hold();
    live.split();
    let daemon = daemon_name(live.left);
    let host = Arc::clone(&live.host);
    let session = live.session;
    let response = run_restart(&mut live, |core, step| {
        if step == 0 {
            let swapped = core.dispatch(&Request {
                cmd: Command::Session(SessionCmd::Swap),
                target: Some(wire(session)),
                args: None,
            });
            assert!(swapped.ok, "{swapped:?}");
            host.set_record(&daemon, Some(1), Some(100), None);
        }
    });
    assert_eq!(
        response,
        failure("the pane changed before the restart; nothing was started")
    );
    assert!(live.kills().is_empty());
    assert!(live.core().live.restarting.lock().unwrap().is_empty());
}

/// Without the process table the old program could not be awaited, so nothing is ended.
#[test]
fn a_restart_that_cannot_read_the_process_table_ends_nothing() {
    let mut live = live_with_unreadable_table();
    let response = run_restart(&mut live, |_, _| {});
    assert_eq!(
        response,
        failure("the process table cannot be read, so the old program could not be tracked; nothing was changed")
    );
    assert!(live.kills().is_empty());
    assert_restart_idle(live.core());
}

/// A kill worker that dies without an answer is a failed kill: the claim is released and nothing starts.
#[test]
fn a_kill_worker_that_dies_fails_the_restart_and_releases_the_pane() {
    let mut live = quirky_live(Quirks {
        dying_kill: true,
        ..Quirks::default()
    });
    let response = run_restart(&mut live, |_, _| {});
    assert_eq!(
        response,
        failure("could not end the pane's shell: the session host kill worker ended; nothing was started")
    );
    assert!(live.core().take_pane_replacements().is_empty());
    assert_restart_idle(live.core());
}

/// An old program that survives its hangup and its kill leaves a pane with no shell, which the restart closes.
#[test]
fn an_old_program_that_will_not_die_closes_the_pane() {
    let mut live = quirky_live(Quirks {
        kills_missed: usize::MAX,
        ..Quirks::default()
    });
    shorten_kill_wait(&mut live);
    let job = ProcessRecord {
        pid: 101,
        started: 7,
        group: 101,
        foreground: 101,
    };
    live.host.set_job(100, vec![job]);
    let response = run_restart(&mut live, |_, _| {
        std::thread::sleep(std::time::Duration::from_millis(20));
    });
    assert_eq!(
        response,
        failure(
            "the old shell ended (pid 100) but its program is still running; nothing was started and the pane was \
             closed"
        )
    );
    assert!(live.core().take_pane_replacements().is_empty());
    assert_restart_idle(live.core());
    let session = live.session;
    assert!(
        live.fixture.store().session(session).is_none(),
        "the pane's session closed"
    );
}

/// The old program can start a process between the read of the table and the kill, so the kill is sent again, also when
/// the main loop stood still for the full grace of the first one.
#[test]
fn a_restart_kills_again_what_its_first_kill_missed() {
    let mut live = quirky_live(Quirks {
        kills_missed: 1,
        stall: SHORT_KILL,
        ..Quirks::default()
    });
    shorten_kill_wait(&mut live);
    let job = ProcessRecord {
        pid: 101,
        started: 7,
        group: 101,
        foreground: 101,
    };
    live.host.set_job(100, vec![job]);
    let host = Arc::clone(&live.host);
    let daemon = daemon_name(live.left);
    let response = run_restart(&mut live, |core, _| {
        if !core.take_pane_replacements().is_empty() {
            host.set_record(&daemon, Some(1), Some(200), None);
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    });
    assert_eq!(result(&response)["restart"]["newPid"], 200);
    assert_eq!(live.host.ended(), [job]);
}

/// The kernel frees the memory of a killed program before the program is gone, which can take longer than the 0.5 s
/// that upstream waits.
#[test]
fn a_restart_waits_for_a_killed_program_that_ends_slowly() {
    let mut live = quirky_live(Quirks {
        kills_missed: usize::MAX,
        ..Quirks::default()
    });
    let job = ProcessRecord {
        pid: 101,
        started: 7,
        group: 101,
        foreground: 101,
    };
    live.host.set_job(100, vec![job]);
    let host = Arc::clone(&live.host);
    let daemon = daemon_name(live.left);
    live.core().live.clock.hold();
    let begun = live.core().live.clock.now();
    let response = run_restart(&mut live, |core, _| {
        if !host.kills().is_empty() {
            core.live.clock.advance(std::time::Duration::from_millis(100));
        }
        // the hangup grace of 1 s, then 1.5 s for the end
        if core.live.clock.now() > begun + std::time::Duration::from_millis(2500) {
            host.finish_job_process(101);
        }
        if !core.take_pane_replacements().is_empty() {
            assert!(
                !host.job_running(&[job]),
                "the new shell started beside the old program"
            );
            host.set_record(&daemon, Some(1), Some(200), None);
        }
    });
    assert_eq!(result(&response)["restart"]["newPid"], 200);
}

/// A wrap that breaks while the old program ends leaves the pane unbuildable: it is closed rather than left dead.
#[test]
fn a_pane_that_cannot_be_rebuilt_after_the_kill_is_closed() {
    let mut live = live();
    // the kill is held until the wrap breaks, so the rebuild always runs after it whichever thread is faster
    let (wait, release) = block_kills(&mut live);
    let dispatched = begin_restart(&mut live);
    polls::recv(&wait, "the kill never started");
    std::fs::remove_file(live.resources.path().join("shell-integration/zsh/.zshenv")).unwrap();
    release.send(()).unwrap();
    let response = drive(live.core(), dispatched, |_, _| {});
    assert_eq!(
        response,
        failure("the old shell ended (pid 100) and the pane could not be rebuilt; it was closed")
    );
    assert_eq!(live.kills(), [(daemon_name(live.left), true)]);
    assert!(live.core().take_pane_replacements().is_empty());
    let session = live.session;
    assert!(
        live.fixture.store().session(session).is_none(),
        "the pane's session closed"
    );
}

/// The frontend installs each replacement and its new leader, while pending worker results arrive independently.
pub(super) fn finish_restart_as(live: &mut Live, dispatched: Dispatched, leader: i32) -> Response {
    let host = Arc::clone(&live.host);
    let daemon = daemon_name(live.left);
    drive(live.core(), dispatched, |core, _| {
        if !core.take_pane_replacements().is_empty() {
            host.set_record(&daemon, Some(1), Some(leader), None);
        }
    })
}

#[test]
fn a_pane_soft_closed_while_the_restart_kill_waits_is_not_rebuilt_or_undoable() {
    let mut live = live();
    let (wait, release) = block_kills(&mut live);
    let session = live.session;
    let dispatched = begin_restart(&mut live);
    polls::recv(&wait, "the kill never started");
    assert!(live.fixture.store_mut().unwrap().soft_close_session(session));
    release.send(()).unwrap();
    let response = drive(live.core(), dispatched, |_, _| {});
    assert_eq!(
        response,
        failure("the old shell ended (pid 100) and the pane changed during the restart; nothing was started")
    );
    assert!(live.fixture.store().pending_close_session(session).is_none());
    assert!(live.core().live.claimed_exits.is_empty());
    assert!(live.core().take_pane_replacements().is_empty());
}

#[test]
fn an_exit_observed_during_a_failed_restart_kill_is_processed_after_the_failure() {
    for outcome in [KillOutcome::StaleSocket, KillOutcome::Failed("busy".to_owned())] {
        let mut live = live();
        let (wait, release) = block_kills(&mut live);
        let session = live.session;
        let token = wire(live.left);
        live.host.set_kill_outcome(&daemon_name(live.left), Some(outcome));
        let dispatched = begin_restart(&mut live);
        polls::recv(&wait, "the kill never started");
        let exited_at = std::time::Instant::now();
        assert!(!live.core().pane_exited_at(session, &token, exited_at));
        assert_eq!(live.core().live.pending_kill_exits[&token], Some((session, exited_at)));
        assert!(live.fixture.store().session(session).is_some());
        release.send(()).unwrap();
        let response = drive(live.core(), dispatched, |_, _| {});
        assert!(!response.ok, "{response:?}");
        assert!(
            live.fixture.store().session(session).is_none(),
            "the recorded exit left a dead pane"
        );
        assert!(live.core().live.claimed_exits.is_empty());
        assert!(live.core().live.pending_kill_exits.is_empty());
        assert!(live.core().take_pane_replacements().is_empty());
    }
}

#[test]
fn a_failed_restart_kill_replays_a_swapped_panes_exit_at_its_current_location() {
    for outcome in [KillOutcome::StaleSocket, KillOutcome::Failed("busy".to_owned())] {
        let mut live = live();
        let survivor = live.split();
        let (wait, release) = block_kills(&mut live);
        let session = live.session;
        let token = wire(live.left);
        live.host.set_kill_outcome(&daemon_name(live.left), Some(outcome));
        let dispatched = begin_restart(&mut live);
        polls::recv(&wait, "the kill never started");
        assert!(!live.core().pane_exited(session, &token));
        assert!(
            live.fixture
                .session(SessionCmd::Swap, Some(&wire(session)), Args::default())
                .ok
        );
        release.send(()).unwrap();
        assert!(!drive(live.core(), dispatched, |_, _| {}).ok);
        let found = live.fixture.store().session(session).unwrap();
        assert_eq!(found.pane_identity, survivor);
        assert!(!found.split.exists);
        assert!(live.core().live.claimed_exits.is_empty());
        assert!(live.core().live.pending_kill_exits.is_empty());
    }
}

#[test]
fn a_failed_restart_kill_restores_the_lead_after_a_swap_or_soft_close() {
    for soft_close in [false, true] {
        let mut live = live();
        live.split();
        let (wait, release) = block_kills(&mut live);
        let session = live.session;
        let token = wire(live.left);
        let nonce = spawn_live(&mut live);
        assert!(report(&mut live, &token, &nonce, "leader", 1));
        live.host
            .set_kill_outcome(&daemon_name(live.left), Some(KillOutcome::StaleSocket));
        let dispatched = begin_restart(&mut live);
        polls::recv(&wait, "the kill never started");
        if soft_close {
            assert!(live.fixture.store_mut().unwrap().soft_close_session(session));
            assert!(!live.core().pane_exited(session, &token));
        } else {
            assert!(
                live.fixture
                    .session(SessionCmd::Swap, Some(&wire(session)), Args::default())
                    .ok
            );
        }
        release.send(()).unwrap();
        assert!(!drive(live.core(), dispatched, |_, _| {}).ok);
        let identity = live.left;
        assert!(live.core().live.leads.snapshot(identity).is_some());
        if soft_close {
            assert!(live.fixture.store().pending_close_session(session).is_some());
        } else {
            assert_eq!(live.core().pane_lead(&token), Some("leader"));
        }
        assert!(live.core().live.claimed_exits.is_empty());
        assert!(live.core().live.pending_kill_exits.is_empty());
        assert!(live.core().take_pane_replacements().is_empty());
    }
}

#[test]
fn a_failed_restart_kill_releases_its_exit_claim_and_keeps_the_pane() {
    for (outcome, error) in [
        (
            KillOutcome::StaleSocket,
            "did not confirm the kill; nothing was started",
        ),
        (
            KillOutcome::Failed("busy".to_owned()),
            "could not end the pane's shell: busy; nothing was started",
        ),
    ] {
        let mut live = live();
        let daemon = daemon_name(live.left);
        live.host.set_kill_outcome(&daemon, Some(outcome.clone()));
        let token = wire(live.left);
        let nonce = spawn_live(&mut live);
        assert!(report(&mut live, &token, &nonce, "leader", 1));
        let dispatched = begin_restart(&mut live);
        let response = drive(live.core(), dispatched, |_, _| {});
        let error = if outcome == KillOutcome::StaleSocket {
            format!("{daemon} {error}")
        } else {
            error.to_owned()
        };
        assert_eq!(response, failure(&error));
        assert!(live.core().live.claimed_exits.is_empty());
        assert_eq!(live.core().pane_lead(&token), Some("leader"));
        assert!(live.fixture.store().session(live.session).is_some());
        assert!(live.core().take_pane_replacements().is_empty());
        assert!(live.core().live.restarting.lock().unwrap().is_empty());
        live.host.set_kill_outcome(&daemon, None);
        let retry = begin_restart(&mut live);
        assert!(finish_restart_as(&mut live, retry, 200).ok);
        assert!(live.core().live.restarting.lock().unwrap().is_empty());
    }
}

/// Starts a restart of the live pane with `--command exit`, whose old shell (leader 100) has no job.
pub(super) fn begin_restart(live: &mut Live) -> Dispatched {
    live.host.set_record(&daemon_name(live.left), Some(1), Some(100), None);
    let request = Request {
        cmd: Command::Session(SessionCmd::Restart),
        target: Some(wire(live.session)),
        args: Some(args(|a| {
            (a.pane, a.command) = (Some("left".to_owned()), Some("exit".to_owned()));
        })),
    };
    live.core().begin(&request)
}

#[test]
fn a_replacement_whose_attach_exits_closes_the_pane_and_ends_the_restart() {
    let mut live = live();
    let token = uuid_string(live.left);
    let session = live.session;
    let dispatched = begin_restart(&mut live);
    let mut rebuilt_at = None;
    let response = drive(live.core(), dispatched, |core, step| {
        if !core.take_pane_replacements().is_empty() {
            rebuilt_at = Some(step);
        }
        // the frontend installed the replacement in the settle after the rebuild; the probe after that lifts the
        // claim, and the new terminal's attach then exits at once (the daemon ran `exit`)
        if rebuilt_at.is_some_and(|rebuilt| step == rebuilt + 2) {
            assert!(!core.live.claimed_exits.contains(&token));
            assert!(
                core.pane_exited(session, &token),
                "the replacement's own exit was swallowed"
            );
        }
    });
    assert_eq!(response, failure(UNVERIFIED));
    assert!(live.fixture.store().session(session).is_none());
}

#[test]
fn an_installed_replacement_s_exit_closes_the_pane_before_the_first_probe() {
    let mut live = live();
    let token = uuid_string(live.left);
    let session = live.session;
    let dispatched = begin_restart(&mut live);
    let response = drive(live.core(), dispatched, |core, _| {
        let replacements = core.take_pane_replacements();
        if !replacements.is_empty() {
            // The settle after the rebuild installs the replacement; its attach exits before the next probe.
            assert_eq!(replacements.len(), 1);
            core.pane_replaced(&replacements[0]);
            assert!(
                core.pane_exited(session, &token),
                "the new terminal's exit was swallowed"
            );
        }
    });
    assert_eq!(response, failure(UNVERIFIED));
    assert!(live.fixture.store().session(session).is_none());
}

/// A restart that observes no new leader publishes no respawn: a viewer attached again would find no shell.
#[test]
fn a_dropped_restart_replacement_closes_the_ended_pane() {
    use super::remote::{OLDER_KINDS, subscribe_listing};

    let mut live = live();
    let session = live.session;
    let (_, viewer) = subscribe_listing(live.core(), session, "mirror", &OLDER_KINDS);
    let dispatched = begin_restart(&mut live);
    let response = drive(live.core(), dispatched, |core, _| {
        for replacement in core.take_pane_replacements() {
            assert!(core.replacement_dropped(&replacement));
        }
    });
    assert_eq!(response, failure(UNVERIFIED));
    live.core().commit();
    assert!(live.fixture.store().session(session).is_none());
    assert!(live.core().live.claimed_exits.is_empty());
    assert!(viewer.frames("pane.respawn").is_empty(), "{:?}", viewer.kinds());
}

#[test]
fn a_dropped_takeover_leaves_the_pane_covered_as_it_was() {
    let mut live = live();
    let token = uuid_string(live.left);
    let nonce = spawn_live(&mut live);
    assert!(report(&mut live, &token, &nonce, "follower", 1));
    assert!(live.fixture.core.take_pane_lead(live.session, &token));
    let replacements = live.core().take_pane_replacements();
    assert_eq!(live.core().pane_lead_cover(&token).unwrap().title, "Taking over…");
    assert!(!live.core().replacement_dropped(&replacements[0]));
    let cover = live.core().pane_lead_cover(&token).unwrap();
    assert_eq!(
        (cover.title, cover.offers_takeover),
        ("In use from another machine", true)
    );
    // the old attachment's reports still count, and the takeover can be asked again
    assert!(report(&mut live, &token, &nonce, "leader", 2));
    assert_eq!(live.core().pane_lead_cover(&token), None);
}

#[test]
fn a_pane_a_pending_close_holds_is_not_reattached() {
    let mut live = live();
    let token = uuid_string(live.left);
    let nonce = spawn_live(&mut live);
    let session = live.session;
    assert!(live.fixture.store_mut().unwrap().soft_close_session(session));
    let held = live.fixture.store().pending_close_session(session).is_some();
    assert!(held, "the soft close holds the session for its undo");
    // its daemon lost the leader during the undo window: no page could take a fresh attach
    assert!(report(&mut live, &token, &nonce, "unowned", 1));
    assert!(live.core().take_pane_replacements().is_empty());
    assert_eq!(live.core().pane_lead_cover(&token).unwrap().title, "Reconnecting…");
    // the attachment it kept still takes the next report
    assert!(report(&mut live, &token, &nonce, "leader", 2));
    assert_eq!(live.core().pane_lead_cover(&token), None);
}

#[test]
fn search_is_refused_on_a_covered_pane() {
    let mut live = live();
    let token = uuid_string(live.left);
    let nonce = spawn_live(&mut live);
    assert!(report(&mut live, &token, &nonce, "follower", 1));
    let sid = wire(live.session);
    assert_eq!(
        live.fixture.session(
            SessionCmd::Search,
            Some(&sid),
            args(|a| a.text = Some("foo".to_owned()))
        ),
        failure("pane is covered while another machine leads it; take the lead first (session lead)")
    );
    assert!(live.probe.actions().is_empty(), "the covered surface was searched");
    // closing stays available as cleanup
    assert!(
        live.fixture
            .session(
                SessionCmd::Search,
                Some(&sid),
                args(|a| a.to = Some("close".to_owned()))
            )
            .ok
    );
}

#[test]
fn a_restart_refuses_before_killing_when_the_program_cannot_be_tracked_or_replayed() {
    let mut live = live();
    let daemon = daemon_name(live.left);
    live.host.set_record(&daemon, Some(1), Some(100), None);
    // without a command it replays the foreground program, which a fresh table cannot read
    let table = FakeProcessTable::default();
    table.insert(
        ProcessStat {
            pid: 100,
            ppid: 1,
            pgrp: 100,
            session: 100,
        },
        Some(&["-zsh"]),
    );
    table.set_terminal_foreground(100, 100);
    live.core().set_process_table(Box::new(table), None);
    let sid = wire(live.session);
    let response = live.fixture.session(
        SessionCmd::Restart,
        Some(&sid),
        args(|a| a.pane = Some("left".to_owned())),
    );
    assert_eq!(
        response,
        failure(
            "no replayable foreground program: zsh holds the pane; pass --command to name the line. nothing was changed"
        )
    );
    assert!(live.kills().is_empty());
}

// MARK: - session.restart replay (upstream's `ControlServerRestartTests` replay cases)

/// The root shell's pid, the one the daemon listing reports as its leader.
const ROOT_SHELL: i32 = 100;
/// The pid of a job the root shell started, leading its own group.
const JOB: i32 = 300;

/// A process in the pane's terminal session.
fn member(pid: i32, parent: i32, group: i32) -> ProcessStat {
    ProcessStat {
        pid,
        ppid: parent,
        pgrp: group,
        session: ROOT_SHELL,
    }
}

/// A table whose root shell runs `root` and hands its terminal to `foreground` (`None`: no foreground to read).
fn replay_table(root: &[&str], foreground: Option<i32>) -> FakeProcessTable {
    let table = FakeProcessTable::default();
    table.insert(member(ROOT_SHELL, 1, ROOT_SHELL), Some(root));
    if let Some(group) = foreground {
        table.set_terminal_foreground(ROOT_SHELL, group);
    }
    table
}

/// A table whose root zsh runs job `argv` in the foreground, in `directory`.
fn job_table(argv: &[&str], directory: &str) -> FakeProcessTable {
    let table = replay_table(&["-zsh"], Some(JOB));
    table.insert(member(JOB, ROOT_SHELL, JOB), Some(argv));
    table.set_working_directory(JOB, directory);
    table
}

/// Starts a restart without a command of the live pane by its token, over `table`.
fn begin_replay(live: &mut Live, table: FakeProcessTable) -> Dispatched {
    live.host
        .set_record(&daemon_name(live.left), Some(1), Some(ROOT_SHELL), None);
    live.core().set_process_table(Box::new(table), None);
    let request = Request {
        cmd: Command::Session(SessionCmd::Restart),
        target: Some(wire(live.session)),
        args: Some(args(|a| a.pane_id = Some(uuid_string(live.left)))),
    };
    live.core().begin(&request)
}

/// Replays over `table`: the new shell shows up as pid 200 once the pane is rebuilt. The response and the replacements.
fn replay(live: &mut Live, table: FakeProcessTable) -> (Response, Vec<PaneReplacement>) {
    let dispatched = begin_replay(live, table);
    let host = Arc::clone(&live.host);
    let daemon = daemon_name(live.left);
    let mut launched = Vec::new();
    let response = drive(live.core(), dispatched, |core, _| {
        let replacements = core.take_pane_replacements();
        if !replacements.is_empty() {
            host.set_record(&daemon, Some(1), Some(200), None);
        }
        launched.extend(replacements);
    });
    (response, launched)
}

#[test]
fn a_replay_launches_the_program_s_argv_in_the_directory_it_runs_in() {
    let mut live = live();
    let directory = tempfile::tempdir().unwrap();
    let directory = directory.path().to_str().unwrap().to_owned();
    let token = uuid_string(live.left);
    let (response, launched) = replay(&mut live, job_table(&["/bin/sleep", "300"], &directory));
    assert_eq!(
        result(&response),
        json!({
            "id": wire(live.session),
            "text": "restarted left pane: shell 100 -> 200; replay requested: '/bin/sleep' '300'",
            "pane": "left",
            "restart": {"paneID": token, "oldPid": 100, "newPid": 200, "replayedArgv": ["/bin/sleep", "300"]}
        })
    );
    assert_eq!(live.kills(), [(daemon_name(live.left), true)]);
    let [launch] = launched.as_slice() else {
        panic!("{launched:?}")
    };
    let session_cwd = live
        .fixture
        .store()
        .session(live.session)
        .unwrap()
        .cwd_for(StatusPane::Left)
        .to_owned();
    assert_eq!(launch.cwd.as_deref(), Some(directory.as_str()));
    assert_ne!(directory, session_cwd);
    assert!(
        launch.command.contains(r"'\''/bin/sleep'\'' '\''300'\''"),
        "{}",
        launch.command
    );
}

#[test]
fn a_shell_started_as_a_job_is_replayed_like_any_program() {
    let mut live = live();
    let directory = tempfile::tempdir().unwrap();
    let table = job_table(&["/bin/sh", "-c", "read line"], directory.path().to_str().unwrap());
    let (response, launched) = replay(&mut live, table);
    assert_eq!(
        result(&response)["restart"]["replayedArgv"],
        json!(["/bin/sh", "-c", "read line"])
    );
    assert_eq!(live.kills(), [(daemon_name(live.left), true)]);
    assert_eq!(launched.len(), 1);
}

/// Upstream's refusal of a replay: `reason`, then the way out.
fn refused(reason: &str) -> String {
    format!("{reason}; pass --command to name the line. nothing was changed")
}

/// Asserts a replay over `table` is refused with `error` before anything is killed or replaced.
fn assert_replay_refused(live: &mut Live, table: FakeProcessTable, error: &str) {
    let Dispatched::Done(response) = begin_replay(live, table) else {
        panic!("a refused replay waited")
    };
    assert_eq!(response, failure(error));
    assert!(live.kills().is_empty(), "{:?}", live.kills());
    assert!(live.core().take_pane_replacements().is_empty());
    assert!(live.core().live.claimed_exits.is_empty());
    let token = uuid_string(live.left);
    let session = live.fixture.store().session(live.session).unwrap();
    assert_eq!(session.pane_role_for_token(&token), Some(StatusPane::Left));
    let surface = session.pane_slot(StatusPane::Left).get();
    assert_eq!(surface.map(Surface::pane_token), Some(token.as_str()));
}

#[test]
fn a_replay_is_refused_before_anything_is_killed() {
    let present = tempfile::tempdir().unwrap();
    let present = present.path().to_str().unwrap().to_owned();
    let gone = tempfile::tempdir().unwrap();
    let gone_path = gone.path().to_str().unwrap().to_owned();
    gone.close().unwrap();
    let long = "a".repeat(crate::restart_replay::MAX_COMMAND_BYTES);
    let cases = [
        // the pane's root shell runs its own line
        (
            replay_table(&["/bin/sh", "-c", "read line"], Some(ROOT_SHELL)),
            "no replayable foreground program: sh holds the pane",
        ),
        (
            job_table(&["/bin/sleep", "300"], &gone_path),
            "the foreground program's working directory is unavailable",
        ),
        // a shell reading its script from stdin holds the pane
        (
            job_table(&["/bin/sh", "-s"], &present),
            "no replayable foreground program: sh holds the pane",
        ),
        (
            replay_table(&["-zsh"], None),
            "the pane's foreground program cannot be read",
        ),
        (
            job_table(&["/bin/sh", "-c", "read line", &long], &present),
            "the foreground program's command line is too long to replay (max 4096 bytes)",
        ),
    ];
    for (table, reason) in cases {
        let mut live = live();
        assert_replay_refused(&mut live, table, &refused(reason));
    }
}

#[cfg(unix)]
#[test]
fn a_replay_in_a_directory_the_user_cannot_search_is_refused() {
    let Some(directory) = crate::paths::unsearchable_directory() else {
        return;
    };
    let table = job_table(&["/bin/sleep", "300"], directory.path().to_str().unwrap());
    let reason = "the foreground program's working directory is unavailable";
    assert_replay_refused(&mut live(), table, &refused(reason));
}

#[test]
fn a_denylisted_replay_is_refused_before_anything_is_killed() {
    let config = tempfile::tempdir().unwrap();
    std::fs::write(config.path().join(crate::command_restore::DENYLIST_FILE), "sleep\n").unwrap();
    let settings = crate::persist::AppSettings {
        config_directory: Some(config.path().to_string_lossy().into_owned()),
        ..crate::persist::AppSettings::default()
    };
    let mut live = live_over(Fixture::with_settings(0, settings), RestoreMode::Live);
    live.core().load_restore_denylist_at_launch();
    let directory = tempfile::tempdir().unwrap();
    let table = job_table(&["/bin/sleep", "300"], directory.path().to_str().unwrap());
    assert_replay_refused(&mut live, table, &refused("sleep is on the restore denylist"));
}

// MARK: - live.reset

#[test]
fn reset_refuses_outside_live_and_without_anything_to_reset() {
    let mut fresh = live_with(0, RestoreMode::None);
    assert_eq!(
        fresh.send(LiveCmd::Reset, None, |_| {}),
        failure("live.reset requires --force")
    );
    assert_eq!(
        fresh.send(LiveCmd::Reset, None, |a| a.force = Some(true)),
        failure("live.reset requires Live sessions mode both configured and active for this launch")
    );
    let mut live = live();
    live.core().save_restore_mode(RestoreMode::Live);
    live.host
        .set_record(&daemon_name(live.left), Some(1), Some(100), Some(50));
    assert_eq!(
        live.send(LiveCmd::Reset, None, |a| a.force = Some(true)),
        failure("live.reset found no live session to reset")
    );
    live.host.fail_list("down");
    assert_eq!(
        live.send(LiveCmd::Reset, None, |a| a.force = Some(true)),
        failure("live.reset could not read the live session list")
    );
}

#[test]
fn a_confirmed_reset_holds_the_outdated_panes_quits_and_arms_the_marker() {
    let mut live = live();
    live.core().save_restore_mode(RestoreMode::Live);
    live.core().live.outdated_before = Some(100);
    live.host
        .set_record(&daemon_name(live.left), Some(1), Some(100), Some(50));
    let response = live.send(LiveCmd::Reset, None, |a| a.force = Some(true));
    let body = crate::live::reset::dialog_text(1, 1, 0).1;
    assert_eq!(
        result(&response),
        json!({"text": body, "liveReset": {"sessions": 1, "panes": 1, "pending": true, "outdated": 1}})
    );
    assert_eq!(live.core().take_live_quit(), Some(crate::LiveQuit { relaunch: true }));
    let tree = result(&live.fixture.send(Command::Tree, None, Args::default()));
    assert_eq!(tree["tree"]["liveReset"], json!({"pending": 1}));
    assert!(live.core().arm_live_reset_on_quit());
    let marker = live.resources.path().join(crate::live::reset::MARKER_FILE_NAME);
    assert!(marker.exists());
    // the next launch that gets live consumes it: the marker's pane is not claimed by that launch's model, so it is
    // skipped rather than killed
    let mut next = live_with(0, RestoreMode::Live);
    next.core().save_restore_mode(RestoreMode::Live);
    let host = Arc::new(FakeSessionHost::new());
    host.set_record(&daemon_name(live.left), Some(0), Some(100), Some(50));
    install(next.core(), &host, live.resources.path(), RestoreMode::Live);
    next.core().live.outdated_before = Some(100);
    next.core().consume_live_reset(host.as_ref());
    assert!(!marker.exists());
    assert!(host.kills().is_empty());
    assert_eq!(next.core().live.reset.last.clone().unwrap().panes.skipped, 1);
}

/// Upstream's `ControlServerLiveResetTests` stale-host case: a pane on a session server of an earlier login is reset as
/// `staleHost`, counted in the reply, and killed at the next launch while its server is still of an earlier login.
#[test]
fn a_confirmed_reset_moves_the_panes_on_a_server_of_an_earlier_login() {
    let mut live = live();
    live.core().save_restore_mode(RestoreMode::Live);
    let daemon = daemon_name(live.left);
    live.host.set_record(&daemon, Some(1), Some(100), Some(50));
    live.host.set_earlier_host(&daemon, true);
    let response = live.send(LiveCmd::Reset, None, |a| a.force = Some(true));
    let body = crate::live::reset::dialog_text(1, 0, 1).1;
    assert!(
        body.contains("It runs under a session server from an earlier login"),
        "{body}"
    );
    assert_eq!(
        result(&response),
        json!({"text": body, "liveReset": {"sessions": 1, "panes": 1, "pending": true, "staleHost": 1}})
    );
    assert!(live.core().arm_live_reset_on_quit());
    live.core()
        .set_process_table(Box::new(FakeProcessTable::default()), None);
    live.core().live.reset.consume_budget = std::time::Duration::from_millis(50);
    let host = Arc::clone(&live.host);
    live.core().consume_live_reset(host.as_ref());
    assert_eq!(host.kills(), [(daemon, true)]);
    assert_eq!(live.core().live.reset.last.clone().unwrap().panes.killed, 1);
}

/// A failed update handoff (or none asked for) leaves the sessions on a server of an older protocol, which refuses the
/// panes: `live.list` and the reset take them as outdated, made in the cutoff's own second or with no cutoff at all.
#[test]
fn a_reset_ends_the_sessions_of_a_server_of_an_older_protocol_whatever_the_cutoff() {
    for cutoff in [Some(50), None] {
        let mut live = live();
        live.core().save_restore_mode(RestoreMode::Live);
        live.core().live.outdated_before = cutoff;
        let daemon = daemon_name(live.left);
        live.host.set_record(&daemon, Some(1), Some(100), Some(50));
        assert_eq!(
            live.core().prepare_live_reset(),
            Err(crate::ResetRefusal::NothingToReset),
            "{cutoff:?}"
        );
        live.host.set_outdated_server(&daemon, true);
        let listed = result(&live.send(LiveCmd::List, None, |_| {}));
        let row = listed["live"]["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["daemon"] == json!(daemon))
            .cloned()
            .unwrap();
        assert_eq!(row["outdated"], json!(true), "{cutoff:?}");
        let response = live.send(LiveCmd::Reset, None, |a| a.force = Some(true));
        assert_eq!(result(&response)["liveReset"]["outdated"], json!(1), "{cutoff:?}");
        assert!(live.core().arm_live_reset_on_quit());
        live.core()
            .set_process_table(Box::new(FakeProcessTable::default()), None);
        live.core().live.reset.consume_budget = std::time::Duration::from_millis(50);
        let host = Arc::clone(&live.host);
        live.core().consume_live_reset(host.as_ref());
        assert_eq!(host.kills(), [(daemon, true)], "{cutoff:?}");
    }
}

#[test]
fn a_relauncher_that_did_not_start_disarms_the_reset() {
    let mut live = live();
    live.core().save_restore_mode(RestoreMode::Live);
    live.core().live.outdated_before = Some(100);
    live.host
        .set_record(&daemon_name(live.left), Some(1), Some(100), Some(50));
    assert!(live.send(LiveCmd::Reset, None, |a| a.force = Some(true)).ok);
    assert!(live.core().arm_live_reset_on_quit());
    let marker = live.resources.path().join(crate::live::reset::MARKER_FILE_NAME);
    assert!(marker.exists());
    live.core().disarm_live_reset();
    assert!(!marker.exists(), "the next launch resets nothing");
}

/// Arms a reset of the live pane's outdated daemon (leader 100) and consumes it in the same model, whose process
/// table holds the processes `alive`.
fn consume_reset(alive: &[i32]) -> (Live, Arc<FakeSessionHost>) {
    let mut live = live();
    live.core().save_restore_mode(RestoreMode::Live);
    live.core().live.outdated_before = Some(100);
    let daemon = daemon_name(live.left);
    live.host.set_record(&daemon, Some(1), Some(100), Some(50));
    assert!(live.send(LiveCmd::Reset, None, |a| a.force = Some(true)).ok);
    assert!(live.core().arm_live_reset_on_quit());
    let table = FakeProcessTable::default();
    for pid in alive {
        table.insert(
            ProcessStat {
                pid: *pid,
                ppid: 1,
                pgrp: *pid,
                session: *pid,
            },
            Some(&["zsh"]),
        );
    }
    live.core().set_process_table(Box::new(table), None);
    live.core().live.reset.consume_budget = std::time::Duration::from_millis(50);
    let host = Arc::clone(&live.host);
    live.core().consume_live_reset(host.as_ref());
    (live, host)
}

#[test]
fn a_consumed_reset_ends_the_claimed_outdated_daemon() {
    let (mut live, host) = consume_reset(&[]);
    assert_eq!(host.kills(), [(daemon_name(live.left), true)]);
    let last = live.core().live.reset.last.clone().unwrap();
    assert_eq!((last.panes.killed, last.unconfirmed.len()), (1, 0));
    assert!(live.core().live.suppressed.is_empty());
}

#[test]
fn a_leader_outliving_the_reset_suppresses_its_pane_s_payloads() {
    let (mut live, host) = consume_reset(&[100]);
    assert_eq!(host.kills(), [(daemon_name(live.left), true)]);
    let last = live.core().live.reset.last.clone().unwrap();
    assert_eq!(last.unconfirmed, [live.left]);
    assert!(live.fixture.core.live.suppressed.contains(&live.left));
    // its pane attaches with neither a replay nor its durable command
    let policy = live.core().seed_policy();
    assert!(policy.suppressed_daemons.contains(&daemon_name(live.left)));
}

// MARK: - reads and searches of a pane in a lead

/// A pane that took part in leadership reads its cursor from its daemon's grid, a leader its own surface once its
/// daemon is gone, and an attached pane covered by another machine's lead is refused, as its daemon is out of reach.
#[test]
fn a_leading_pane_s_cursor_is_its_daemon_s() {
    use ngterm_proto::command::SurfaceCmd;
    let mut live = live();
    let token = uuid_string(live.left);
    let nonce = spawn_live(&mut live);
    assert!(report(&mut live, &token, &nonce, "leader", 1));
    live.probe.set_cursor_column(Some(5));
    let left = format!("surface:{}:left", wire(live.session));
    let cursor = |live: &mut Live| {
        live.fixture
            .send(Command::Surface(SurfaceCmd::Cursor), Some(&left), Args::default())
    };
    assert_eq!(
        result(&cursor(&mut live)),
        json!({"id": left, "cursor": {"column": 5}}),
        "no daemon to read: the leader's own surface"
    );
    live.host.insert(daemon_name(live.left), "prompt");
    assert_eq!(
        result(&cursor(&mut live)),
        json!({"id": left, "cursor": {"column": 0}}),
        "the daemon's column, not the surface's"
    );
    assert!(report(&mut live, &token, &nonce, "follower", 2));
    let session = live.session;
    let attached = FakeSurface::new(token.clone());
    attached.probe().set_cursor_column(Some(5));
    live.fixture
        .store_mut()
        .and_then(|store| store.session_mut(session))
        .unwrap()
        .pane_slot_mut(StatusPane::Left)
        .replace(Box::new(attached));
    assert_eq!(
        cursor(&mut live),
        failure("pane is in use on the machine it runs on; take the lead to drive it from here")
    );
}

/// A search refuses a pane that another machine's lead covers at whichever wait it learns of the cover: before the
/// search opens, before the needle goes out, and before the count is answered.
#[test]
fn a_search_refuses_a_pane_covered_while_it_waits() {
    const COVERED: &str = "pane is covered while another machine leads it; take the lead first (session lead)";
    // the pending step before which the cover lands, whether the terminal is up at the start, and what reached the
    // pane before the refusal: each later wait refuses too, so only these tell which wait held the cover back
    let cases: [(usize, bool, &[&str]); 3] = [
        (0, false, &[]),
        (0, true, &["start_search"]),
        (1, true, &["start_search", "search:needle"]),
    ];
    for (covered_at, realized, sent) in cases {
        let mut live = live();
        let token = uuid_string(live.left);
        let nonce = spawn_live(&mut live);
        live.probe.set_realized(realized);
        let request = Request {
            cmd: Command::Session(SessionCmd::Search),
            target: Some(wire(live.session)),
            args: Some(args(|a| a.text = Some("needle".to_owned()))),
        };
        let dispatched = live.core().begin(&request);
        let session = live.session;
        let probe = live.probe.clone();
        let title = format!("ngterm-live-role;{nonce}:follower:1");
        let response = drive(live.core(), dispatched, |core, step| {
            if step == covered_at {
                assert!(core.report_pane(session, &token, &crate::PaneReport::Title(title.clone())));
                probe.set_realized(true);
                core.report_search(session, &token, crate::model::SearchReport::Total(Some(1)));
            }
        });
        let case = format!("covered at {covered_at}, realized {realized}");
        assert_eq!(response, failure(COVERED), "{case}");
        assert_eq!(live.probe.actions(), sent, "{case}");
        let needle = &live.fixture.store().session(session).unwrap().search.needle;
        assert_eq!(
            needle == "needle",
            sent.contains(&"search:needle"),
            "{case}: {needle:?}"
        );
    }
}

#[test]
fn typing_to_a_missing_live_daemon_reports_unconfirmed_input_without_writing_to_the_surface() {
    let mut live = live();
    let token = uuid_string(live.left);
    let nonce = spawn_live(&mut live);
    assert!(report(&mut live, &token, &nonce, "leader", 1));
    let sid = wire(live.session);
    assert_eq!(
        live.fixture.session(
            SessionCmd::Type,
            Some(&sid),
            args(|a| a.text = Some("hello".to_owned()))
        ),
        failure("could not confirm that the pane's live session queued the input; do not retry automatically")
    );
    assert!(live.probe.typed().is_empty());
}

#[test]
fn daemon_typing_preserves_interior_returns_and_accepts_empty_input() {
    let mut live = live();
    let token = uuid_string(live.left);
    let nonce = spawn_live(&mut live);
    assert!(report(&mut live, &token, &nonce, "leader", 1));
    let daemon = daemon_name(live.left);
    live.host.insert(&daemon, "");
    for text in ["", "one\ntwo"] {
        let sid = wire(live.session);
        assert!(
            live.fixture
                .session(SessionCmd::Type, Some(&sid), args(|a| a.text = Some(text.to_owned())))
                .ok
        );
    }
    assert_eq!(live.host.session(&daemon).unwrap().typed, b"one\rtwo");
    assert!(live.probe.typed().is_empty());
}

#[test]
fn dropping_an_uninstalled_replacement_restores_its_previous_lead() {
    let mut live = live();
    let token = uuid_string(live.left);
    let nonce = spawn_live(&mut live);
    assert!(report(&mut live, &token, &nonce, "leader", 1));
    let previous = live.core().pane_lead(&token);
    let replacement = PaneReplacement {
        session: live.session,
        token: token.clone(),
        command: "attach".to_owned(),
        attach: None,
        env: Vec::new(),
        cwd: None,
        remote: false,
        legacy_keys: false,
    };
    let left = live.left;
    live.core()
        .begin_replacement_lead(&token, left, crate::live::lead::LeadAttachment::new(true), true);
    assert!(live.core().pane_lead_cover(&token).is_some());
    assert!(!live.core().replacement_dropped(&replacement));
    assert_eq!(live.core().pane_lead(&token), previous);
    assert_eq!(live.core().pane_lead_cover(&token), None);
    assert!(!live.core().replacement_dropped(&replacement));
    assert!(live.fixture.store().session(live.session).is_some());
}

#[test]
fn runtime_debug_readback_includes_the_endpoint_without_needing_a_host_debug_impl() {
    let mut live = live();
    let runtime = format!("{:?}", live.core().live);
    assert!(runtime.contains("ngterm-session"));
    assert!(runtime.contains("/tmp/ngterm-live-test"));
}

/// The daemon accepted the text but lost the acknowledgement of its separate submit byte.
struct UnconfirmedReturn(Arc<FakeSessionHost>);

impl SessionHost for UnconfirmedReturn {
    fn is_available(&self) -> bool {
        self.0.is_available()
    }
    fn list(&self) -> Result<Vec<LiveSessionRecord>, HostError> {
        self.0.list()
    }
    fn kill(&self, name: &str, force: bool) -> KillOutcome {
        self.0.kill(name, force)
    }
    fn screen(&self, name: &str, all: bool) -> Result<LiveScreen, HostError> {
        self.0.screen(name, all)
    }
    fn type_input(&self, name: &str, bytes: &[u8]) -> Result<(), HostError> {
        self.0.type_input(name, bytes)?;
        if bytes == [0x0d] {
            Err(HostError("acknowledgement lost".to_owned()))
        } else {
            Ok(())
        }
    }

    fn list_within(&self, _timeout: std::time::Duration) -> Result<Vec<LiveSessionRecord>, HostError> {
        self.list()
    }

    fn kill_batch(&self, names: &[String]) -> bool {
        ngterm_host::fakes::kill_each(self, names)
    }

    fn foreground_job(&self, shell: i32) -> Option<Vec<ProcessRecord>> {
        self.0.foreground_job(shell)
    }

    fn job_running(&self, job: &[ProcessRecord]) -> bool {
        self.0.job_running(job)
    }

    fn end_job(&self, job: &[ProcessRecord]) {
        self.0.end_job(job);
    }
}

#[test]
fn an_unconfirmed_submit_warns_against_retyping_text_the_daemon_already_accepted() {
    let mut live = live();
    let host = Arc::new(UnconfirmedReturn(Arc::clone(&live.host)));
    install(&mut live.fixture.core, &host, live.resources.path(), RestoreMode::Live);
    let token = wire(live.left);
    let nonce = spawn_live(&mut live);
    assert!(report(&mut live, &token, &nonce, "leader", 1));
    let daemon = daemon_name(live.left);
    live.host.insert(&daemon, "");
    let sid = wire(live.session);
    let response = live.fixture.session(
        SessionCmd::Type,
        Some(&sid),
        args(|a| a.text = Some("echo once\n".to_owned())),
    );
    assert_eq!(
        response,
        failure("text typed, but its final Return could not be confirmed; do not retype the text")
    );
    assert_eq!(live.host.session(&daemon).unwrap().typed, b"echo once\r");
    assert!(live.probe.typed().is_empty());
}

#[test]
fn live_install_debug_names_the_endpoint_and_state_directory() {
    let resources = resources();
    let install = LiveInstall {
        host: Arc::new(FakeSessionHost::new()),
        endpoint: ControlLiveEndpoint {
            peer: None,
            attach_bridge: None,
            executable: "test-session-host".to_owned(),
            socket_directory: "test-sockets".to_owned(),
        },
        wrap: Inputs::default(),
        // A backslash needs Debug escaping even when this test runs on Unix.
        state_dir: resources.path().join(r"state\directory"),
        outdated_before: None,
    };
    let debug = format!("{install:?}");
    assert!(debug.contains("test-session-host"));
    assert!(debug.contains("test-sockets"));
    assert!(debug.contains(&format!("state_dir: {:?}", install.state_dir)));
}

#[test]
fn a_live_companion_copy_observes_the_daemon_shell_instead_of_the_attach_client() {
    let mut live = live();
    live.probe.set_foreground_pid(Some(200));
    let table = FakeProcessTable::default();
    table.insert(
        ProcessStat {
            pid: 100,
            ppid: 1,
            pgrp: 100,
            session: 100,
        },
        Some(&["-sh"]),
    );
    table.set_terminal_foreground(100, 100);
    let directory = live.resources.path().display().to_string();
    table.set_working_directory(100, &directory);
    let client_directory = tempfile::tempdir().unwrap();
    table.insert(
        ProcessStat {
            pid: 200,
            ppid: 1,
            pgrp: 200,
            session: 200,
        },
        Some(&["ngterm-session", "attach"]),
    );
    table.set_working_directory(200, client_directory.path().to_str().unwrap());
    live.fixture
        .core
        .set_process_table(Box::new(table), Some("sh".to_owned()));
    let daemon = daemon_name(live.left);
    live.host.insert(&daemon, "");
    live.host.set_record(&daemon, Some(1), Some(100), None);
    let sid = wire(live.session);
    let response = live
        .fixture
        .session(SessionCmd::CompanionDuplicate, Some(&sid), Args::default());
    let copy = super::answered_id(&response).unwrap();
    let session = live.fixture.store().session(copy).unwrap();
    assert_eq!(session.parent_id(), Some(live.session));
    assert_eq!(session.initial_cwd(), directory);
    assert_eq!(session.launch.command, None);
}

#[test]
fn finalized_panes_are_forgotten_even_when_the_daemon_kill_fails() {
    let mut live = live();
    let token = wire(live.left);
    let nonce = spawn_live(&mut live);
    assert!(report(&mut live, &token, &nonce, "leader", 1));
    let daemon = daemon_name(live.left);
    live.host.insert(&daemon, "");
    live.host
        .set_kill_outcome(&daemon, Some(KillOutcome::Failed("kill refused".to_owned())));
    let sid = wire(live.session);
    assert!(live.fixture.session(SessionCmd::Close, Some(&sid), Args::default()).ok);
    let _ = live.core().commit();
    assert_eq!(live.core().pane_lead(&token), None);
    assert_eq!(live.kills(), [(daemon.clone(), true)]);
    assert!(live.host.session(&daemon).is_some());
}

#[test]
fn live_reset_readback_includes_the_last_launch_outcome() {
    let outcome = crate::live::reset::Outcome {
        panes: crate::live::reset::PaneCounts {
            confirmed: 2,
            killed: 1,
            gone: 1,
            skipped: 0,
        },
        unconfirmed: Vec::new(),
        sessions: crate::live::reset::SessionCounts {
            affected: 1,
            reset: 1,
            partial: 0,
            unconfirmed: 0,
        },
        inventory_failed: false,
    };
    assert_eq!(
        crate::commands::live::readback(None, Some(&outcome)),
        Some(json!({"last": {
            "panes": {"confirmed": 2, "killed": 1, "gone": 1, "skipped": 0},
            "unconfirmed": [],
            "sessions": {"affected": 1, "reset": 1, "partial": 0, "unconfirmed": 0},
            "inventoryFailed": false
        }}))
    );
}

/// Upstream's `GhosttyApp.liveCommandShell`, latched with the restore decision (#895): the shell ghostty `command`
/// named at launch stays the one new live panes start after a `config.reload`, which reloads the terminals' config but
/// never the wrap the frontend installed, since a running daemon keeps the shell it started with.
#[test]
fn a_config_reload_keeps_the_shell_the_launch_latched() {
    let mut fixture = Fixture::new(0);
    let resources = tempfile::tempdir().unwrap();
    let fish = resources.path().join("shell-integration/fish/vendor_conf.d");
    std::fs::create_dir_all(&fish).unwrap();
    std::fs::write(fish.join("ghostty-shell-integration.fish"), "").unwrap();
    let host = Arc::new(FakeSessionHost::new());
    fixture
        .core
        .set_restore_launch(RestoreLaunchDecision::new(RestoreMode::Live, None));
    fixture.core.install_live_sessions(LiveInstall {
        host: Arc::clone(&host) as Arc<dyn SessionHost>,
        endpoint: ControlLiveEndpoint {
            peer: None,
            attach_bridge: None,
            executable: "/opt/ngterm/bin/ngterm-session".to_owned(),
            socket_directory: "/tmp/ngterm-live-test".to_owned(),
        },
        wrap: Inputs {
            executable: crate::live::test_executable(resources.path(), "sh"),
            login_shell: Some("/bin/tcsh".to_owned()),
            command_shell: Some("/opt/homebrew/bin/fish".to_owned()),
            resources_dir: Some(resources.path().to_path_buf()),
            state_dir: resources.path().join("state"),
            ..Inputs::default()
        },
        state_dir: resources.path().to_path_buf(),
        outdated_before: None,
    });
    let shell = |core: &Core| {
        core.wrap_configuration(Uuid::new_v4(), None)
            .and_then(|configuration| configuration.environment.get("SHELL").cloned())
    };
    assert_eq!(shell(&fixture.core).as_deref(), Some("/opt/homebrew/bin/fish"));
    let _pending = fixture
        .core
        .begin(&Request::new(Command::Config(ngterm_proto::command::ConfigCmd::Reload)));
    assert_eq!(shell(&fixture.core).as_deref(), Some("/opt/homebrew/bin/fish"));
    assert_eq!(fixture.core.live.shell(), Some("/opt/homebrew/bin/fish"));
}

#[test]
fn a_live_profile_runs_its_own_bash_and_an_unsupported_profile_keeps_its_shell() {
    use crate::shell_profiles::ShellProfile;
    let mut live = live();
    let bash = live.resources.path().join("shell-integration/bash");
    std::fs::create_dir_all(&bash).unwrap();
    std::fs::write(bash.join("ghostty.bash"), "").unwrap();
    let profile = ShellProfile::new(
        "git-bash",
        "Git Bash",
        "C:/Program Files/Git/bin/bash.exe".into(),
        &["--login", "-i"],
    );
    let session = live.session;
    live.fixture
        .store_mut()
        .unwrap()
        .session_mut(session)
        .unwrap()
        .shell_profile = Some(profile.clone());
    let token = uuid_string(live.left);
    let seed = live.fixture.core.request_pane_spawn(session, &token).unwrap();
    assert!(seed.live);
    assert_eq!(seed.attach.unwrap().argv[0], profile.executable);
    assert!(seed.env.contains(&("SHELL".into(), profile.executable)));

    let cmd = ShellProfile::new(
        "cmd",
        "Command Prompt",
        "C:/Windows/System32/cmd.exe".into(),
        &["/C", "exit"],
    );
    live.fixture
        .store_mut()
        .unwrap()
        .session_mut(session)
        .unwrap()
        .shell_profile = Some(cmd.clone());
    let seed = live.fixture.core.request_pane_spawn(session, &token).unwrap();
    assert!(!seed.live);
    assert_eq!(seed.shell_profile, Some(cmd));
    assert_eq!(seed.command, None);
}

#[test]
fn cmd_and_wsl_profiles_attach_as_live_programs_with_their_exact_arguments() {
    use crate::shell_profiles::ShellProfile;
    for profile in [
        ShellProfile::new("cmd", "CMD", "C:/Windows/System32/cmd.exe".into(), &["/D", "/Q"]),
        ShellProfile::new(
            "ubuntu",
            "Ubuntu",
            "C:/Windows/System32/wsl.exe".into(),
            &["--distribution", "Ubuntu Dev", "--user", "tester"],
        ),
    ] {
        let mut live = live();
        live.fixture
            .store_mut()
            .unwrap()
            .session_mut(live.session)
            .unwrap()
            .shell_profile = Some(profile.clone());
        let token = uuid_string(live.left);
        let seed = live.fixture.core.request_pane_spawn(live.session, &token).unwrap();
        assert!(seed.live);
        let argv = seed.attach.unwrap().argv;
        assert_eq!(argv[0], profile.executable);
        assert_eq!(argv[1..], profile.args);
    }
}

#[test]
fn a_live_bash_profile_hands_its_own_startup_variables_to_the_integration() {
    use crate::shell_profiles::ShellProfile;
    let mut live = live();
    let bash = live.resources.path().join("shell-integration/bash");
    std::fs::create_dir_all(&bash).unwrap();
    std::fs::write(bash.join("ghostty.bash"), "").unwrap();
    let mut profile = ShellProfile::new("git-bash", "Git Bash", "C:/Git/bin/bash.exe".into(), &["-l"]);
    profile.env.insert("ENV".into(), "/profile/env".into());
    profile.env.insert("HISTFILE".into(), "/profile/history".into());
    let session = live.session;
    live.fixture
        .store_mut()
        .unwrap()
        .session_mut(session)
        .unwrap()
        .shell_profile = Some(profile);
    let token = uuid_string(live.left);
    let seed = live.fixture.core.request_pane_spawn(session, &token).unwrap();
    assert!(seed.live);
    let env: std::collections::BTreeMap<_, _> = seed.env.into_iter().collect();
    // the integration's loader takes ENV and hands the profile's own on; the profile's history file stays exported
    assert_eq!(env.get("GHOSTTY_BASH_ENV").map(String::as_str), Some("/profile/env"));
    assert_ne!(env.get("ENV").map(String::as_str), Some("/profile/env"));
    assert_eq!(env.get("HISTFILE").map(String::as_str), Some("/profile/history"));
    assert!(!env.contains_key("GHOSTTY_BASH_UNEXPORT_HISTFILE"));
}
