//! An `open` rule a click runs (upstream's `CustomCommandRunnerTests` opener cases): its text as written, from HOME,
//! with the clicked pane's `$AGT_*`, `$AGT_PATH` and `$AGT_LINE`, failures through the custom-command path, and `opener.run`.

use ngterm_host::ProcessExit;
use ngterm_host::fakes::FakeSurface;
use ngterm_proto::command::KeymapCmd;
use ngterm_proto::{Args, Command, ControlEvent, EventKind, Request};
use uuid::Uuid;

use super::keymap::Host;
use super::wire;
use crate::NotificationEffect;
use crate::keymap::{FileOpener, SurfaceOwner};
use crate::link_policy::LinkLocation;

/// A host whose keymap holds `rule` and whose second session carries main pane `L` and split `R`.
fn opener_host(rule: &str) -> (Host, FileOpener, Uuid) {
    let mut host = Host::new(1);
    host.write("keymap.conf", rule);
    let reload = host
        .fixture
        .send(Command::Keymap(KeymapCmd::Reload), None, Args::default());
    assert!(reload.ok, "{reload:?}");
    let opener = host.fixture.core.keymap().openers()[0].clone();
    let session = host.fixture.sessions[1];
    let state = host.fixture.store_mut().unwrap().session_mut(session).unwrap();
    state.surface.replace(Box::new(FakeSurface::new("L")));
    state.split_surface.replace(Box::new(FakeSurface::new("R")));
    (host, opener, session)
}

fn at(path: &str, line: Option<i64>) -> LinkLocation {
    LinkLocation {
        path: path.to_owned(),
        line,
    }
}

fn pane(session: Uuid, token: &str) -> SurfaceOwner {
    SurfaceOwner::Pane {
        session,
        token: token.to_owned(),
    }
}

fn opener_events(host: &mut Host) -> Vec<ControlEvent> {
    let _ = host.fixture.core.commit();
    let run = wire(host.fixture.core.events().ring().run());
    let response = host.fixture.core.dispatch(&Request {
        cmd: "events.read".parse().unwrap(),
        target: None,
        args: Some(Args {
            after: Some("0".into()),
            run: Some(run),
            ..Args::default()
        }),
    });
    assert!(response.ok, "{response:?}");
    let result: ngterm_proto::ControlResult = serde_json::from_value(response.result.unwrap()).unwrap();
    result
        .events
        .unwrap()
        .items
        .into_iter()
        .filter(|event| event.kind == EventKind::OpenerRun)
        .collect()
}

fn launched_env(host: &Host, key: &str) -> Option<String> {
    let launches = host.launcher.launches();
    let launch = launches.last()?;
    launch
        .env
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.clone())
}

/// `$AGT_LINE` is the line the click named, and is set and empty without one, so a value the app itself inherited never
/// reaches the rule.
#[test]
fn an_open_rule_gets_the_clicked_line_or_an_empty_one() {
    let (mut host, opener, session) = opener_host("open *.md view\n");
    for (line, expected) in [(Some(12), "12"), (None, "")] {
        let location = at("/tmp/a b.md", line);
        assert_eq!(
            host.fixture.core.run_opener(&opener, &location, &pane(session, "R")),
            None
        );
        assert_eq!(launched_env(&host, "AGT_PATH").as_deref(), Some("/tmp/a b.md"));
        assert_eq!(launched_env(&host, "AGT_LINE").as_deref(), Some(expected));
    }
    let paths: Vec<_> = opener_events(&mut host)
        .into_iter()
        .map(|event| event.payload.path)
        .collect();
    assert_eq!(paths, [Some("/tmp/a b.md".to_owned()), Some("/tmp/a b.md".to_owned())]);
}

/// Upstream's `testAnOpenRuleRunsItsTextVerbatimFromHomeWithTheClickedPaneInItsEnvironment`.
#[test]
fn an_open_rule_runs_its_text_verbatim_from_home_with_the_clicked_pane_in_its_environment() {
    let shell = r#"printf '%s|%s' "$AGT_PATH" {AGT_SESSION_NAME}"#;
    let (mut host, opener, session) = opener_host(&format!("open *.md {}\n", shell.replace('{', "${")));
    assert_eq!(
        host.fixture
            .core
            .run_opener(&opener, &at("/tmp/a b.md", None), &pane(session, "R")),
        None
    );
    let launches = host.launcher.launches();
    let [launch] = launches.as_slice() else {
        panic!("{launches:?}")
    };
    let expected = ngterm_host::ShellCommand::new(&opener.command.command);
    assert_eq!(
        (&launch.program, &launch.args, &launch.raw_tail),
        (&expected.program, &expected.args, &expected.raw_tail)
    );
    assert!(opener.command.command.contains("${AGT_SESSION_NAME}"));
    let home = host.fixture.core.library().home().to_owned();
    assert_eq!(launch.cwd.as_deref(), Some(std::path::Path::new(&home)));
    assert_eq!(launched_env(&host, "AGT_PATH").as_deref(), Some("/tmp/a b.md"));
    assert_eq!(launched_env(&host, "AGT_PANE").as_deref(), Some("right"));
    assert_eq!(launched_env(&host, "AGT_PANE_ID").as_deref(), Some("R"));
    assert_eq!(launched_env(&host, "AGT_SESSION_ID"), Some(wire(session)));
    assert_eq!(launched_env(&host, "AGT_SELECTION").as_deref(), Some(""));
    let separator = if cfg!(windows) { ';' } else { ':' };
    assert_eq!(
        launched_env(&host, "PATH"),
        Some(format!("/opt/ngterm/bin{separator}/usr/bin:/bin"))
    );
}

/// The rest of upstream's `testAnOpenRuleRunsItsTextVerbatimFromHomeWithTheClickedPaneInItsEnvironment`: the event.
#[test]
fn a_started_rule_reports_opener_run_for_the_clicked_pane() {
    let (mut host, opener, session) = opener_host("open *.md view\n");
    let window = host.fixture.window;
    assert_eq!(
        host.fixture
            .core
            .run_opener(&opener, &at("/tmp/a b.md", None), &pane(session, "R")),
        None
    );
    let events = opener_events(&mut host);
    let [event] = events.as_slice() else {
        panic!("{events:?}")
    };
    assert_eq!(event.session, Some(wire(session)));
    assert_eq!(event.window, Some(wire(window)));
    assert!(event.workspace.is_some());
    assert_eq!(event.payload.path.as_deref(), Some("/tmp/a b.md"));
    assert_eq!(event.payload.selector.as_deref(), Some("*.md"));
    assert_eq!(event.payload.pane.as_deref(), Some("right"));
    assert_eq!(event.payload.host, None);
    assert!(event.payload.name.is_some());
}

/// Upstream's `testAScratchClickRunsWithTheScratchContext`.
#[test]
fn a_scratch_click_runs_with_the_scratch_context() {
    let (mut host, opener, session) = opener_host("open *.md view\n");
    let state = host.fixture.store_mut().unwrap().session_mut(session).unwrap();
    state.scratch_surface.replace(Box::new(FakeSurface::new("S")));
    assert_eq!(
        host.fixture
            .core
            .run_opener(&opener, &at("/tmp/a.md", None), &pane(session, "S")),
        None
    );
    assert_eq!(launched_env(&host, "AGT_PANE").as_deref(), Some("scratch"));
    assert_eq!(opener_events(&mut host)[0].payload.pane.as_deref(), Some("scratch"));
}

/// Upstream's `testAMissingRendererReportsThroughTheCommandFailurePath`.
#[test]
fn a_failing_rule_reports_through_the_command_failure_path() {
    let (mut host, opener, session) = opener_host("open *.md --error-hud missing-renderer\n");
    host.fixture.core.set_hud_body_dir(host.dir.path().join("bodies"));
    assert_eq!(
        host.fixture
            .core
            .run_opener(&opener, &at("/tmp/a.md", None), &pane(session, "L")),
        None
    );
    let pid = host.launcher.running()[0];
    host.launcher.finish(
        pid,
        ProcessExit {
            status: 127,
            stderr_tail: b"not found\n".to_vec(),
            stdin_failure: None,
        },
    );
    host.drain();
    let banners: Vec<String> = host
        .fixture
        .core
        .take_notifications()
        .into_iter()
        .filter_map(|effect| match effect {
            NotificationEffect::App { body, .. } => Some(body),
            _ => None,
        })
        .collect();
    assert_eq!(banners, ["*.md (exit 127)"]);
    let state = host.fixture.store().session(session).unwrap();
    let hud = state.overlay.hud.as_ref().expect("the failure panel");
    assert_eq!(hud.spec.message, "*.md: exit 127");
}

/// Upstream's `testARuleForAClickedPaneNoSessionHoldsRunsNothing` and `testAClickFromAClosedSplitStillRetainedRunsNothing`.
#[test]
fn a_click_from_a_pane_no_session_holds_runs_nothing() {
    let (mut host, opener, session) = opener_host("open *.md view\n");
    for owner in [pane(session, "closed-split"), pane(Uuid::new_v4(), "L")] {
        assert_eq!(
            host.fixture.core.run_opener(&opener, &at("/tmp/a.md", None), &owner),
            Some("the clicked pane is gone".to_owned())
        );
    }
    assert!(host.launcher.launches().is_empty());
    assert!(opener_events(&mut host).is_empty());
}

#[test]
fn a_rule_that_cannot_launch_emits_no_event() {
    let (mut host, opener, session) = opener_host("open *.md view\n");
    host.launcher.fail_with(Some(std::io::ErrorKind::NotFound));
    let refusal = host
        .fixture
        .core
        .run_opener(&opener, &at("/tmp/a.md", None), &pane(session, "L"));
    assert!(refusal.is_some());
    assert!(opener_events(&mut host).is_empty());
}

/// Upstream's `sessionlessPane` for a click in a program overlay: the pane underneath names the rule's context.
#[test]
fn an_overlay_click_runs_with_the_pane_under_the_overlay() {
    let (mut host, opener, session) = opener_host("open *.md view\n");
    let response = host.fixture.session(
        ngterm_proto::command::SessionCmd::OverlayOpen,
        Some(&wire(session)),
        super::args(|a| a.command = Some("exec cat".into())),
    );
    assert!(response.ok, "{response:?}");
    let generation = host.fixture.store().session(session).unwrap().overlay.generation;
    let owner = SurfaceOwner::Overlay {
        session,
        generation,
        pane: false,
    };
    assert_eq!(
        host.fixture.core.run_opener(&opener, &at("/tmp/a.md", None), &owner),
        None
    );
    assert_eq!(launched_env(&host, "AGT_PANE").as_deref(), Some("left"));
    assert_eq!(launched_env(&host, "AGT_PANE_ID").as_deref(), Some("L"));
    let stale = SurfaceOwner::Overlay {
        session,
        generation: generation + 1,
        pane: false,
    };
    assert!(
        host.fixture
            .core
            .run_opener(&opener, &at("/tmp/a.md", None), &stale)
            .is_some()
    );
}
