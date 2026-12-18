//! A desktop Live scratch in a live session of its own (upstream's `AppStoreLiveScratchTests`, the Live scratch cases of
//! `ControlServerScratchTests` and `SnapshotRoundTripTests`): its launch, its record and its end over a
//! [`FakeSessionHost`], the claims, the layout and the tree that name it, and its lead.

use ngterm_host::fakes::FakeSurface;
use ngterm_proto::Command;
use ngterm_proto::command::SessionCmd;
use serde_json::json;
use uuid::Uuid;

use super::live::{Live, live, live_with, report};
use super::remote::node;
use super::{args, failure, wire};
use crate::live::daemon_name;
use crate::live::inventory::PaneRole;
use crate::model::NewSession;
use crate::pane_env::uuid_string;
use crate::persist::RestoreMode;
use crate::restore::mode::RestoreLaunchDecision;

/// Records `identity` as the first session's Live scratch, as its first launch does.
fn record(live: &mut Live, identity: Uuid) {
    let session = live.session;
    live.fixture.store_mut().unwrap().record_live_scratch(session, identity);
}

/// Puts a shown scratch terminal carrying `token` in the first session's slot; a live one attaches its live session.
fn mount(live: &mut Live, token: &str, live_session: bool) {
    let session = live.session;
    let found = live.fixture.store_mut().unwrap().session_mut(session).unwrap();
    found.scratch_active = true;
    found
        .scratch_surface
        .replace(Box::new(FakeSurface::new(token).with_live_session(live_session)));
}

fn saved(live: &Live) -> Option<Uuid> {
    live.fixture
        .store()
        .session(live.session)
        .unwrap()
        .live_scratch_identity
}

/// The first session's Live scratch as its window's snapshot saves it.
fn snapshotted(live: &Live) -> Option<Uuid> {
    let snapshot = live.fixture.store().snapshot();
    let found = snapshot
        .workspaces
        .iter()
        .flat_map(|workspace| &workspace.sessions)
        .find(|found| found.id == live.session);
    found.unwrap().scratch_pane_identity
}

/// The names the session host was asked to end, after the next commit ran the finalizer.
fn ended(live: &mut Live) -> Vec<String> {
    let _ = live.fixture.core.commit();
    live.host.kills().into_iter().map(|(name, _)| name).collect()
}

#[test]
fn a_live_launch_attaches_the_scratch_to_its_own_live_session_and_records_it() {
    let mut live = live();

    let (identity, seed) = live
        .fixture
        .core
        .live_scratch_launch(live.session, Some("htop"))
        .unwrap();

    assert!(seed.live);
    assert_eq!(seed.attach.unwrap().session, daemon_name(identity));
    let attach_line = seed.command.unwrap();
    assert!(
        attach_line.contains(&daemon_name(identity)) && attach_line.contains("htop"),
        "{attach_line}"
    );
    assert_eq!(saved(&live), Some(identity));
    assert_eq!(snapshotted(&live), Some(identity));
    let found = live.fixture.store().session(live.session).unwrap();
    assert_eq!(
        found.locally_managed_pane_identities(),
        [found.pane_identity, identity],
        "the scratch's live session is this instance's"
    );
}

#[test]
fn a_launch_adopts_the_saved_scratch() {
    let mut live = live();
    let identity = Uuid::new_v4();
    record(&mut live, identity);

    let (adopted, _) = live.fixture.core.live_scratch_launch(live.session, None).unwrap();

    assert_eq!(adopted, identity);
}

#[test]
fn outside_live_a_launch_that_did_not_request_it_forgets_the_saved_scratch() {
    let mut live = live_with(0, RestoreMode::None);
    let identity = Uuid::new_v4();
    record(&mut live, identity);

    assert!(live.fixture.core.live_scratch_launch(live.session, None).is_none());

    assert_eq!(saved(&live), None);
    assert!(
        ended(&mut live).is_empty(),
        "forgotten, not ended: the launch reap decides"
    );
}

#[test]
fn a_requested_live_fallback_runs_a_plain_shell_and_keeps_the_saved_scratch() {
    let mut live = live();
    let identity = Uuid::new_v4();
    record(&mut live, identity);
    live.fixture.core.set_restore_launch(RestoreLaunchDecision::new(
        RestoreMode::Live,
        Some("no session server".into()),
    ));

    assert!(live.fixture.core.live_scratch_launch(live.session, None).is_none());

    assert_eq!(saved(&live), Some(identity));
}

#[test]
fn a_launch_on_broken_settings_runs_a_plain_shell_and_keeps_the_saved_scratch() {
    let mut live = live();
    let identity = Uuid::new_v4();
    record(&mut live, identity);
    live.fixture.core.set_restore_launch(
        RestoreLaunchDecision::new(RestoreMode::None, None)
            .with_mode_unknown(Some("settings.json could not be decoded".into())),
    );

    assert!(live.fixture.core.live_scratch_launch(live.session, None).is_none());

    assert_eq!(saved(&live), Some(identity));
}

#[test]
fn a_remote_row_records_no_scratch_and_runs_none_live() {
    let mut live = live();
    let workspace = live.fixture.store().workspaces()[0].id();
    let remote = live
        .fixture
        .store_mut()
        .unwrap()
        .add_session(
            workspace,
            NewSession {
                remote_host: Some("buildbox".into()),
                ..NewSession::at_cwd("/a")
            },
        )
        .unwrap();

    live.fixture
        .store_mut()
        .unwrap()
        .record_live_scratch(remote, Uuid::new_v4());

    let found = live.fixture.store().session(remote).unwrap();
    assert_eq!(found.live_scratch_identity, None);
    assert!(live.fixture.core.live_scratch_launch(remote, None).is_none());
}

#[test]
fn closing_a_live_scratch_ends_and_forgets_its_live_session() {
    let mut live = live();
    let identity = Uuid::new_v4();
    record(&mut live, identity);
    mount(&mut live, &uuid_string(identity), true);

    assert!(live.fixture.store_mut().unwrap().close_scratch(live.session, true));

    assert_eq!(ended(&mut live), [daemon_name(identity)]);
    assert_eq!(saved(&live), None);
    assert!(
        !live
            .fixture
            .store()
            .session(live.session)
            .unwrap()
            .scratch_surface
            .is_present()
    );
    assert_eq!(snapshotted(&live), None);
}

#[test]
fn closing_a_restored_scratch_with_no_terminal_keeps_its_live_session() {
    let mut live = live();
    let identity = Uuid::new_v4();
    record(&mut live, identity);

    assert!(!live.fixture.store_mut().unwrap().close_scratch(live.session, true));

    assert!(ended(&mut live).is_empty());
    assert_eq!(saved(&live), Some(identity));
}

#[test]
fn a_fallback_scratch_shell_leaves_the_kept_live_session_alone() {
    let mut live = live();
    let identity = Uuid::new_v4();
    record(&mut live, identity);
    mount(&mut live, &uuid_string(Uuid::new_v4()), false);

    assert!(live.fixture.store_mut().unwrap().close_scratch(live.session, true));

    assert!(ended(&mut live).is_empty());
    assert_eq!(saved(&live), Some(identity));
}

#[test]
fn replacing_ends_the_saved_live_session_whatever_the_terminal_runs() {
    for terminal in [None, Some(false), Some(true)] {
        let mut live = live();
        let identity = Uuid::new_v4();
        record(&mut live, identity);
        match terminal {
            Some(true) => mount(&mut live, &uuid_string(identity), true),
            Some(false) => mount(&mut live, &uuid_string(Uuid::new_v4()), false),
            None => {}
        }

        assert!(live.fixture.store_mut().unwrap().replace_scratch(live.session, true));

        assert_eq!(ended(&mut live), [daemon_name(identity)], "{terminal:?}: ended once");
        assert_eq!(saved(&live), None);
        let found = live.fixture.store().session(live.session).unwrap();
        assert!(!found.scratch_active && !found.scratch_surface.is_present());
    }
}

#[test]
fn replacing_with_no_scratch_at_all_does_nothing() {
    let mut live = live();

    assert!(!live.fixture.store_mut().unwrap().replace_scratch(live.session, true));

    assert!(ended(&mut live).is_empty());
}

#[test]
fn forgetting_a_saved_scratch_drops_it_without_ending_it() {
    let mut live = live();
    record(&mut live, Uuid::new_v4());

    live.fixture.store_mut().unwrap().forget_saved_scratch(live.session);

    assert_eq!(saved(&live), None);
    assert!(ended(&mut live).is_empty());
}

#[test]
fn closing_the_session_ends_its_scratchs_live_session_once_and_forgets_its_lead() {
    let mut live = live();
    let (identity, _) = live.fixture.core.live_scratch_launch(live.session, None).unwrap();
    let token = uuid_string(identity);
    mount(&mut live, &token, true);
    let nonce = scratch_nonce(&mut live, identity);
    assert!(report(&mut live, &token, &nonce, "leader", 1));
    assert_eq!(live.fixture.core.pane_lead(&token), Some("leader"));

    let session = live.session;
    live.fixture.store_mut().unwrap().close_session(session);

    let ended = ended(&mut live);
    assert_eq!(ended.iter().filter(|name| **name == daemon_name(identity)).count(), 1);
    assert!(ended.contains(&daemon_name(live.left)));
    assert_eq!(live.fixture.core.pane_lead(&token), None);
}

/// The nonce of the Live scratch's attachment, which its launch began.
fn scratch_nonce(live: &mut Live, identity: Uuid) -> String {
    live.fixture.core.live.leads.nonce(identity).unwrap().to_owned()
}

/// Upstream's `ControlServerScratchTests.testACommandReplacesARestoredLiveScratchsDaemon`.
#[test]
fn a_command_replaces_a_restored_live_scratch_with_a_new_live_session() {
    let mut live = live();
    let restored = Uuid::new_v4();
    record(&mut live, restored);
    let target = wire(live.session);

    let shown = live.fixture.send(
        Command::Session(SessionCmd::Scratch),
        Some(&target),
        args(|a| {
            a.mode = Some("on".into());
            a.command = Some("htop".into());
        }),
    );

    assert!(shown.ok, "{shown:?}");
    assert_eq!(ended(&mut live), [daemon_name(restored)]);
    let found = live.fixture.store_mut().unwrap().session_mut(live.session).unwrap();
    assert!(found.scratch_active);
    assert_eq!(found.live_scratch_identity, None);
    let command = found.scratch_command.take();
    assert_eq!(command.as_deref(), Some("htop"));
    let (fresh, seed) = live
        .fixture
        .core
        .live_scratch_launch(live.session, command.as_deref())
        .unwrap();
    assert_ne!(fresh, restored);
    assert!(seed.command.unwrap().contains("htop"));
}

#[test]
fn the_claims_count_the_live_scratch_as_a_pane() {
    let mut live = live();
    let identity = Uuid::new_v4();
    record(&mut live, identity);

    let walk = live.fixture.core.pane_claims();

    assert!(walk.complete);
    let scratch = walk
        .claims
        .iter()
        .find(|claim| claim.pane_identity == identity)
        .unwrap();
    assert_eq!(scratch.pane, PaneRole::Scratch);
    assert_eq!(scratch.session_id, live.session);
    assert_eq!(<&str>::from(scratch.pane), "scratch");
}

#[test]
fn the_tree_and_the_layout_name_the_live_scratch_from_its_record_to_its_end() {
    let mut live = live();
    let session = live.session;
    let layout = |live: &Live| {
        crate::remote::presentation_layout(live.fixture.store().session(session).unwrap(), None)
            .map(|layout| (layout.scratch, layout.scratch_shown))
    };
    assert_eq!(layout(&live), Some((None, Some(false))));
    assert!(node(&mut live.fixture, session).get("scratchPaneID").is_none());

    let identity = Uuid::new_v4();
    record(&mut live, identity);
    assert_eq!(layout(&live), Some((Some(identity), Some(false))));
    mount(&mut live, &uuid_string(identity), true);
    assert_eq!(layout(&live), Some((Some(identity), Some(true))));
    assert_eq!(
        node(&mut live.fixture, session)["scratchPaneID"],
        json!(uuid_string(identity))
    );

    live.fixture.store_mut().unwrap().replace_scratch(session, true);

    assert_eq!(layout(&live), Some((None, Some(false))));
    assert!(node(&mut live.fixture, session).get("scratchPaneID").is_none());
}

#[test]
fn a_live_scratch_is_led_like_a_pane() {
    let mut live = live();
    let target = wire(live.session);
    let lead = |pane: &str| args(|a| a.pane = Some(pane.into()));
    let (identity, _) = live.fixture.core.live_scratch_launch(live.session, None).unwrap();
    let token = uuid_string(identity);
    mount(&mut live, &token, true);
    assert_eq!(
        live.fixture.session(SessionCmd::Lead, Some(&target), lead("scratch")),
        failure("pane has no lead to take")
    );
    live.split();
    assert_eq!(
        live.fixture.session(SessionCmd::Lead, Some(&target), lead("right")),
        failure("pane has no lead to take"),
        "each pane answers for its own lead"
    );
    let nonce = scratch_nonce(&mut live, identity);

    assert!(report(&mut live, &token, &nonce, "follower", 1));
    assert!(live.fixture.core.pane_lead_cover(&token).is_some());
    assert!(
        live.fixture
            .session(SessionCmd::Lead, Some(&target), lead("scratch"))
            .ok
    );

    let replacements = live.fixture.core.take_pane_replacements();
    assert_eq!(replacements.len(), 1);
    assert_eq!(replacements[0].token, token);
    assert_eq!(replacements[0].attach.as_ref().unwrap().session, daemon_name(identity));
}

#[test]
fn a_plain_scratch_has_no_lead() {
    let mut live = live();
    mount(&mut live, &uuid_string(Uuid::new_v4()), false);
    let target = wire(live.session);

    assert_eq!(
        live.fixture.session(
            SessionCmd::Lead,
            Some(&target),
            args(|a| a.pane = Some("scratch".into()))
        ),
        failure("the scratch terminal has no lead")
    );
}
