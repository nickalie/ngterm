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

/// A paste into an overlay terminal shows its copy and its failure over the session's row, as a pane's paste does.
#[test]
fn an_overlay_paste_shows_its_copy_and_failure_over_the_row() {
    use ngterm_core::paste_transfer::PasteNotice;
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
    let route = Route {
        poster: state.poster().clone(),
        session,
        generation: 1,
        pane: None,
        shared: std::rc::Weak::new(),
        held: Rc::new(Cell::new(false)),
    };
    let mut panel = |notice: PasteNotice| {
        route.event(&TerminalEvent::Paste(notice));
        for task in std::mem::take(&mut *posted.0.lock().unwrap()) {
            task(&mut state);
        }
        let found = state.core.library().held_session(session).unwrap();
        found.overlay.effective_hud_spec().map(|spec| spec.message)
    };
    let copying = PasteNotice::Copying {
        host: "me@box".to_owned(),
    };
    assert_eq!(panel(copying).as_deref(), Some("Paste: copying to me@box"));
    assert_eq!(
        panel(PasteNotice::Failed("nothing to paste".to_owned())).as_deref(),
        Some("Paste: nothing to paste")
    );
}
