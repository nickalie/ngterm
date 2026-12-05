//! Leads taken back after a relaunch or a reopened window (upstream's `AppStoreAttachedRestoreTests`,
//! `AppStoreLiveScratchTests`, `SurfaceFactorySeedTests` and `ZmxLeadTests` cases of #1082): each save keeps the lead
//! a Live pane held, and its first attach after the launch names that attach without the claim, so the session server
//! gives the lead back from a leader that only filled the vacancy.

use std::path::Path;
use std::sync::Arc;

use ngterm_host::fakes::{FakeSessionHost, FakeSurface};
use ngterm_proto::command::SessionCmd;
use ngterm_proto::{AppIdentity, Command};
use uuid::Uuid;

use super::live::{install, resources};
use super::{args, send, wire};
use crate::model::StatusPane;
use crate::persist::{AppSettings, LibraryPersistence, RestoreMode};
use crate::restore::mode::RestoreLaunchDecision;
use crate::{Core, CoreConfig, CoreState};

const RECLAIM: &str = "NGTERM_LIVE_MANAGED_RECLAIM";

/// One launch of the app over the state in `dir`, its live sessions on a fake host.
struct Launch {
    core: Core,
    _host: Arc<FakeSessionHost>,
    session: Uuid,
    pane: Uuid,
}

fn launch(dir: &Path, resources: &Path, mode: RestoreMode) -> Launch {
    let mut persistence = LibraryPersistence::new(dir);
    let library = persistence.bootstrap("/home/u");
    let mut core = Core::new(
        CoreConfig {
            app: AppIdentity::from_recorded("0.1.0", None),
            capabilities: Vec::new(),
        },
        CoreState {
            library,
            settings: AppSettings {
                restore_mode: Some(mode),
                ..AppSettings::default()
            },
            persistence: Some(persistence),
        },
    );
    let _ = core.commit();
    let host = Arc::new(FakeSessionHost::new());
    install(&mut core, &host, resources, mode);
    let window = core.library().active_window_id().expect("a window");
    let found = core
        .library()
        .store(window)
        .unwrap()
        .sessions()
        .next()
        .expect("a session");
    let (session, pane) = (found.id(), found.pane_identity);
    core.wake_shown_sessions();
    Launch {
        core,
        _host: host,
        session,
        pane,
    }
}

impl Launch {
    /// Spawns the primary pane, its terminal mounted as the frontend does; the attach's lead variables.
    fn spawn(&mut self) -> Vec<(String, String)> {
        let token = wire(self.pane);
        let window = self.core.library().window_holding_session(self.session).unwrap();
        let found = self
            .core
            .library_mut()
            .store_mut(window)
            .and_then(|store| store.session_mut(self.session))
            .unwrap();
        found
            .pane_slot_mut(StatusPane::Left)
            .replace(Box::new(FakeSurface::new(token.clone()).with_live_session(true)));
        let seed = self.core.request_pane_spawn(self.session, &token).expect("a seed");
        seed.env
            .into_iter()
            .filter(|(key, _)| key.starts_with("NGTERM_LIVE_MANAGED"))
            .collect()
    }

    fn report(&mut self, nonce: &str, role: &str) {
        let title = crate::PaneReport::Title(format!("ngterm-live-role;{nonce}:{role}:2"));
        assert!(self.core.report_pane(self.session, &wire(self.pane), &title));
    }

    fn quit(mut self) {
        assert!(self.core.save_all());
    }
}

fn value<'a>(variables: &'a [(String, String)], key: &str) -> Option<&'a str> {
    variables
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.as_str())
}

/// A launch whose pane led under its attach and quit; the attach's nonce.
fn quit_leading(dir: &Path, resources: &Path) -> String {
    let mut first = launch(dir, resources, RestoreMode::Live);
    let variables = first.spawn();
    let nonce = value(&variables, "NGTERM_LIVE_MANAGED").unwrap().to_owned();
    first.report(&nonce, "leader");
    first.quit();
    nonce
}

#[test]
fn a_live_pane_that_led_names_its_attach_on_its_first_attach_after_a_relaunch() {
    let (dir, resources) = (tempfile::tempdir().unwrap(), resources());
    let nonce = quit_leading(dir.path(), resources.path());

    let mut second = launch(dir.path(), resources.path(), RestoreMode::Live);
    let variables = second.spawn();
    assert_eq!(value(&variables, RECLAIM), Some(nonce.as_str()));
    assert_eq!(value(&variables, "NGTERM_LIVE_MANAGED_CLAIM"), None, "never a claim");
    assert_ne!(value(&variables, "NGTERM_LIVE_MANAGED"), Some(nonce.as_str()));

    // the offer is made once: the next attach names nothing
    let again = second.spawn();
    assert_eq!(value(&again, RECLAIM), None);
}

#[test]
fn a_live_pane_that_followed_saves_no_lead() {
    let (dir, resources) = (tempfile::tempdir().unwrap(), resources());
    let mut first = launch(dir.path(), resources.path(), RestoreMode::Live);
    let variables = first.spawn();
    let nonce = value(&variables, "NGTERM_LIVE_MANAGED").unwrap().to_owned();
    first.report(&nonce, "follower");
    first.quit();

    let mut second = launch(dir.path(), resources.path(), RestoreMode::Live);
    assert_eq!(value(&second.spawn(), RECLAIM), None);
}

#[test]
fn a_requested_live_fallback_keeps_the_saved_lead_for_the_next_live_launch() {
    let (dir, resources) = (tempfile::tempdir().unwrap(), resources());
    let nonce = quit_leading(dir.path(), resources.path());

    let mut fallback = launch(dir.path(), resources.path(), RestoreMode::Live);
    fallback.core.set_restore_launch(RestoreLaunchDecision::new(
        RestoreMode::Live,
        Some("no session server".into()),
    ));
    assert_eq!(value(&fallback.spawn(), RECLAIM), None, "a plain shell");
    fallback.quit();

    let mut live = launch(dir.path(), resources.path(), RestoreMode::Live);
    assert_eq!(value(&live.spawn(), RECLAIM), Some(nonce.as_str()));
}

#[test]
fn a_reopened_window_offers_its_saved_leads_again() {
    let (dir, resources) = (tempfile::tempdir().unwrap(), resources());
    let mut launched = launch(dir.path(), resources.path(), RestoreMode::Live);
    let window = launched
        .core
        .library()
        .window_holding_session(launched.session)
        .unwrap();
    let variables = launched.spawn();
    let nonce = value(&variables, "NGTERM_LIVE_MANAGED").unwrap().to_owned();
    launched.report(&nonce, "leader");
    let other = launched.core.library_mut().new_window(None);
    let _ = launched.core.commit();
    launched.core.close_window(window);
    let _ = launched.core.commit();
    assert!(launched.core.library().is_open(other) && !launched.core.library().is_open(window));

    launched.core.open_window(window);
    let _ = launched.core.commit();
    launched.core.wake_shown_sessions();
    assert_eq!(value(&launched.spawn(), RECLAIM), Some(nonce.as_str()));
}

#[test]
fn closing_a_session_after_a_relaunch_forgets_the_leads_it_saved() {
    let (dir, resources) = (tempfile::tempdir().unwrap(), resources());
    let nonce = quit_leading(dir.path(), resources.path());

    let mut second = launch(dir.path(), resources.path(), RestoreMode::Live);
    assert_eq!(second.core.live.leads.pending_reclaim(second.pane), Some(nonce));
    let window = second.core.library().window_holding_session(second.session).unwrap();
    let workspace = second.core.library().store(window).unwrap().workspaces()[0].id();
    // a second row keeps the window when the first closes
    let made = send(
        &mut second.core,
        Command::Session(SessionCmd::New),
        None,
        args(|a| a.workspace = Some(wire(workspace))),
    );
    assert!(made.ok, "{made:?}");
    let closed = send(
        &mut second.core,
        Command::Session(SessionCmd::Close),
        Some(&wire(second.session)),
        args(|_| {}),
    );
    assert!(closed.ok, "{closed:?}");
    second.core.library_mut().finalize_all_pending_closes();
    let _ = second.core.commit();
    assert_eq!(second.core.live.leads.pending_reclaim(second.pane), None);
}

#[test]
fn a_live_scratch_names_its_saved_lead_on_its_first_attach_after_a_relaunch() {
    let (dir, resources) = (tempfile::tempdir().unwrap(), resources());
    let mut first = launch(dir.path(), resources.path(), RestoreMode::Live);
    let (scratch, seed) = first
        .core
        .live_scratch_launch(first.session, None)
        .expect("a Live scratch");
    let nonce = first.core.live.leads.nonce(scratch).unwrap().to_owned();
    assert!(!seed.env.iter().any(|(key, _)| key == RECLAIM));
    first.core.live.leads.apply(
        scratch,
        &crate::live::lead::LeadNotice::parse(&format!("ngterm-live-role;{nonce}:leader:1")).unwrap(),
    );
    first.quit();

    let mut second = launch(dir.path(), resources.path(), RestoreMode::Live);
    let (again, seed) = second
        .core
        .live_scratch_launch(second.session, None)
        .expect("the saved scratch");
    assert_eq!(again, scratch);
    let reclaim = seed
        .env
        .iter()
        .find(|(key, _)| key == RECLAIM)
        .map(|(_, value)| value.as_str());
    assert_eq!(reclaim, Some(nonce.as_str()));
}
