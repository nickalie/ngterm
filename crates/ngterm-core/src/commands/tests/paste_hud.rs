//! The panel over a pasting session's row (upstream's `ControlServerPasteTransferTests`' HUD cases): the copy's
//! progress, closed once the paste is in, and the reason a paste inserted nothing, else a banner.

use super::{Fixture, args, wire};
use crate::commands::notify::NotificationEffect;
use crate::hud::HudSpec;
use crate::paste_transfer::PasteNotice;

fn panel(fixture: &Fixture) -> Option<HudSpec> {
    fixture
        .store()
        .session(fixture.sessions[0])
        .and_then(|session| session.overlay.effective_hud_spec())
}

fn with_painter(fixture: &mut Fixture) -> tempfile::TempDir {
    let bodies = tempfile::tempdir().unwrap();
    fixture.core.set_hud_body_dir(bodies.path().to_path_buf());
    bodies
}

#[test]
fn a_copy_shows_its_progress_over_the_row_and_closes_once_pasted() {
    let mut fixture = Fixture::new(1);
    let _bodies = with_painter(&mut fixture);
    let session = fixture.sessions[0];
    let copying = PasteNotice::Copying {
        host: "me@box".to_owned(),
    };
    assert!(fixture.core.paste_notice(session, 1, &copying));
    let shown = panel(&fixture).expect("the copy's panel");
    assert_eq!(shown.message, "Paste: copying to me@box");
    assert!(shown.spinner.is_some());
    // upstream's `remoteAttachProgressSeconds`: a soft-closed session drops the panel
    assert_eq!(shown.hide_after, Some(30.0));

    assert!(fixture.core.paste_notice(session, 1, &PasteNotice::Done));
    assert_eq!(panel(&fixture), None);
}

#[test]
fn a_failed_paste_shows_the_reason_in_a_timed_panel() {
    let mut fixture = Fixture::new(1);
    let _bodies = with_painter(&mut fixture);
    let session = fixture.sessions[0];
    let failed = PasteNotice::Failed("too large to paste (limit 100 MB)".to_owned());
    assert!(fixture.core.paste_notice(session, 1, &failed));
    let expected = HudSpec {
        hide_after: Some(5.0),
        ..HudSpec::new("Paste: too large to paste (limit 100 MB)")
    };
    assert_eq!(panel(&fixture), Some(expected));
    // a later Done closes only the copy's own panel, never the error
    assert!(fixture.core.paste_notice(session, 1, &PasteNotice::Done));
    assert!(panel(&fixture).is_some());
}

fn banners(fixture: &mut Fixture) -> Vec<String> {
    fixture
        .core
        .take_notifications()
        .into_iter()
        .filter_map(|effect| match effect {
            NotificationEffect::App { title, body, .. } => Some(format!("{title}|{body}")),
            _ => None,
        })
        .collect()
}

fn copying(host: &str) -> PasteNotice {
    PasteNotice::Copying { host: host.to_owned() }
}

/// Two pastes copy in one row (two panes): the second opens no panel over the first's, and neither end closes a panel
/// the other paste owns (upstream's `RemoteAttachHud.open`).
#[test]
fn a_second_copy_in_a_row_leaves_the_first_ones_panel() {
    let mut fixture = Fixture::new(1);
    let _bodies = with_painter(&mut fixture);
    let session = fixture.sessions[0];
    fixture.core.take_notifications();
    assert!(fixture.core.paste_notice(session, 1, &copying("a@box")));
    assert!(fixture.core.paste_notice(session, 2, &copying("b@box")));
    assert_eq!(panel(&fixture).unwrap().message, "Paste: copying to a@box");
    assert!(fixture.core.paste_notice(session, 2, &PasteNotice::Done));
    assert_eq!(panel(&fixture).unwrap().message, "Paste: copying to a@box");
    let failed = PasteNotice::Failed("b failed".to_owned());
    assert!(fixture.core.paste_notice(session, 3, &failed));
    assert_eq!(panel(&fixture).unwrap().message, "Paste: copying to a@box");
    assert_eq!(banners(&mut fixture), ["Command failed|Paste (b failed)"]);
    assert!(fixture.core.paste_notice(session, 1, &PasteNotice::Done));
    assert_eq!(panel(&fixture), None);
}

/// A copy's failure takes the place of its own panel, and a later copy covers that error panel.
#[test]
fn a_failed_copy_replaces_its_panel_and_a_new_copy_covers_the_error() {
    let mut fixture = Fixture::new(1);
    let _bodies = with_painter(&mut fixture);
    let session = fixture.sessions[0];
    fixture.core.take_notifications();
    assert!(fixture.core.paste_notice(session, 1, &copying("a@box")));
    let failed = PasteNotice::Failed("ssh failed".to_owned());
    assert!(fixture.core.paste_notice(session, 1, &failed));
    assert_eq!(panel(&fixture).unwrap().message, "Paste: ssh failed");
    assert!(banners(&mut fixture).is_empty());
    assert!(fixture.core.paste_notice(session, 2, &copying("a@box")));
    assert_eq!(panel(&fixture).unwrap().message, "Paste: copying to a@box");
}

/// A copy opens no panel over a HUD that another caller shows.
#[test]
fn a_copy_leaves_another_callers_hud() {
    let mut fixture = Fixture::new(1);
    let _bodies = with_painter(&mut fixture);
    let session = fixture.sessions[0];
    let response = fixture.core.dispatch(&ngterm_proto::Request {
        cmd: ngterm_proto::Command::Session(ngterm_proto::command::SessionCmd::HudOpen),
        target: Some(wire(session)),
        args: Some(args(|a| a.message = Some("build running".to_owned()))),
    });
    assert!(response.ok, "{response:?}");
    assert!(fixture.core.paste_notice(session, 1, &copying("a@box")));
    assert_eq!(panel(&fixture).unwrap().message, "build running");
    assert!(fixture.core.paste_notice(session, 1, &PasteNotice::Done));
    assert_eq!(panel(&fixture).unwrap().message, "build running");
}

#[test]
fn a_failure_with_no_panel_to_open_is_a_banner() {
    let mut fixture = Fixture::new(1);
    let session = fixture.sessions[0];
    fixture.core.take_notifications();
    assert!(
        fixture
            .core
            .paste_notice(session, 1, &PasteNotice::Failed("nothing to paste".to_owned()))
    );
    assert_eq!(banners(&mut fixture), ["Command failed|Paste (nothing to paste)"]);
}

#[test]
fn a_session_with_no_window_shows_nothing() {
    let mut fixture = Fixture::new(1);
    assert!(!fixture.core.paste_notice(uuid::Uuid::new_v4(), 1, &PasteNotice::Done));
}

/// Every action's error panel is one a later action may cover, as upstream's shared `RemoteAttachHud.failed` is: a
/// paste covers an End Session error, and an action's error covers a paste's error but not its running copy.
#[test]
fn an_actions_error_panel_is_covered_and_a_running_copy_is_not() {
    let mut fixture = Fixture::new(1);
    let _bodies = with_painter(&mut fixture);
    let session = fixture.sessions[0];
    let window = fixture.window;
    fixture.core.take_notifications();
    fixture
        .core
        .action_failed("End Session", window, Some(session), "ssh failed");
    assert_eq!(panel(&fixture).unwrap().message, "End Session: ssh failed");
    assert!(fixture.core.paste_notice(session, 1, &copying("a@box")));
    assert_eq!(panel(&fixture).unwrap().message, "Paste: copying to a@box");

    fixture
        .core
        .action_failed("End Session", window, Some(session), "still down");
    assert_eq!(panel(&fixture).unwrap().message, "Paste: copying to a@box");
    assert_eq!(banners(&mut fixture), ["Command failed|End Session (still down)"]);

    let failed = PasteNotice::Failed("ssh failed".to_owned());
    assert!(fixture.core.paste_notice(session, 1, &failed));
    fixture
        .core
        .action_failed("End Session", window, Some(session), "still down");
    assert_eq!(panel(&fixture).unwrap().message, "End Session: still down");
    assert!(banners(&mut fixture).is_empty());
}

#[test]
fn an_action_with_no_session_names_its_reason_on_one_line_in_a_banner() {
    let mut fixture = Fixture::new(1);
    let window = fixture.window;
    fixture.core.take_notifications();
    fixture.core.action_failed(
        "End Session",
        window,
        None,
        "Connection reset by peer\r\n\u{1b}[31mConnection reset by 127.0.0.1 port 40561\u{1b}[0m",
    );
    assert_eq!(
        banners(&mut fixture),
        ["Command failed|End Session (Connection reset by peer Connection reset by 127.0.0.1 port 40561)"]
    );
}
