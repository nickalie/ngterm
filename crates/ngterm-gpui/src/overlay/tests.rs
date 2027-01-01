//! The overlay's pure parts: its config and its focus keys (the program panel's rectangle is `split::program_rect`).
//! The overlays on a real page are tested with the deck (`deck/tests/overlay.rs`).

use super::*;

#[test]
fn the_config_paints_only_a_given_background() {
    assert!(config_overlay(None, 1.0).is_empty());
    assert!(config_overlay(Some("#203040"), 1.0).contains("background = #203040"));
    assert!(
        config_overlay(Some("#203040"), 0.5).contains("background-opacity = 0.5"),
        "a translucent window's opacity baked in"
    );
}

#[test]
fn overlay_focus_keys_are_told_from_pane_tokens() {
    assert_eq!(focus_key(3, false), "overlay#3");
    assert_eq!(focus_key(3, true), "overlay-pane#3");
    assert!(is_overlay_key("overlay#3") && is_overlay_key("overlay-pane#7"));
    assert!(!is_overlay_key("6f9619ff-8b86-d011-b42d-00c04fc964ff"));
    assert!(!is_overlay_key("ask:1"));
}

#[test]
fn only_an_overlay_running_an_origin_job_names_the_origin() {
    let remote = Session::new(ngterm_core::model::SessionSeed {
        remote_host: Some("box".to_owned()),
        ..ngterm_core::model::SessionSeed::default()
    });
    let generation = remote.overlay.generation;
    let origin = OriginOverlays::of(&remote, |pane, at| pane.is_none() && at == generation);
    assert_eq!(origin.host(None, generation).as_deref(), Some("box"));
    assert_eq!(origin.host(None, generation + 1), None, "a later overlay runs here");
    assert_eq!(origin.host(Some(OverlayPane::Left), generation), None);
    assert_eq!(OriginOverlays::of(&remote, |_, _| false).host(None, generation), None);
    let spec = terminal_spec(&remote, &origin, None, generation);
    assert_eq!(
        spec.remote_host.as_deref(),
        Some("box"),
        "its terminal pastes to the origin"
    );
    assert_eq!(terminal_spec(&remote, &origin, None, generation + 1).remote_host, None);

    let local = Session::new(ngterm_core::model::SessionSeed::default());
    assert_eq!(
        OriginOverlays::of(&local, |_, _| true).host(None, local.overlay.generation),
        None
    );
}

#[derive(Default)]
struct Posted(std::sync::Mutex<Vec<ngterm_host::MainTask<AppState>>>);

impl ngterm_host::MainLoop<AppState> for Posted {
    fn post(&self, task: ngterm_host::MainTask<AppState>) -> Result<(), ngterm_host::MainLoopClosed> {
        self.0.lock().unwrap().push(task);
        Ok(())
    }

    fn post_after(
        &self,
        _: std::time::Duration,
        _: ngterm_host::MainTask<AppState>,
    ) -> Result<(), ngterm_host::MainLoopClosed> {
        Ok(())
    }
}

fn paste_state() -> (AppState, Uuid, std::sync::Arc<Posted>, tempfile::TempDir) {
    let bodies = tempfile::tempdir().unwrap();
    let library = ngterm_core::model::WindowLibrary::seeded("/home/u");
    let window = library.active_window_id().unwrap();
    let session = library.store(window).unwrap().active_session().unwrap().id();
    let mut state = AppState::new(ngterm_core::Core::new(
        ngterm_core::CoreConfig {
            app: ngterm_proto::AppIdentity::from_recorded("1.2.3", None),
            capabilities: Vec::new(),
        },
        ngterm_core::CoreState {
            library,
            ..ngterm_core::CoreState::default()
        },
    ));
    state.core.set_hud_body_dir(bodies.path().to_path_buf());
    let posted = std::sync::Arc::new(Posted::default());
    let main_loop: std::sync::Arc<dyn ngterm_host::MainLoop<AppState>> = posted.clone();
    state.attach(std::sync::Arc::downgrade(&main_loop));
    (state, session, posted, bodies)
}

/// What the row shows after the overlay terminal of `pane` reports `notice`: its panel's text and the banners.
fn after_paste(
    state: &mut AppState,
    posted: &Posted,
    session: Uuid,
    pane: Option<OverlayPane>,
    notice: ngterm_core::paste_transfer::PasteNotice,
) -> (Option<String>, Vec<String>) {
    let route = Route {
        poster: state.poster().clone(),
        session,
        generation: 1,
        pane,
        shared: std::rc::Weak::new(),
        held: Rc::new(Cell::new(false)),
        progress: Waiting::default(),
    };
    route.event(&TerminalEvent::Paste { copy: 7, notice });
    for task in std::mem::take(&mut *posted.0.lock().unwrap()) {
        task(state);
    }
    let found = state.core.library().held_session(session).unwrap();
    let panel = found.overlay.effective_hud_spec().map(|spec| spec.message);
    let banners = state
        .take_frontend_work()
        .banners
        .into_iter()
        .filter_map(|effect| match effect {
            ngterm_core::NotificationEffect::App { body, .. } => Some(body),
            _ => None,
        })
        .collect();
    (panel, banners)
}

/// A paste in a pane overlay's terminal shows its copy and its failure over the session's row, as a pane's paste does.
#[test]
fn a_pane_overlay_paste_shows_its_copy_and_failure_over_the_row() {
    use ngterm_core::paste_transfer::PasteNotice;
    let (mut state, session, posted, _bodies) = paste_state();
    let left = Some(OverlayPane::Left);
    let copying = PasteNotice::Copying {
        host: "me@box".to_owned(),
    };
    let (panel, _) = after_paste(&mut state, &posted, session, left, copying);
    assert_eq!(panel.as_deref(), Some("Paste: copying to me@box"));
    let failed = PasteNotice::Failed("nothing to paste".to_owned());
    let (panel, banners) = after_paste(&mut state, &posted, session, left, failed);
    assert_eq!(panel.as_deref(), Some("Paste: nothing to paste"));
    assert!(banners.is_empty());
}

/// A session-wide overlay's program holds the slot a panel needs: its paste shows no progress and fails as a banner.
#[test]
fn a_session_overlay_paste_fails_as_a_banner() {
    use ngterm_core::paste_transfer::PasteNotice;
    let (mut state, session, posted, _bodies) = paste_state();
    let program = ngterm_core::model::OverlayProgram {
        command: "top".to_owned(),
        ..ngterm_core::model::OverlayProgram::default()
    };
    let store = state.core.library_mut().store_for_session_mut(session).unwrap();
    assert!(store.open_overlay(session, program));
    let copying = PasteNotice::Copying {
        host: "me@box".to_owned(),
    };
    let (panel, banners) = after_paste(&mut state, &posted, session, None, copying);
    assert_eq!((panel, banners.len()), (None, 0));
    let failed = PasteNotice::Failed("nothing to paste".to_owned());
    let (panel, banners) = after_paste(&mut state, &posted, session, None, failed);
    assert_eq!(panel, None);
    assert_eq!(banners, ["Paste (nothing to paste)"]);
}

#[test]
fn the_progress_that_waits_lands_in_one_task_and_the_last_report_shows() {
    let (mut state, session, posted, _bodies) = paste_state();
    let opened = state.core.dispatch(&ngterm_proto::Request {
        cmd: ngterm_proto::Command::Session(ngterm_proto::command::SessionCmd::OverlayOpen),
        target: None,
        args: Some(ngterm_proto::Args {
            command: Some("make".to_owned()),
            ..ngterm_proto::Args::default()
        }),
    });
    assert!(opened.ok, "{:?}", opened.error);
    let route = Route {
        poster: state.poster().clone(),
        session,
        generation: state.core.library().held_session(session).unwrap().overlay.generation,
        pane: None,
        shared: std::rc::Weak::new(),
        held: Rc::new(Cell::new(false)),
        progress: Waiting::default(),
    };
    for percent in 0..100 {
        route.event(&TerminalEvent::Pane(ngterm_term::PaneEvent::Progress(
            ngterm_term::Progress::Error(Some(percent)),
        )));
        route.event(&TerminalEvent::Pane(ngterm_term::PaneEvent::Progress(
            ngterm_term::Progress::Pause(Some(percent)),
        )));
    }
    let tasks = std::mem::take(&mut *posted.0.lock().unwrap());
    assert_eq!(tasks.len(), 1);
    for task in tasks {
        task(&mut state);
    }
    let found = state.core.library().held_session(session).unwrap();
    let shown = found.shown_progress().map(|shown| shown.progress);
    assert_eq!(shown, ngterm_term::Progress::Pause(Some(99)).reported());
}
