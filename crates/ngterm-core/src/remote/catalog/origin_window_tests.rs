//! Upstream's `RemoteOriginWindowTests`, and the origin probe (`remoteOrigin`) over a fake ssh runner.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use ngterm_proto::{ControlRemoteWindow, ControlWindowNode};
use serde_json::{Value, json};

use super::{OriginProbe, Refusal, RemoteOrigin, choose, no_windows_to_name, offered};
use crate::remote::tree::{RemoteCommandResult, RemoteCommandRunner};

fn node(id: &str, name: &str, open: bool) -> ControlWindowNode {
    serde_json::from_value(json!({"id": id, "name": name, "open": open, "active": false})).unwrap()
}

fn build() -> ControlWindowNode {
    node("6F1C0D2E-0000-4000-8000-000000000001", "build", true)
}

fn notes() -> ControlWindowNode {
    node("9A2B3C4D-0000-4000-8000-000000000002", "notes", true)
}

fn closed() -> ControlWindowNode {
    node("C0C0C0C0-0000-4000-8000-000000000003", "old", false)
}

fn mirrored() -> ControlWindowNode {
    let mut node = node("D1D1D1D1-0000-4000-8000-000000000004", "server", true);
    node.remote = Some(serde_json::from_value::<ControlRemoteWindow>(json!({"host": "box"})).unwrap());
    node
}

#[test]
fn the_one_open_window_is_chosen_without_asking() {
    assert_eq!(choose("mac", &[build(), closed(), mirrored()], None), Ok(build()));
}

#[test]
fn the_offered_windows_are_the_open_local_ones() {
    assert_eq!(
        offered(&[build(), closed(), mirrored(), notes()]),
        vec![build(), notes()]
    );
}

#[test]
fn several_open_windows_ask_for_one_by_name() {
    assert_eq!(
        choose("mac", &[build(), notes()], None),
        Err(Refusal::Ambiguous(
            "mac has 2 open windows; name one with --origin-window: 6f1c0d2e build, 9a2b3c4d notes".to_owned()
        ))
    );
}

#[test]
fn no_open_window_is_said() {
    assert_eq!(
        choose("mac", &[closed(), mirrored()], Some("  ")),
        Err(Refusal::None("mac has no open window".to_owned()))
    );
}

#[test]
fn a_requested_window_resolves_by_id_or_prefix() {
    assert_eq!(choose("mac", &[build(), notes()], Some("9a2b")), Ok(notes()));
    assert_eq!(choose("mac", &[build(), notes()], Some(&build().id)), Ok(build()));
}

#[test]
fn a_requested_window_that_cannot_be_shown_is_named() {
    for (requested, error) in [
        ("ffff", "mac has no window ffff"),
        ("C0C0", "window old is closed on mac"),
        ("D1D1", "window server on mac is a remote window itself"),
    ] {
        let windows = [build(), closed(), mirrored()];
        assert_eq!(
            choose("mac", &windows, Some(requested)).map_err(Refusal::message),
            Err(error.to_owned())
        );
    }
}

#[test]
fn a_server_has_no_windows_to_name_in_its_own_words() {
    assert_eq!(
        no_windows_to_name("box"),
        "box runs ngterm-headless, which has no windows to name"
    );
    assert_eq!(
        no_windows_to_name("agterm:box"),
        "agterm:box runs agterm-server, which has no windows to name"
    );
}

/// Answers `version` and `window list` with what a test set; `None` fails as ssh does.
struct Runner {
    version: Option<Value>,
    windows: Option<Value>,
    runs: Mutex<Vec<String>>,
}

impl RemoteCommandRunner for Runner {
    fn run(&self, argv: &[String], _deadline: Duration) -> RemoteCommandResult {
        let line = argv.last().cloned().unwrap_or_default();
        self.runs.lock().unwrap().push(line.clone());
        let answer = if line.contains("window") {
            &self.windows
        } else {
            &self.version
        };
        answer.as_ref().map_or_else(
            || RemoteCommandResult {
                status: 255,
                stdout: String::new(),
                stderr: "ssh: connect to host mac port 22: Connection refused".to_owned(),
            },
            |answer| RemoteCommandResult {
                status: 0,
                stdout: answer.to_string(),
                stderr: String::new(),
            },
        )
    }
}

/// What `mac` serves remote windows from, for a runner answering `version` and `window list` so.
fn origin(version: Option<Value>, windows: Option<Value>, shows_desktop_window: bool) -> (RemoteOrigin, Vec<String>) {
    let runner = Arc::new(Runner {
        version,
        windows,
        runs: Mutex::new(Vec::new()),
    });
    let shared: Arc<dyn RemoteCommandRunner> = runner.clone();
    let mut probe = OriginProbe::start("mac", shows_desktop_window, &shared);
    for _ in 0..2000 {
        if let Some(origin) = probe.poll() {
            let runs = runner.runs.lock().unwrap().clone();
            return (origin, runs);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!("the probe never answered");
}

fn desktop(live: bool) -> Value {
    json!({"ok": true, "result": {"app": {"version": "1.0"}, "macCatalog": {"server": "1.0", "protocol": 1, "catalog": 1, "live": live}}})
}

#[test]
fn a_host_without_a_desktop_catalog_is_a_server_and_is_not_listed() {
    let headless = json!({"ok": true, "result": {"versions": {"server": "1.0", "protocol": 1, "catalog": 1}}});
    let (found, runs) = origin(Some(headless), None, false);
    assert_eq!(found, RemoteOrigin::Server);
    assert_eq!(runs.len(), 1, "{runs:?}");
}

#[test]
fn a_desktop_in_live_mode_lists_its_windows() {
    let listing = json!({"ok": true, "result": {"windows": [build(), notes()]}});
    let (found, runs) = origin(Some(desktop(true)), Some(listing), false);
    assert_eq!(found, RemoteOrigin::Desktop(vec![build(), notes()]));
    assert!(runs[1].contains("window") && runs[1].contains("list"), "{runs:?}");
}

#[test]
fn a_desktop_not_running_live_sessions_is_refused_before_any_listing() {
    let (found, runs) = origin(Some(desktop(false)), None, false);
    assert_eq!(
        found,
        RemoteOrigin::Failed("mac does not run Live sessions, which a remote window needs".to_owned())
    );
    assert_eq!(runs.len(), 1);
}

#[test]
fn a_desktop_that_does_not_list_its_windows_is_refused() {
    let (found, _) = origin(Some(desktop(true)), Some(json!({"ok": false, "error": "no"})), false);
    assert_eq!(found, RemoteOrigin::Failed("mac did not list its windows".to_owned()));
}

#[test]
fn a_host_that_does_not_answer_opens_unless_a_window_shows_one_of_its_desktop_windows() {
    assert_eq!(origin(None, None, false).0, RemoteOrigin::Unanswered);
    assert_eq!(
        origin(None, None, true).0,
        RemoteOrigin::Failed("mac did not answer".to_owned())
    );
}
