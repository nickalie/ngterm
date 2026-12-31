//! Registry behavior at the engine and filesystem boundaries.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui_kit::TestAppContext;
use ngterm_core::html::HtmlPageFlags;
use ngterm_wpe_client::{
    EditingCommand, Geometry, Input, Load, MenuToken, PolicyToken, ReplyToken, UserScript, ViewSpec,
};

use super::*;
use crate::html_overlay::engine::Presenter;
pub(crate) use crate::html_overlay::test_model::Model;
use crate::html_overlay::testing::{Call, Recorder};

#[test]
fn missing_worker_reports_its_path_before_resolving_an_engine() {
    if std::env::var_os("WPE_MISSING_WORKER_PROBE").is_some() {
        let config = HostConfig {
            frames: FrameMode::Shm,
            schemes: Vec::new(),
        };
        let state = tempfile::tempdir().unwrap();
        let Some(Err(ngterm_wpe_client::StartError::Worker(error))) = start_worker(&config, state.path(), &mut |_| {})
        else {
            panic!("a missing worker must fail before engine source resolution");
        };
        let worker = std::env::current_exe().unwrap().with_file_name("ngterm-web");
        assert!(
            error.starts_with(&format!("cannot open worker {}:", worker.display())),
            "{error}"
        );
        assert!(!state.path().join("web-engine").exists());
        return;
    }
    // A relocated test image has no sibling worker, independent of the developer's build outputs.
    let root = tempfile::tempdir().unwrap();
    let executable = root.path().join("frontend-tests");
    ngterm_host::fakes::copy_executable(&std::env::current_exe().unwrap(), &executable).unwrap();
    let mut command = std::process::Command::new(executable);
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("NGTERM_") || name.to_string_lossy().starts_with("AGTERM_") {
            command.env_remove(name);
        }
    }
    let output = command
        .args([
            "--exact",
            "html_overlay::registry::tests::missing_worker_reports_its_path_before_resolving_an_engine",
        ])
        .env("WPE_MISSING_WORKER_PROBE", "1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Keeps the replies and store commands whose arguments the element's recorder does not need.
#[derive(Default)]
pub(crate) struct Recorded {
    pub(crate) recorder: Recorder,
    pub(crate) policies: RefCell<Vec<(PolicyToken, bool)>>,
    pub(crate) replies: RefCell<Vec<(ReplyToken, Result<String, String>)>>,
    pub(crate) resources: RefCell<Vec<(SchemeToken, SchemeResponse)>>,
    pub(crate) cleared: RefCell<Vec<SessionId>>,
    pub(crate) dropped: RefCell<Vec<SessionId>>,
    pub(crate) zooms: RefCell<Vec<f64>>,
    pub(crate) scripts: RefCell<Vec<Vec<UserScript>>>,
    pub(crate) stopped: Cell<bool>,
}

macro_rules! forward {
    ($($name:ident($($arg:ident: $ty:ty),*) $(-> $result:ty)?; )*) => {
        $(fn $name(&self, $($arg: $ty),*) $(-> $result)? {
            self.recorder.$name($($arg),*)
        })*
    };
}

impl Web for Recorded {
    forward! {
        create_session(spec: SessionSpec) -> SessionId;
        create_view(spec: ViewSpec) -> ViewId;
        close_view(view: ViewId);
        load(view: ViewId, load: Load);
        evaluate(view: ViewId, script: String, world: Option<String>) -> async_channel::Receiver<ngterm_wpe_client::Evaluation>;
        reload(view: ViewId);
        go_back(view: ViewId);
        go_forward(view: ViewId);
        set_geometry(view: ViewId, geometry: Geometry);
        set_visible(view: ViewId, visible: bool);
        set_focused(view: ViewId, focused: bool);
        input(view: ViewId, input: Input);
        fall_back_to_shm(view: ViewId);
        set_clipboard(text: String);
        choose_option(token: MenuToken, index: Option<u32>);
        editing_command(view: ViewId, command: EditingCommand);
        ime_preedit(view: ViewId, text: String, cursor: u32);
        ime_commit(view: ViewId, text: String);
        presenter() -> Presenter;
    }

    fn drop_session(&self, session: SessionId) {
        self.dropped.borrow_mut().push(session);
    }
    fn clear_session(&self, session: SessionId) {
        self.cleared.borrow_mut().push(session);
    }
    fn set_zoom(&self, _: ViewId, zoom: f64) {
        self.zooms.borrow_mut().push(zoom);
    }
    fn set_scripts(&self, _: ViewId, scripts: Vec<UserScript>) {
        self.scripts.borrow_mut().push(scripts);
    }
    fn decide_policy(&self, token: PolicyToken, allow: bool) {
        self.policies.borrow_mut().push((token, allow));
    }
    fn reply_script_message(&self, token: ReplyToken, reply: Result<String, String>) {
        self.replies.borrow_mut().push((token, reply));
    }
    fn finish_scheme_request(&self, token: SchemeToken, response: SchemeResponse) {
        self.resources.borrow_mut().push((token, response));
    }
    fn shut_down(&self) {
        self.stopped.set(true);
    }
}

pub(crate) fn overlay(source: HtmlSource) -> HtmlOverlay {
    HtmlOverlay::new(source, HtmlPageFlags::default())
}

pub(crate) fn url_overlay() -> HtmlOverlay {
    overlay(HtmlSource::Url(
        url::Url::parse("https://example.invalid/start").unwrap(),
    ))
}

pub(crate) fn new_page(overlay: &HtmlOverlay, storage: Storage) -> Rc<Page> {
    Page::new(
        overlay,
        None,
        PanelColors::resolve(&TerminalColors::default(), None),
        storage,
        &crate::state::detached_poster(),
    )
}

pub(crate) fn replies() -> Rc<Recorded> {
    reset();
    let web = Rc::new(Recorded::default());
    use_web(web.clone());
    web
}

pub(crate) fn register(overlay: &HtmlOverlay, storage: Storage) -> Rc<Page> {
    let page = new_page(overlay, storage);
    with(|registry| registry.pages.insert(page.id(), page.clone()));
    page
}

#[test]
fn display_scale_rejects_nonpositive_and_nonfinite_updates() {
    reset();
    let window = Uuid::new_v4();
    assert_eq!(PageHost.display_scale(window).to_bits(), 1.0_f64.to_bits());
    set_window_scale(window, 2.5);
    for bad in [0.0, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        set_window_scale(window, bad);
        assert_eq!(PageHost.display_scale(window).to_bits(), 2.5_f64.to_bits());
    }
    assert_eq!(PageHost.page_zoom().to_bits(), 1.0_f64.to_bits());
    with(|registry| registry.zoom = Some(1.25));
    assert_eq!(PageHost.page_zoom().to_bits(), 1.25_f64.to_bits());
}

/// A text step or a file jump to a page with no text page shown is not taken: the core refuses it.
#[test]
fn a_page_with_no_text_page_takes_no_text_step_or_file_jump() {
    reset();
    let id = Uuid::new_v4();
    assert!(PageHost.step_text_changes(id, true).is_none());
    assert!(PageHost.go_text_file(id, "1").is_none());
}

#[test]
fn saved_storage_is_never_replaced_by_a_temporary_store() {
    reset();
    let mut overlay = url_overlay();
    assert_eq!(storage(&overlay), Storage::Ephemeral);
    overlay.flags.persistent = true;
    assert_eq!(
        storage(&overlay),
        Storage::Unavailable(errors::PERSISTENT_UNAVAILABLE.to_owned())
    );
    let dir = tempfile::tempdir().unwrap();
    with(|registry| registry.state_dir = Some(dir.path().to_owned()));
    assert_eq!(storage(&overlay), Storage::Saved);
    assert_eq!(PageHost.persistent_store_failure(), None);
    with(|registry| registry.clearing = true);
    assert_eq!(storage(&overlay), Storage::Unavailable(errors::CLEARING.to_owned()));
    overlay.source = HtmlSource::File {
        path: "/a.html".to_owned(),
        grant_root: None,
    };
    assert_eq!(storage(&overlay), Storage::Ephemeral);
}

#[test]
fn a_corrupt_saved_profile_reports_its_path_without_overwriting_it() {
    reset();
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join(profile::FILENAME);
    std::fs::write(&profile, "corrupt").unwrap();
    with(|registry| registry.state_dir = Some(dir.path().to_owned()));
    assert_eq!(
        persistent_store_failure(),
        Some(format!("browser profile is not a UUID: {}", profile.display()))
    );
    assert_eq!(std::fs::read_to_string(profile).unwrap(), "corrupt");
}

#[test]
fn saved_pages_share_one_store_and_temporary_pages_get_separate_stores() {
    let web = replies();
    let engine: Rc<dyn Web> = web.clone();
    assert_eq!(saved_session(&engine), None);
    let dir = tempfile::tempdir().unwrap();
    with(|registry| registry.state_dir = Some(dir.path().to_owned()));
    assert_eq!(persistent_store_failure(), None);
    let first = register(&url_overlay(), Storage::Saved);
    let second = register(&url_overlay(), Storage::Saved);
    let temporary = register(&url_overlay(), Storage::Ephemeral);
    realize_waiting();
    let specs = web.recorder.specs.borrow();
    let saved = with(|registry| registry.saved).unwrap();
    assert_eq!(specs.iter().filter(|spec| spec.session == saved).count(), 2);
    assert_eq!(specs.iter().filter(|spec| spec.session != saved).count(), 1);
    assert!(first.view_id().is_some() && second.view_id().is_some() && temporary.view_id().is_some());
    let calls = web.recorder.take();
    assert_eq!(
        calls
            .iter()
            .filter(|call| matches!(call, Call::CreateSession(_)))
            .count(),
        2
    );
    let id = BrowserProfile::new(dir.path()).existing_identifier().unwrap().unwrap();
    assert!(calls.contains(&Call::CreateSession(SessionSpec::Persistent {
        data_dir: dir.path().join("browser").join(uuid_string(id)).join("data"),
        cache_dir: dir.path().join("browser").join(uuid_string(id)).join("cache"),
    })));
}

#[gpui_kit::test]
fn saved_store_clear_reports_completion_or_one_failure(cx: &mut TestAppContext) {
    let web = replies();
    let dir = tempfile::tempdir().unwrap();
    with(|registry| registry.state_dir = Some(dir.path().to_owned()));
    assert_eq!(PageHost.clear_saved_store(), Ok(StoreClear::Nothing));
    assert!(!dir.path().join(profile::FILENAME).exists());
    assert_eq!(persistent_store_failure(), None);
    for result in [Err("disk full".to_owned()), Ok(())] {
        assert_eq!(PageHost.clear_saved_store(), Ok(StoreClear::Started));
        assert_eq!(PageHost.saved_store_clear(), ClearProgress::Running);
        assert_eq!(PageHost.clear_saved_store(), Err(errors::CLEARING.to_owned()));
        let session = *web.cleared.borrow().last().unwrap();
        cx.update(|cx| {
            dispatch(
                &Event::SessionCleared {
                    session,
                    result: result.clone(),
                },
                cx,
            );
        });
        assert_eq!(
            PageHost.saved_store_clear(),
            result.map_or_else(ClearProgress::Failed, |()| ClearProgress::Done)
        );
        assert_eq!(PageHost.saved_store_clear(), ClearProgress::Done);
    }
    assert_eq!(web.cleared.borrow().len(), 2);
}

#[test]
fn the_quit_mark_or_else_the_client_tells_how_the_engine_ended() {
    assert_eq!(engine_end(true, Some(WorkerEnd::System)), WorkerEnd::AppQuit);
    assert_eq!(engine_end(true, None), WorkerEnd::AppQuit);
    assert_eq!(engine_end(false, Some(WorkerEnd::System)), WorkerEnd::System);
    assert_eq!(
        engine_end(false, None),
        WorkerEnd::Failed,
        "a shutdown can leave it unknown"
    );
}

#[test]
fn an_engine_exit_finishes_a_pending_clear_and_shutdown_refuses_late_starts() {
    let web = replies();
    with(|registry| registry.clearing = true);
    engine_ended(WorkerEnd::Failed);
    assert_eq!(PageHost.saved_store_clear(), ClearProgress::Failed(ENDED.to_owned()));
    assert_eq!(PageHost.saved_store_clear(), ClearProgress::Done);
    assert_eq!(engine().err().as_deref(), Some(ENDED));
    engine_ended(WorkerEnd::Failed);
    use_web(web.clone());
    shutdown();
    assert!(web.stopped.get());
    assert_eq!(engine().err().as_deref(), Some("the app is quitting"));
    assert!(started_engine(Err(ngterm_wpe_client::StartError::AlreadyStarted)).is_none());
    engine_ended(WorkerEnd::Failed);
    assert_eq!(engine().err().as_deref(), Some("the app is quitting"));
    shutdown();
}

fn state_is(expected: fn(&EngineState) -> bool) -> bool {
    with(|registry| expected(&registry.engine))
}

fn progress(received: u64, total: u64) -> StartStep {
    StartStep::Progress(Progress { received, total })
}

/// A download's page: the registry waits for the start thread, with no engine to run the page on.
fn waiting_for_start() -> Rc<Page> {
    reset();
    with(|registry| registry.engine = EngineState::Starting);
    register(&url_overlay(), Storage::Ephemeral)
}

#[gpui_kit::test]
fn a_download_runs_every_waiting_page_through_progress_then_the_engine(cx: &mut TestAppContext) {
    let first = waiting_for_start();
    assert_eq!(engine_wait(), None, "an ordinary start shows nothing");
    assert!(first.waits_for_engine());

    cx.update(|cx| start_step(progress(0, 200), cx));
    assert_eq!(
        engine_wait(),
        Some(Wait::Downloading {
            received: 0,
            total: 200
        })
    );
    assert_eq!(engine().err().as_deref(), Some(DOWNLOADING));
    assert_eq!(refusal(), None, "pages may still open during a download");

    // a page opened during the download waits for it, and starts no second one
    let second = register(&url_overlay(), Storage::Ephemeral);
    realize_waiting();
    assert!(second.view_id().is_none() && second.failure().is_none());
    assert!(state_is(|state| matches!(state, EngineState::Downloading { .. })));

    cx.update(|cx| start_step(progress(200, 200), cx));
    assert_eq!(
        engine_wait(),
        Some(Wait::Downloading {
            received: 200,
            total: 200
        }),
        "installing"
    );
    cx.update(|cx| start_step(StartStep::Installed, cx));
    assert!(state_is(|state| matches!(state, EngineState::Starting)));
    assert_eq!(
        engine_wait(),
        Some(Wait::Starting),
        "the panel stays while the worker starts"
    );

    let web = Rc::new(Recorded::default());
    finish_start(web.clone());
    assert_eq!(engine_wait(), None);
    assert!(
        first.view_id().is_some() && second.view_id().is_some(),
        "both pages load"
    );
    assert_eq!(web.recorder.specs.borrow().len(), 2);
}

#[gpui_kit::test]
fn a_failed_download_keeps_the_pages_open_and_a_retry_clears_the_failure(cx: &mut TestAppContext) {
    let page = waiting_for_start();
    cx.update(|cx| start_step(progress(10, 200), cx));
    let failed = Unavailable::download_failed("connection refused".to_owned());
    cx.update(|cx| start_step(StartStep::Unavailable(failed.clone()), cx));
    assert_eq!(engine_wait(), Some(Wait::Unavailable(failed.clone())));
    assert_eq!(engine().err().as_deref(), Some(UNAVAILABLE));
    assert_eq!(refusal(), None, "the page explains itself; the core does not refuse it");
    assert!(page.failure().is_none(), "a retry can still load this page");
    assert!(page.waits_for_engine());

    // a page opened after the failure shows it too
    let later = register(&url_overlay(), Storage::Ephemeral);
    realize_waiting();
    assert!(later.view_id().is_none() && later.failure().is_none());

    cx.update(retry_engine);
    assert!(
        !matches!(engine_wait(), Some(Wait::Unavailable(_))),
        "the failure is gone"
    );
    assert!(with(|registry| registry.show_start), "the retry keeps a panel up");

    assert!(page.waits_for_engine() && later.waits_for_engine());
}

#[gpui_kit::test]
fn the_pump_follows_progress_and_a_second_attempt_after_a_failed_download(cx: &mut TestAppContext) {
    let page = waiting_for_start();
    cx.update(init);
    let pump = with(|registry| registry.pump.clone()).unwrap();
    let failed = Unavailable::download_failed("connection refused".to_owned());
    for step in [progress(10, 200), progress(20, 200)] {
        pump.try_send(step).unwrap();
        cx.run_until_parked();
        assert!(state_is(|state| matches!(state, EngineState::Downloading { .. })));
    }
    assert_eq!(
        engine_wait(),
        Some(Wait::Downloading {
            received: 20,
            total: 200
        })
    );
    pump.try_send(StartStep::Unavailable(failed.clone())).unwrap();
    cx.run_until_parked();
    assert_eq!(engine_wait(), Some(Wait::Unavailable(failed)));
    cx.update(retry_engine);
    assert!(state_is(|state| matches!(state, EngineState::Idle)));

    // The test renderer has no GPU; stand in for a newly spawned start thread, keeping init's actual pump.
    let _ = set_starting();
    pump.try_send(progress(200, 200)).unwrap();
    cx.run_until_parked();
    assert_eq!(
        engine_wait(),
        Some(Wait::Downloading {
            received: 200,
            total: 200
        })
    );
    pump.try_send(StartStep::Installed).unwrap();
    cx.run_until_parked();
    assert_eq!(engine_wait(), Some(Wait::Starting));
    pump.try_send(StartStep::Started(Err(ngterm_wpe_client::StartError::AlreadyStarted)))
        .unwrap();
    cx.run_until_parked();
    assert!(state_is(|state| matches!(state, EngineState::Failed(_))));
    assert!(page.failure().unwrap().contains("the web engine did not start:"));
    reset();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn a_retry_only_answers_a_failure(cx: &mut TestAppContext) {
    let page = waiting_for_start();
    cx.update(|cx| start_step(progress(10, 200), cx));
    cx.update(retry_engine);
    assert!(
        state_is(|state| matches!(state, EngineState::Downloading { .. })),
        "a running download goes on"
    );
    assert!(page.failure().is_none());
}

#[gpui_kit::test]
fn steps_after_the_quit_or_a_failure_for_good_change_nothing(cx: &mut TestAppContext) {
    waiting_for_start();
    shutdown();
    for step in [
        progress(1, 2),
        StartStep::Installed,
        StartStep::Unavailable(Unavailable::not_installed(None)),
    ] {
        assert!(cx.update(|cx| start_step(step, cx)).is_none());
        assert_eq!(engine().err().as_deref(), Some("the app is quitting"));
    }
}

#[gpui_kit::test]
fn an_unavailable_engine_reports_the_reason_to_the_model_and_a_retry_takes_it_back(cx: &mut TestAppContext) {
    use ngterm_core::html::HtmlLoadState;
    reset();
    let source = url_overlay();
    let mut model = Model::new(&source);
    let page = Page::new(
        &source,
        None,
        PanelColors::resolve(&TerminalColors::default(), None),
        Storage::Ephemeral,
        &model.poster(),
    );
    with(|registry| registry.pages.insert(page.id(), page.clone()));
    with(|registry| registry.engine = EngineState::Starting);
    let failed = Unavailable::download_failed("connection refused".to_owned());
    cx.update(|cx| start_step(StartStep::Unavailable(failed), cx));
    model.drain();
    assert_eq!(model.overlay().load_state, HtmlLoadState::Failed);
    assert_eq!(model.overlay().load_error.as_deref(), Some("connection refused"));
    let applied = model.overlay().clone();
    cx.update(|cx| page.apply(&applied, true, cx));
    cx.update(retry_engine);
    model.drain();
    assert_eq!(model.overlay().load_state, HtmlLoadState::Loading);
    assert_eq!(model.overlay().load_error, None);

    // the strip's Reload, or a client's, is a retry too
    let failed = Unavailable::download_failed("connection reset".to_owned());
    with(|registry| registry.engine = EngineState::Unavailable(failed));
    realize_waiting();
    model.drain();
    assert_eq!(model.overlay().load_state, HtmlLoadState::Failed);
    assert_eq!(model.overlay().load_error.as_deref(), Some("connection reset"));
    realize_waiting();
    realize_waiting();
    assert_eq!(model.pending(), 0, "each prepaint does not post the same reason again");
    assert!(
        model
            .state
            .core
            .reload_html_overlay(page.id(), ngterm_core::html::HtmlReloadTarget::Current)
    );
    let reloaded = model.overlay().clone();
    cx.update(|cx| page.apply(&reloaded, true, cx));
    assert!(!matches!(engine_wait(), Some(Wait::Unavailable(_))));
    model.drain();
    assert_eq!(model.overlay().load_state, HtmlLoadState::Loading);
    assert_eq!(model.overlay().load_error, None);

    // after the retry, the same reason is news again
    let failed = Unavailable::download_failed("connection reset".to_owned());
    with(|registry| registry.engine = EngineState::Unavailable(failed));
    realize_waiting();
    model.drain();
    assert_eq!(model.overlay().load_state, HtmlLoadState::Failed);
    assert_eq!(model.overlay().load_error.as_deref(), Some("connection reset"));
}

fn assert_unreadable_profile(model: &Model) {
    assert_eq!(model.overlay().load_state, ngterm_core::html::HtmlLoadState::Failed);
    assert_eq!(
        model.overlay().load_error.as_deref(),
        Some("browser profile is unreadable")
    );
}

/// Upstream's registry fails an `.unreadable` source at once: with no engine, an unavailable one or a retry, the page
/// keeps its own reason and never waits for the engine.
#[gpui_kit::test]
fn an_unreadable_page_fails_with_its_reason_and_never_waits_for_the_engine(cx: &mut TestAppContext) {
    use ngterm_core::html::{HtmlLoadState, HtmlReloadTarget};
    reset();
    let reason = "the saved page names nothing";
    let source = HtmlOverlay::new(
        HtmlSource::Unreadable {
            reason: reason.to_owned(),
        },
        HtmlPageFlags::default(),
    );
    assert_eq!(storage(&source), Storage::Unavailable(reason.to_owned()));
    let mut model = Model::new(&source);
    let page = Page::new(
        &source,
        None,
        PanelColors::resolve(&TerminalColors::default(), None),
        storage(&source),
        &model.poster(),
    );
    with(|registry| registry.pages.insert(page.id(), page.clone()));
    let failed = |model: &Model| {
        assert_eq!(
            (model.overlay().load_state, model.overlay().load_error.as_deref()),
            (HtmlLoadState::Failed, Some(reason))
        );
    };
    realize_waiting();
    model.drain();
    failed(&model);
    assert!(
        state_is(|state| matches!(state, EngineState::Idle)),
        "no engine starts for it"
    );
    assert!(!page.waits_for_engine());
    realize_waiting();
    realize_waiting();
    assert_eq!(model.pending(), 0, "each prepaint does not post the failure again");
    assert_eq!(
        navigate(page.id(), HtmlNavigation::Browser),
        Err(errors::UNREADABLE_PAGE.to_owned())
    );
    assert_eq!(
        navigate(page.id(), HtmlNavigation::Back),
        Err(errors::no_history(HtmlNavigation::Back))
    );

    with(|registry| registry.engine = EngineState::Unavailable(Unavailable::not_installed(None)));
    realize_waiting();
    model.drain();
    failed(&model);
    assert!(
        model
            .state
            .core
            .reload_html_overlay(page.id(), HtmlReloadTarget::Original)
    );
    let reloaded = model.overlay().clone();
    cx.update(|cx| page.apply(&reloaded, true, cx));
    model.drain();
    failed(&model);
    assert!(
        state_is(|state| matches!(state, EngineState::Unavailable(_))),
        "a reload is no retry of the engine"
    );

    use_web(Rc::new(Recorded::default()));
    engine_ended(WorkerEnd::Failed);
    assert!(
        model
            .state
            .core
            .reload_html_overlay(page.id(), HtmlReloadTarget::Original)
    );
    let reloaded = model.overlay().clone();
    cx.update(|cx| page.apply(&reloaded, true, cx));
    model.drain();
    failed(&model);
}

#[gpui_kit::test]
fn a_store_failure_is_reported_before_the_engine_and_survives_its_failure_and_retry(cx: &mut TestAppContext) {
    use ngterm_core::html::HtmlReloadTarget;
    reset();
    let mut source = url_overlay();
    source.flags.persistent = true;
    let mut model = Model::new(&source);
    let page = Page::new(
        &source,
        None,
        PanelColors::resolve(&TerminalColors::default(), None),
        Storage::Unavailable("browser profile is unreadable".to_owned()),
        &model.poster(),
    );
    with(|registry| registry.pages.insert(page.id(), page.clone()));
    // Even before startup, a page that cannot use its store has its own failure cover.
    realize_waiting();
    model.drain();
    assert_unreadable_profile(&model);
    assert!(state_is(|state| matches!(state, EngineState::Idle)));
    assert!(!page.waits_for_engine());
    let applied = model.overlay().clone();
    cx.update(|cx| page.apply(&applied, true, cx));

    let _ = set_starting();
    cx.update(|cx| start_step(progress(10, 200), cx));
    model.drain();
    assert_unreadable_profile(&model);

    for unavailable in [
        Unavailable::download_failed("connection refused".to_owned()),
        Unavailable::not_installed(None),
    ] {
        with(|registry| registry.engine = EngineState::Unavailable(unavailable));
        realize_waiting();
        model.drain();
        assert_unreadable_profile(&model);
        assert!(
            model
                .state
                .core
                .reload_html_overlay(page.id(), HtmlReloadTarget::Current)
        );
        let reloaded = model.overlay().clone();
        cx.update(|cx| page.apply(&reloaded, true, cx));
        realize_waiting(); // the next prepaint must keep the store's reason
        model.drain();
        assert_unreadable_profile(&model);
        assert!(
            matches!(engine_wait(), Some(Wait::Unavailable(_))),
            "reload cannot repair this store"
        );
        cx.update(retry_engine);
        model.drain();
        assert_unreadable_profile(&model);
        assert_eq!(model.pending(), 0);
    }
}

#[test]
fn the_download_reports_its_way_and_hands_over_the_runtime() {
    let mut steps = Vec::new();
    let source = download_runtime(
        |report| {
            report(Progress { received: 0, total: 8 });
            report(Progress { received: 8, total: 8 });
            Ok("/runtime".into())
        },
        &mut |step| steps.push(step),
    )
    .unwrap();
    assert_eq!(source, ngterm_wpe_client::EngineSource::Runtime("/runtime".into()));
    assert!(matches!(
        steps.as_slice(),
        [
            StartStep::Progress(Progress { received: 0, total: 8 }),
            StartStep::Progress(Progress { received: 8, total: 8 }),
            StartStep::Installed,
        ]
    ));
}

#[test]
fn a_failed_download_names_its_reason_and_reports_no_install() {
    let mut steps = Vec::new();
    let unavailable = download_runtime(
        |_| Err(ngterm_update::Error::Message("connection refused".to_owned())),
        &mut |step| steps.push(step),
    )
    .unwrap_err();
    assert_eq!(unavailable.reason, "connection refused");
    assert!(unavailable.how_to.unwrap().contains("--install-web-engine"));
    assert!(steps.is_empty());
}

#[test]
fn parked_replies_are_answered_once_with_their_original_tokens() {
    let web = replies();
    let first = park(Uuid::new_v4(), ReplyToken::from_raw(91));
    let second = park(Uuid::new_v4(), ReplyToken::from_raw(92));
    assert_ne!(first, second);
    answer_value(second, Ok(serde_json::json!({"unknown": [1, true]})));
    reject(first, "permission denied");
    reject(first, "duplicate");
    answer_value(second, Err("late".to_owned()));
    assert_eq!(
        *web.replies.borrow(),
        [
            (ReplyToken::from_raw(92), Ok("{\"unknown\":[1,true]}".to_owned())),
            (ReplyToken::from_raw(91), Err("permission denied".to_owned()))
        ]
    );
    let third = park(Uuid::new_v4(), ReplyToken::from_raw(93));
    answer(third, &Response::with_result(serde_json::json!({"value": 3})));
    assert_eq!(web.replies.borrow().last().unwrap().1, Ok("{\"value\":3}".to_owned()));
    shutdown();
    reject(park(Uuid::new_v4(), ReplyToken::from_raw(94)), "gone");
    assert_eq!(web.replies.borrow().len(), 3);
}

#[test]
fn a_page_waits_for_its_answer_until_it_closes_or_gets_it() {
    let _web = replies();
    let page = register(&url_overlay(), Storage::Ephemeral);
    let first = park(page.id(), ReplyToken::from_raw(1));
    let second = park(page.id(), ReplyToken::from_raw(2));
    assert!(page_waits(first));
    answer(first, &Response::success());
    assert!(!page_waits(first), "it is answered");
    assert!(page_waits(second));
    with(|registry| registry.pages.remove(&page.id()));
    assert!(!page_waits(second), "its page closed");
}

#[gpui_kit::test]
fn events_for_closed_pages_are_refused_and_resources_preserve_bytes(cx: &mut TestAppContext) {
    let web = replies();
    let view = ViewId::from_raw(999);
    let policy = PolicyToken::from_raw(1);
    let reply = ReplyToken::from_raw(2);
    cx.update(|cx| {
        dispatch(
            &Event::Policy(ngterm_wpe_client::PolicyRequest {
                token: policy,
                view,
                kind: ngterm_wpe_client::PolicyKind::Response {
                    uri: "https://example.invalid".to_owned(),
                    main_frame: true,
                    mime_supported: true,
                },
            }),
            cx,
        );
        dispatch(
            &Event::ScriptMessage(ngterm_wpe_client::ScriptMessage {
                token: reply,
                view,
                handler: "ngterm".to_owned(),
                body: Some("{}".to_owned()),
            }),
            cx,
        );
        for view in [None, Some(view)] {
            dispatch(
                &Event::SchemeRequest(SchemeRequest {
                    token: SchemeToken::from_raw(3),
                    view,
                    uri: "ngterm-file:///secret".to_owned(),
                }),
                cx,
            );
        }
    });
    assert_eq!(*web.policies.borrow(), [(policy, false)]);
    assert_eq!(*web.replies.borrow(), [(reply, Err("page closed".to_owned()))]);
    assert!(web.resources.borrow().iter().all(|(_, response)| matches!(response,
        SchemeResponse::Error { kind: SchemeError::PermissionDenied, message } if message == policy::OUTSIDE_GRANT)));
    answer_resource(
        SchemeToken::from_raw(4),
        Ok(PageResource {
            body: vec![0, 255, 1],
            mime_type: "application/octet-stream".to_owned(),
        }),
    );
    answer_resource(SchemeToken::from_raw(5), Err("origin disconnected".to_owned()));
    let resources = web.resources.borrow();
    assert!(matches!(&resources[2], (token, SchemeResponse::Bytes { data, mime })
        if *token == SchemeToken::from_raw(4) && data == &[0, 255, 1] && mime == "application/octet-stream"));
    assert!(
        matches!(&resources[3], (token, SchemeResponse::Error { kind: SchemeError::Failed, message })
        if *token == SchemeToken::from_raw(5) && message == "origin disconnected")
    );
}

#[derive(Default)]
struct Link {
    reads: RefCell<Vec<(Uuid, String, SchemeToken)>>,
    bridges: RefCell<Vec<(Uuid, String, u64)>>,
    content_reads: RefCell<Vec<(Uuid, String)>>,
}

impl ReplicaLink for Link {
    fn fetch(&self, page: Uuid, path: String, token: SchemeToken) {
        self.reads.borrow_mut().push((page, path, token));
    }
    fn bridge(&self, page: Uuid, body: String, reply: u64) {
        self.bridges.borrow_mut().push((page, body, reply));
    }
    /// An HTML replica fetches its files: a content read never comes here.
    fn read(&self, page: Uuid, path: String, _: usize, _: ContentFailures, _: ReadAnswer) {
        self.content_reads.borrow_mut().push((page, path));
    }
}

#[test]
fn replicas_read_only_their_own_origin_and_relay_the_body_unchanged() {
    let web = replies();
    let source = overlay(HtmlSource::Replica {
        path: "/docs/a b.html".to_owned(),
        content: ngterm_core::html::ReplicaContent::Html,
    });
    let page = register(&source, Storage::Ephemeral);
    realize_waiting();
    let view = page.view_id().unwrap();
    let uri = policy::replica_uri(page.id(), "/docs/a b.html").unwrap();
    let request = SchemeRequest {
        token: SchemeToken::from_raw(1),
        view: Some(view),
        uri,
    };
    assert!(!relay(page.id(), "{}".to_owned(), 7));
    serve_replica(&request);
    let link = Rc::new(Link::default());
    set_replica_link(link.clone());
    serve_replica(&request);
    let mut wrong = request.clone();
    wrong.uri = policy::replica_uri(Uuid::new_v4(), "/secret").unwrap();
    serve_replica(&wrong);
    wrong.view = None;
    serve_replica(&wrong);
    assert_eq!(
        *link.reads.borrow(),
        [(page.id(), "/docs/a b.html".to_owned(), request.token)]
    );
    assert!(relay(page.id(), "{\"extra\":true}".to_owned(), 7));
    assert_eq!(*link.bridges.borrow(), [(page.id(), "{\"extra\":true}".to_owned(), 7)]);
    assert!(link.content_reads.borrow().is_empty());
    assert_eq!(web.resources.borrow().len(), 3);
    assert!(web.resources.borrow().iter().all(|(_, result)| *result
        == SchemeResponse::Error {
            kind: SchemeError::PermissionDenied,
            message: policy::NOT_THIS_PAGE.to_owned(),
        }));
}

/// A replica page of a Windows machine loads from an address in which a relative link resolves inside the page's
/// folder, and that machine gets each read spelled as it spells its own files.
#[test]
fn a_replica_of_a_windows_page_loads_its_relative_files_from_the_origin() {
    replies();
    let path = r"C:\docs\a b.html";
    let source = overlay(HtmlSource::Replica {
        path: path.to_owned(),
        content: ngterm_core::html::ReplicaContent::Html,
    });
    let page = register(&source, Storage::Ephemeral);
    realize_waiting();
    let link = Rc::new(Link::default());
    set_replica_link(link.clone());
    let read = |uri: String| {
        serve_replica(&SchemeRequest {
            token: SchemeToken::from_raw(1),
            view: page.view_id(),
            uri,
        });
    };
    let uri = policy::replica_uri(page.id(), path).unwrap();
    read(uri.clone());
    read(url::Url::parse(&uri).unwrap().join("img/a.png").unwrap().into());
    let reads: Vec<String> = link.reads.borrow().iter().map(|(_, file, _)| file.clone()).collect();
    assert_eq!(reads, [path, r"C:\docs\img\a.png"]);
}

/// Upstream's `replicaLinkSource` on WPE: a Markdown link page shown for another machine reads each file its scheme is
/// asked for there, under the Markdown cap and by that machine's path, never from this machine's files, and answers
/// the document built with its links; a read naming another page fails unread.
#[test]
fn a_replica_link_page_reads_its_linked_files_from_the_origin() {
    let web = replies();
    let grant = ngterm_core::html::markdown_page::MarkdownLinkGrant {
        path: "/nowhere/docs/README.md".to_owned(),
        root: "/nowhere/docs".to_owned(),
    };
    let source = HtmlOverlay::linked(
        HtmlSource::Replica {
            path: grant.path.clone(),
            content: ReplicaContent::Markdown,
        },
        HtmlPageFlags {
            navigation: true,
            ..HtmlPageFlags::default()
        },
        Some(grant.clone()),
    );
    let page = register(&source, Storage::Ephemeral);
    realize_waiting();
    let (reads, asked) = async_channel::unbounded::<ReplicaRead>();
    let (linked, answered) = async_channel::unbounded();
    with(|registry| {
        registry.replica_reads = Some(reads);
        registry.linked_reads = Some(linked);
    });
    let guide = ngterm_core::html::replica_file_url(page.id(), &grant.path)
        .unwrap()
        .join("sub/guide.md")
        .unwrap();
    let request = SchemeRequest {
        token: SchemeToken::from_raw(4),
        view: page.view_id(),
        uri: guide.into(),
    };
    serve_replica(&request);
    let (id, path, limit, failures, answer) = within_seconds(|| asked.try_recv().ok()).expect("a read of the origin");
    assert_eq!(
        (id, path.as_str(), limit),
        (
            page.id(),
            "/nowhere/docs/sub/guide.md",
            ngterm_core::html::markdown_page::MAX_BYTES
        )
    );
    assert_eq!(
        failures.unreadable,
        "unreadable markdown file: /nowhere/docs/sub/guide.md"
    );
    answer.send(Ok(b"# Guide\n\n[back](../README.md)\n".to_vec())).unwrap();
    let (token, result) = within_seconds(|| answered.try_recv().ok()).expect("the built document");
    assert_eq!(token, request.token);
    let body = String::from_utf8(result.unwrap().body).unwrap();
    assert!(
        body.contains("data-links=\"local\"") && body.contains("[back](../README.md)"),
        "{body}"
    );

    let mut wrong = request.clone();
    wrong.uri = ngterm_core::html::replica_file_url(Uuid::new_v4(), &grant.path)
        .unwrap()
        .into();
    serve_replica(&wrong);
    assert!(asked.is_empty());
    assert_eq!(
        web.resources.borrow().as_slice(),
        [(
            request.token,
            SchemeResponse::Error {
                kind: SchemeError::PermissionDenied,
                message: policy::NOT_THIS_PAGE.to_owned(),
            }
        )]
    );
}

/// The page's own loads and the app's ask for the same address, so each one gets the file as it is then.
#[test]
fn each_load_of_a_text_address_reads_the_pages_html_file_again() {
    let web = replies();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("page.html").to_string_lossy().into_owned();
    let (reads, asked) = async_channel::unbounded::<ReplicaRead>();
    let (linked, answered) = async_channel::unbounded();
    let opened = |source| {
        let page = register(&overlay(source), Storage::Ephemeral);
        realize_waiting();
        with(|registry| {
            registry.replica_reads = Some(reads.clone());
            registry.linked_reads = Some(linked.clone());
        });
        page
    };
    let request = |page: &Page, uri: String| SchemeRequest {
        token: SchemeToken::from_raw(4),
        view: page.view_id(),
        uri,
    };
    let answer = || {
        let (_, result) = within_seconds(|| answered.try_recv().ok()).expect("an answer");
        result.map(|resource: PageResource| (resource.mime_type, String::from_utf8(resource.body).unwrap()))
    };
    let file = opened(HtmlSource::File {
        path: path.clone(),
        grant_root: None,
    });
    let own = policy::text_uri(file.id());
    for (text, place) in [("<p>first</p>", ""), ("<p>second</p>", "?page=2")] {
        std::fs::write(&path, text).unwrap();
        serve_text(&request(&file, format!("{own}{place}")));
        assert_eq!(answer(), Ok(("text/html; charset=utf-8".to_owned(), text.to_owned())));
    }
    let clicked = opened(HtmlSource::Document { path: path.clone() });
    serve_text(&request(&clicked, policy::text_uri(clicked.id())));
    let (_, html) = answer().unwrap();
    assert!(
        html.contains("<p>second</p>") && html.contains("Content-Security-Policy"),
        "{html}"
    );
    std::fs::remove_file(&path).unwrap();
    serve_text(&request(&file, own.clone()));
    assert_eq!(answer(), Err(std::fs::read_to_string(&path).unwrap_err().to_string()));

    let replica = opened(HtmlSource::Replica {
        path: "/nowhere/page.html".to_owned(),
        content: ReplicaContent::Document,
    });
    serve_text(&request(&replica, policy::text_uri(replica.id())));
    let (id, read, .., origin) = within_seconds(|| asked.try_recv().ok()).expect("a read of the origin");
    assert_eq!((id, read.as_str()), (replica.id(), "/nowhere/page.html"));
    origin.send(Ok(b"<p>there</p>".to_vec())).unwrap();
    assert!(answer().unwrap().1.contains("<p>there</p>"));

    let url = opened(HtmlSource::Url(url::Url::parse("https://example.invalid/").unwrap()));
    serve_text(&request(&url, policy::text_uri(url.id())));
    assert_eq!(answer(), Err(policy::NOT_THIS_PAGE.to_owned()));
    serve_text(&request(&file, policy::text_uri(url.id())));
    serve_text(&request(&file, format!("{own}logo.png")));
    let refused = SchemeResponse::Error {
        kind: SchemeError::Failed,
        message: policy::NOT_THIS_PAGE.to_owned(),
    };
    let resources = web.resources.borrow();
    assert_eq!(resources.iter().filter(|(_, result)| *result == refused).count(), 2);
}

/// What `poll` gives within five seconds of a worker's answer, so a missing answer fails rather than hangs.
fn within_seconds<T>(mut poll: impl FnMut() -> Option<T>) -> Option<T> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if let Some(value) = poll() {
            return Some(value);
        }
        if std::time::Instant::now() > deadline {
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[test]
fn navigation_requires_a_realized_page_and_preserves_history_refusals() {
    let _web = replies();
    let page = register(&url_overlay(), Storage::Ephemeral);
    for id in [Uuid::new_v4(), page.id()] {
        assert_eq!(
            PageHost.navigate(id, HtmlNavigation::Back),
            Err("html overlay not realized".to_owned())
        );
    }
    realize_waiting();
    assert_eq!(
        PageHost.navigate(page.id(), HtmlNavigation::Back),
        Err("no page to go back to".to_owned())
    );
    assert_eq!(
        PageHost.navigate(page.id(), HtmlNavigation::Forward),
        Err("no page to go forward to".to_owned())
    );
}

#[gpui_kit::test]
fn clipboard_events_offer_text_with_or_without_html(cx: &mut TestAppContext) {
    let _web = replies();
    for html in [None, Some("<b>copied</b>".to_owned())] {
        cx.update(|cx| {
            dispatch(
                &Event::Clipboard {
                    text: "copied".to_owned(),
                    html,
                },
                cx,
            );
        });
        assert_eq!(cx.read_from_clipboard().unwrap().text().as_deref(), Some("copied"));
    }
    cx.update(|cx| copy_link(Uuid::new_v4(), cx));
    assert_eq!(cx.read_from_clipboard().unwrap().text().as_deref(), Some("copied"));
    let page = register(&url_overlay(), Storage::Ephemeral);
    cx.update(|cx| copy_link(page.id(), cx));
    assert_eq!(
        cx.read_from_clipboard().unwrap().text().as_deref(),
        Some("https://example.invalid/start")
    );
}

#[gpui_kit::test]
fn settle_releases_pages_and_updates_zoom_only_when_it_changes(cx: &mut TestAppContext) {
    let web = replies();
    let overlay = url_overlay();
    let mut model = Model::new(&overlay);
    model.state.core.set_html_host(Box::new(PageHost));
    let page = register(&overlay, Storage::Ephemeral);
    model.state.core.commit();
    realize_waiting();
    let view = page.view_id().unwrap();
    cx.update(|cx| {
        settle(&mut model.state.core, cx);
        settle(&mut model.state.core, cx);
    });
    assert_eq!(*web.zooms.borrow(), [1.0]);
    assert!(model.state.core.close_html_overlay(overlay.id));
    model.state.core.commit();
    cx.update(|cx| settle(&mut model.state.core, cx));
    assert!(web.recorder.take().contains(&Call::CloseView(view)));
    assert_eq!(web.dropped.borrow().len(), 1);
    assert_eq!(
        PageHost.navigate(overlay.id, HtmlNavigation::Back),
        Err("html overlay not realized".to_owned())
    );
}

#[test]
fn an_open_saved_page_refuses_a_clear_even_when_it_is_not_shown() {
    let _web = replies();
    register(&url_overlay(), Storage::Saved);
    assert_eq!(clear_saved_store(), Err("1 persistent page still open".to_owned()));
}

#[test]
fn the_core_link_answers_requests_after_the_origin_has_gone() {
    let web = replies();
    let source = url_overlay();
    let mut model = Model::new(&source);
    let dir = tempfile::tempdir().unwrap();
    let poster = model.poster();
    install(&mut model.state.core, dir.path().to_owned(), poster);
    let link = replica_link().unwrap();
    let id = Uuid::new_v4();
    link.fetch(id, "/a.html".to_owned(), SchemeToken::from_raw(21));
    link.bridge(id, "{}".to_owned(), park(id, ReplyToken::from_raw(22)));
    model.drain();
    assert_eq!(
        *web.replies.borrow(),
        [(ReplyToken::from_raw(22), Err("page closed".to_owned()))]
    );
    assert_eq!(
        *web.resources.borrow(),
        [(
            SchemeToken::from_raw(21),
            SchemeResponse::Error {
                kind: SchemeError::Failed,
                message: "the page's file is on another machine".to_owned(),
            }
        )]
    );
}

#[test]
fn the_document_host_checks_real_files_and_reports_invalid_documents() {
    reset();
    let dir = tempfile::tempdir().unwrap();
    let markdown = dir.path().join("a.md");
    std::fs::write(&markdown, "# heading").unwrap();
    assert_eq!(PageHost.check_markdown(markdown.to_str().unwrap()), Ok(()));
    assert!(
        PageHost
            .check_markdown(dir.path().join("missing.md").to_str().unwrap())
            .is_err()
    );
    assert!(PageHost.probe_image(markdown.to_str().unwrap()).is_err());
    let image = dir.path().join("a.png");
    image::RgbaImage::from_pixel(2, 3, image::Rgba([10, 20, 30, 255]))
        .save(&image)
        .unwrap();
    let probe = PageHost.probe_image(image.to_str().unwrap()).unwrap();
    assert_eq!((probe.width, probe.height), (2, 3));
}

#[gpui_kit::test]
fn unmounted_frames_and_popups_are_answered_without_a_page(cx: &mut TestAppContext) {
    let web = replies();
    let view = ViewId::from_raw(100);
    let frame = Event::Frame(ngterm_wpe_client::Frame {
        view,
        buffer: ngterm_wpe_client::BufferId::from_raw(23),
        width: 1,
        height: 1,
        damage: Vec::new(),
        content: ngterm_wpe_client::FrameContent::Shm(Vec::new()),
    });
    cx.update(|cx| {
        dispatch(&frame, cx);
        dispatch(
            &Event::OptionMenu(ngterm_wpe_client::OptionMenu {
                token: MenuToken::from_raw(24),
                view,
                area: ngterm_wpe_client::Area {
                    x: 0,
                    y: 0,
                    width: 1,
                    height: 1,
                },
                items: Vec::new(),
            }),
            cx,
        );
        dispatch(
            &Event::DownloadRefused {
                view: Some(view),
                session: SessionId::from_raw(1),
                uri: "https://example.invalid/download".to_owned(),
            },
            cx,
        );
    });
    assert_eq!(web.recorder.presented(), [ngterm_wpe_client::BufferId::from_raw(23)]);
    assert_eq!(web.recorder.take(), [Call::Choose(MenuToken::from_raw(24), None)]);
}
