//! The panel over a pasting session's row (upstream's `ControlServerPasteTransferTests`' HUD cases): the copy's
//! progress, closed once the paste is in, and the reason a paste inserted nothing, else a banner.

use super::Fixture;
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
    assert!(fixture.core.paste_notice(session, &copying));
    let shown = panel(&fixture).expect("the copy's panel");
    assert_eq!(shown.message, "Paste: copying to me@box");
    assert!(shown.spinner.is_some());
    // upstream's `remoteAttachProgressSeconds`: a soft-closed session drops the panel
    assert_eq!(shown.hide_after, Some(30.0));

    assert!(fixture.core.paste_notice(session, &PasteNotice::Done));
    assert_eq!(panel(&fixture), None);
}

#[test]
fn a_failed_paste_shows_the_reason_in_a_timed_panel() {
    let mut fixture = Fixture::new(1);
    let _bodies = with_painter(&mut fixture);
    let session = fixture.sessions[0];
    let failed = PasteNotice::Failed("too large to paste (limit 100 MB)".to_owned());
    assert!(fixture.core.paste_notice(session, &failed));
    let expected = HudSpec {
        hide_after: Some(5.0),
        ..HudSpec::new("Paste: too large to paste (limit 100 MB)")
    };
    assert_eq!(panel(&fixture), Some(expected));
    // a later Done closes only the copy's own panel, never the error
    assert!(fixture.core.paste_notice(session, &PasteNotice::Done));
    assert!(panel(&fixture).is_some());
}

#[test]
fn a_failure_with_no_panel_to_open_is_a_banner() {
    let mut fixture = Fixture::new(1);
    let session = fixture.sessions[0];
    fixture.core.take_notifications();
    assert!(
        fixture
            .core
            .paste_notice(session, &PasteNotice::Failed("nothing to paste".to_owned()))
    );
    let banners: Vec<String> = fixture
        .core
        .take_notifications()
        .into_iter()
        .filter_map(|effect| match effect {
            NotificationEffect::App { title, body, .. } => Some(format!("{title}|{body}")),
            _ => None,
        })
        .collect();
    assert_eq!(banners, ["Command failed|Paste (nothing to paste)"]);
}

#[test]
fn a_session_with_no_window_shows_nothing() {
    let mut fixture = Fixture::new(1);
    assert!(!fixture.core.paste_notice(uuid::Uuid::new_v4(), &PasteNotice::Done));
}
