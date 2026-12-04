use std::sync::{Arc, Mutex};

use ngterm_core::model::{NewSession, WindowLibrary};
use ngterm_core::{Core, CoreConfig, CoreState};
use ngterm_host::{MainLoop, MainLoopClosed, MainTask};
use ngterm_proto::AppIdentity;

use super::*;

/// Keeps the posts: the delayed ones are the retries armed.
#[derive(Default)]
struct Retries {
    after: Mutex<Vec<(Duration, MainTask<AppState>)>>,
    posted: Mutex<Vec<MainTask<AppState>>>,
}

impl MainLoop<AppState> for Retries {
    fn post(&self, task: MainTask<AppState>) -> Result<(), MainLoopClosed> {
        self.posted.lock().unwrap().push(task);
        Ok(())
    }

    fn post_after(&self, delay: Duration, task: MainTask<AppState>) -> Result<(), MainLoopClosed> {
        self.after.lock().unwrap().push((delay, task));
        Ok(())
    }
}

struct Fixture {
    state: AppState,
    retries: Arc<Retries>,
    _loop: Arc<dyn MainLoop<AppState>>,
    /// The launch window and its seeded session.
    window: Uuid,
    first: Uuid,
    /// A second window, frontmost, and its session.
    other: Uuid,
    second: Uuid,
}

impl Fixture {
    fn new() -> Self {
        let mut library = WindowLibrary::seeded("/tmp");
        let window = library.active_window_id().unwrap();
        let first = library.store(window).unwrap().selected_session_id().unwrap();
        let other = library.new_window(None);
        let store = library.store_mut(other).unwrap();
        let workspace = store.current_workspace_id().unwrap();
        let second = store.add_session(workspace, NewSession::at_cwd("/tmp")).unwrap();
        library.set_frontmost(Some(other));
        let core = Core::new(
            CoreConfig {
                app: AppIdentity::from_recorded("1.2.3", None),
                capabilities: Vec::new(),
            },
            CoreState {
                library,
                ..CoreState::default()
            },
        );
        let mut state = AppState::new(core);
        let retries = Arc::new(Retries::default());
        let as_dyn: Arc<dyn MainLoop<AppState>> = Arc::clone(&retries) as _;
        state.poster = Arc::downgrade(&as_dyn);
        Self {
            state,
            retries,
            _loop: as_dyn,
            window,
            first,
            other,
            second,
        }
    }

    fn link(id: Uuid) -> String {
        format!("ngterm://session/{id}")
    }

    fn token(name: &str) -> Activation {
        Activation {
            token: Some(name.to_owned()),
            startup_id: None,
        }
    }

    /// Runs the armed retries as the loop would when they fire.
    fn fire_retries(&mut self) -> usize {
        let armed = std::mem::take(&mut *self.retries.after.lock().unwrap());
        let count = armed.len();
        for (delay, task) in armed {
            assert_eq!(delay, RETRY);
            task(&mut self.state);
        }
        count
    }

    /// Runs the posted tasks as the loop would.
    fn run_posted(&mut self) -> usize {
        let posted = std::mem::take(&mut *self.retries.posted.lock().unwrap());
        let count = posted.len();
        for task in posted {
            task(&mut self.state);
        }
        count
    }
}

#[test]
fn a_warm_link_selects_its_row_and_raises_with_the_forwarded_activation() {
    let mut f = Fixture::new();
    let now = Instant::now();
    f.state
        .session_link_opened(&Fixture::link(f.first), Fixture::token("t"), false, now);
    assert!(f.state.session_link_pending());
    assert!(
        !f.state.drain_session_link(&|window| window != f.window, now),
        "its window is not shown yet"
    );
    assert_eq!(f.fire_retries(), 1);
    assert!(f.state.drain_session_link(&|_| true, now));
    assert!(!f.state.session_link_pending());
    assert_eq!(f.state.core.library().active_window_id(), Some(f.window));
    assert_eq!(
        f.state.core.library().store(f.window).unwrap().selected_session_id(),
        Some(f.first)
    );
    assert_eq!(f.state.take_frontend_work().activations, [Fixture::token("t")]);
}

#[test]
fn a_cold_link_waits_for_every_window_and_a_replacement_keeps_that_wait() {
    let mut f = Fixture::new();
    let now = Instant::now();
    f.state
        .session_link_opened(&Fixture::link(f.first), Activation::default(), true, now);
    let launch_window = f.window;
    let only_first = move |window| window == launch_window;
    assert!(
        !f.state.drain_session_link(&only_first, now),
        "the other window is still restoring"
    );
    assert!(!f.state.drain_session_link(&only_first, now));
    assert_eq!(f.fire_retries(), 1, "one retry is armed at a time");
    f.state
        .session_link_opened(&Fixture::link(f.first), Fixture::token("warm"), false, now);
    assert!(
        !f.state.drain_session_link(&only_first, now),
        "the replacement keeps the cold wait"
    );
    assert_eq!(f.state.core.library().active_window_id(), Some(f.other));
    assert!(f.state.drain_session_link(&|_| true, now));
    assert_eq!(f.state.core.library().active_window_id(), Some(f.window));
    assert_eq!(
        f.state.core.library().store(f.window).unwrap().selected_session_id(),
        Some(f.first)
    );
    assert_eq!(f.state.take_frontend_work().activations, [Fixture::token("warm")]);
}

#[test]
fn a_system_url_open_takes_the_batch_last_session_link_with_the_launch_state() {
    let mut f = Fixture::new();
    let poster = f.state.poster.clone();
    open_urls(&poster, vec!["https://example.com".to_owned()], true);
    assert_eq!(f.run_posted(), 0, "a batch with no session link posts nothing");

    let now = Instant::now();
    let other = f.other;
    let only_other = move |window| window == other;
    let batch = vec![
        Fixture::link(f.first),
        Fixture::link(f.second),
        "https://example.com".to_owned(),
    ];
    open_urls(&poster, batch.clone(), true);
    assert_eq!(f.run_posted(), 1);
    assert!(
        !f.state.drain_session_link(&only_other, now),
        "a link before the launch waits for every window"
    );
    assert!(f.state.drain_session_link(&|_| true, now));
    assert_eq!(f.state.core.library().active_window_id(), Some(f.other));
    assert_eq!(
        f.state.core.library().store(f.other).unwrap().selected_session_id(),
        Some(f.second)
    );

    f.state.core.library_mut().set_frontmost(Some(f.window));
    open_urls(&poster, batch, false);
    assert_eq!(f.run_posted(), 1);
    assert!(
        f.state.drain_session_link(&only_other, now),
        "a link after the launch only waits for its own window"
    );
    assert_eq!(f.state.core.library().active_window_id(), Some(f.other));
}

#[test]
fn a_link_no_row_takes_is_dropped_after_its_patience() {
    let mut f = Fixture::new();
    let now = Instant::now();
    f.state
        .session_link_opened(&Fixture::link(Uuid::new_v4()), Activation::default(), false, now);
    assert!(
        !f.state
            .drain_session_link(&|_| true, now + PATIENCE.saturating_sub(RETRY))
    );
    assert!(f.state.session_link_pending());
    assert!(!f.state.drain_session_link(&|_| true, now + PATIENCE));
    assert!(!f.state.session_link_pending());
    assert!(f.state.take_frontend_work().activations.is_empty(), "nothing is raised");
}

#[test]
fn a_refused_link_is_settled_without_a_raise() {
    let mut f = Fixture::new();
    f.state.core.toggle_dashboard(f.window);
    let now = Instant::now();
    f.state
        .session_link_opened(&Fixture::link(f.first), Activation::default(), false, now);
    assert!(!f.state.drain_session_link(&|_| true, now));
    assert!(!f.state.session_link_pending());
    assert_eq!(f.state.core.library().active_window_id(), Some(f.other));
    assert!(f.state.take_frontend_work().activations.is_empty());
}

#[test]
fn anything_but_a_session_link_only_raises_the_window() {
    let mut f = Fixture::new();
    let now = Instant::now();
    for raw in ["ngterm://window/x", "https://example.com"] {
        f.state.session_link_opened(raw, Fixture::token(raw), false, now);
    }
    assert!(!f.state.session_link_pending());
    assert_eq!(
        f.state.take_frontend_work().activations,
        [
            Fixture::token("ngterm://window/x"),
            Fixture::token("https://example.com")
        ]
    );
}

#[test]
fn a_quitting_app_takes_no_link_and_a_detached_loop_arms_no_retry() {
    let mut f = Fixture::new();
    let now = Instant::now();
    assert!(!f.state.drain_session_link(&|_| true, now), "nothing is pending");
    f.state.poster = crate::state::detached_poster();
    f.state
        .session_link_opened(&Fixture::link(Uuid::new_v4()), Activation::default(), false, now);
    assert!(!f.state.drain_session_link(&|_| true, now));
    assert!(f.state.session_link_pending(), "it waits for the next landing instead");
    assert_eq!(f.fire_retries(), 0);
    f.state.quitting = true;
    f.state
        .session_link_opened(&Fixture::link(f.first), Fixture::token("q"), false, now);
    assert!(f.state.take_frontend_work().activations.is_empty());
}
