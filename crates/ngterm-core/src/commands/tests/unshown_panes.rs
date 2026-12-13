//! A session restored by a Live relaunch that no window has shown yet: its panes have no terminal, and its running live
//! sessions take mail, typed text and reads for them until it is shown (`Core::unshown_daemon`).

use ngterm_proto::command::{MsgCmd, SessionCmd, SurfaceCmd};
use ngterm_proto::{Args, Command, ControlResult, Response};

use super::live::{Live, live, live_with};
use super::{args, wire};
use crate::live::daemon_name;
use crate::persist::RestoreMode;

const LEADER: i32 = 100;

/// The fixture's main pane loses its terminal and its live session shows `screen` over `scrollback`.
fn unshown(mode: RestoreMode, running: bool) -> Live {
    let live = live_with(0, mode);
    live.probe.set_realized(false);
    let name = daemon_name(live.left);
    live.host.insert(&name, "$ top\nrow two\n");
    live.host.set_scrollback(&name, "older\n");
    if running {
        live.host.set_record(&name, Some(0), Some(LEADER), None);
    }
    live
}

fn session(live: &mut Live, cmd: SessionCmd, edit: impl FnOnce(&mut Args)) -> Response {
    let target = wire(live.session);
    live.fixture.session(cmd, Some(&target), args(edit))
}

fn result(response: Response) -> ControlResult {
    assert!(response.ok, "{response:?}");
    serde_json::from_value(response.result.unwrap()).unwrap()
}

fn typed(live: &Live) -> Vec<u8> {
    live.host.session(&daemon_name(live.left)).unwrap().typed
}

#[test]
fn typed_text_goes_to_the_live_session_of_a_pane_with_no_terminal() {
    let mut live = unshown(RestoreMode::Live, true);
    let answer = result(session(&mut live, SessionCmd::Type, |a| {
        a.text = Some("ls -l".to_owned());
    }));
    assert_eq!(answer.pane.as_deref(), Some("left"));
    assert_eq!(typed(&live), b"ls -l");
    let by_id = wire(live.left);
    let answer = result(session(&mut live, SessionCmd::Type, |a| {
        (a.text, a.pane_id) = (Some("x".to_owned()), Some(by_id));
    }));
    assert_eq!(answer.pane.as_deref(), Some("left"));
    assert_eq!(typed(&live), b"ls -lx");
}

#[test]
fn text_reads_the_live_session_of_a_pane_with_no_terminal() {
    let mut live = unshown(RestoreMode::Live, true);
    let screen = result(session(&mut live, SessionCmd::Text, |_| {}));
    assert_eq!(screen.text.as_deref(), Some("$ top\nrow two\n"));
    assert_eq!(screen.pane.as_deref(), Some("left"));
    let all = result(session(&mut live, SessionCmd::Text, |a| a.all = Some(true)));
    assert_eq!(all.text.as_deref(), Some("older\n$ top\nrow two\n"));
    let last = result(session(&mut live, SessionCmd::Text, |a| a.lines = Some(1)));
    assert_eq!(last.text.as_deref(), Some("row two"));
}

#[test]
fn the_cursor_reads_the_live_session_of_a_pane_with_no_terminal() {
    let mut live = unshown(RestoreMode::Live, true);
    let (target, pane) = (wire(live.session), wire(live.left));
    let by_id = live.fixture.send(
        Command::Surface(SurfaceCmd::Cursor),
        Some(&target),
        args(|a| a.pane_id = Some(pane)),
    );
    assert_eq!(result(by_id).cursor.map(|cursor| cursor.column), Some(0));
    let surface = format!("surface:{target}:primary");
    let by_surface = live
        .fixture
        .send(Command::Surface(SurfaceCmd::Cursor), Some(&surface), args(|_| {}));
    assert_eq!(result(by_surface).cursor.map(|cursor| cursor.column), Some(0));
}

#[test]
fn mail_reaches_a_pane_with_no_terminal_while_its_live_session_runs() {
    let mut live = unshown(RestoreMode::Live, true);
    let address = format!("{}:{}", wire(live.session), wire(live.left));
    let response = live.fixture.send(
        Command::Msg(MsgCmd::Send),
        None,
        args(|a| (a.body, a.recipients) = (Some("hi".to_owned()), Some(vec![address.clone()]))),
    );
    assert_eq!(result(response).delivered, Some(vec![address]));
}

#[test]
fn a_pane_with_no_terminal_and_no_running_live_session_is_not_realized() {
    for (mode, running) in [(RestoreMode::Live, false), (RestoreMode::None, true)] {
        let mut live = unshown(mode, running);
        let text = session(&mut live, SessionCmd::Text, |_| {});
        assert_eq!(
            text.error.as_deref(),
            Some("session not realized"),
            "{mode:?} {running}"
        );
        let typed_right = session(&mut live, SessionCmd::Type, |a| {
            (a.text, a.pane) = (Some("x".to_owned()), Some("right".to_owned()));
        });
        assert_eq!(typed_right.error.as_deref(), Some("session has no split pane"));
        assert!(typed(&live).is_empty(), "{mode:?} {running}");
    }
}

#[test]
fn a_realized_pane_reads_its_own_terminal_not_its_live_session() {
    let mut live = live();
    let name = daemon_name(live.left);
    live.host.insert(&name, "daemon screen\n");
    live.host.set_record(&name, Some(1), Some(LEADER), None);
    live.probe.set_lines(["own terminal"]);
    let screen = result(session(&mut live, SessionCmd::Text, |_| {}));
    assert_eq!(screen.text.as_deref(), Some("own terminal"));
    assert!(
        result(session(&mut live, SessionCmd::Type, |a| a.text = Some("y".to_owned())))
            .pane
            .is_some()
    );
    assert!(typed(&live).is_empty());
    assert_eq!(live.probe.typed(), ["y"]);
}
