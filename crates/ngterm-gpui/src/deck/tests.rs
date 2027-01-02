//! The deck: its plan (ported from the GTK build's `deck.rs` tests), and the deck itself in GPUI's test windows over
//! a real core and real panes: every session mounted and started, hidden pages included; the split laid out at the
//! ratio; keyboard focus following the model; the inactive-pane wash following the focus; a covered pane taken over
//! by a key press.
//!
//! Panes run `/bin/sh` with no `NGTERM_*` or `AGTERM_*` variable inherited (AGENTS.md > Never touch the user's
//! running ngterm); the test launcher runs `exec cat` whatever the launch asked, the live session host is a fake.

use std::path::Path;
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui_kit::{Entity, TestAppContext, VisualTestContext, px, size};
use ngterm_core::held_questions::HeldQuestions;
use ngterm_core::live::support::Inputs;
use ngterm_core::model::NewSession;
use ngterm_core::pane_env::uuid_string;
use ngterm_core::persist::RestoreMode;
use ngterm_core::phones::push::{Alert, AlertSender, Answer, Delivery};
use ngterm_core::phones::{AuthorizedPhones, PhoneKey, PhonePush, PushBook};
use ngterm_core::remote::tree::{RemoteCommandResult, RemoteCommandRunner};
use ngterm_core::restore::mode::RestoreLaunchDecision;
use ngterm_core::{CoreConfig, CoreState, LiveInstall};
use ngterm_host::fakes::{FakeActivity, FakeSessionHost};
use ngterm_host::{HostActivity, MainLoop, MainLoopClosed, MainTask, SessionHost};
use ngterm_proto::command::{AskCmd, QuestionCmd, SessionCmd};
use ngterm_proto::{AppIdentity, Args, Command, ControlLiveEndpoint, Request};
use ngterm_term::{Launch, Pane, PaneCommand, PaneConfig};

use super::*;
use crate::pane::tests::{idle_command, three_sessions};
use crate::terminal::{QuitAtEnd, Spawn};

const DEADLINE: Duration = Duration::from_secs(20);
/// How long [`Harness::quiet`] waits with nothing posted.
const QUIET: Duration = Duration::from_secs(1);

// MARK: - the plan

#[test]
fn every_session_gets_a_page_and_the_selected_one_shows() {
    let (library, window, ids) = three_sessions();
    let plan = plan(&library, Some(window), &HashSet::new());
    let added: Vec<Uuid> = plan.add.iter().map(|spec| spec.session).collect();
    assert_eq!(added, ids, "every session, the background one included, in tree order");
    assert!(plan.remove.is_empty());
    assert_eq!(plan.shown, Some(ids[0]));
    let background = &plan.add[2];
    assert_eq!(background.cwd, "/var");
    assert_eq!(background.command.as_deref(), Some("htop"));
    assert!(background.wait);
}

#[test]
fn mounted_pages_stay_and_gone_sessions_lose_theirs() {
    let (mut library, window, ids) = three_sessions();
    let mounted: HashSet<Uuid> = ids.iter().copied().collect();
    assert_eq!(
        plan(&library, Some(window), &mounted),
        DeckPlan {
            shown: Some(ids[0]),
            ..DeckPlan::default()
        }
    );
    let store = library.store_mut(window).unwrap();
    store.close_session(ids[0]);
    let plan = plan(&library, Some(window), &mounted);
    assert!(plan.add.is_empty());
    assert_eq!(plan.remove, vec![ids[0]]);
    assert_eq!(plan.shown, library.store(window).unwrap().selected_session_id());
    assert_ne!(plan.shown, Some(ids[0]));
}

#[test]
fn a_session_a_soft_close_holds_keeps_its_hidden_page() {
    let (mut library, window, ids) = three_sessions();
    let mounted: HashSet<Uuid> = ids.iter().copied().collect();
    let store = library.store_mut(window).unwrap();
    assert!(store.soft_close_session(ids[1]));
    store.close_session(ids[2]);
    let plan = plan(&library, Some(window), &mounted);
    assert_eq!(
        plan.remove,
        vec![ids[2]],
        "the held session's page stays, the hard-closed one's goes"
    );
    assert!(plan.add.is_empty(), "a held session out of the tree gets no new page");
    assert_ne!(plan.shown, Some(ids[1]), "and never shows");
}

#[test]
fn no_selection_shows_no_page_and_a_closed_window_drops_every_page() {
    let (mut library, window, ids) = three_sessions();
    let mounted: HashSet<Uuid> = ids.iter().copied().collect();
    library.store_mut(window).unwrap().select_session(None);
    assert_eq!(plan(&library, Some(window), &mounted).shown, None);
    let mut sorted = ids.clone();
    sorted.sort_unstable();
    assert_eq!(plan(&library, None, &mounted).remove, sorted);
    library.new_window(None);
    library.close_window(window);
    let closed = plan(&library, Some(window), &mounted);
    assert_eq!(closed.remove, sorted);
    assert!(closed.add.is_empty() && closed.shown.is_none());
}

#[test]
fn other_windows_sessions_get_no_page() {
    let (mut library, window, ids) = three_sessions();
    let other = library.new_window(None);
    let other_session = library.store(other).unwrap().sessions().next().unwrap().id();
    let plan = plan(&library, Some(window), &HashSet::new());
    assert_eq!(plan.add.len(), ids.len());
    assert!(
        plan.add
            .iter()
            .all(|spec| spec.session != other_session && spec.window == window)
    );
}

#[test]
fn a_replacement_runs_over_the_panes_own_environment() {
    let base = vec![("A".to_owned(), "1".to_owned()), ("B".to_owned(), "2".to_owned())];
    let overlay = vec![("B".to_owned(), "3".to_owned()), ("C".to_owned(), "4".to_owned())];
    assert_eq!(
        merged_env(&base, &overlay),
        [
            ("A".to_owned(), "1".to_owned()),
            ("B".to_owned(), "3".to_owned()),
            ("C".to_owned(), "4".to_owned())
        ]
    );
}

#[test]
fn the_look_carries_the_split_divider_color() {
    let core = core_of(three_sessions().0);
    let configured = Look::of(&config_with("split-divider-color = #ff8000\n"), &core, 1.0);
    assert_eq!(configured.divider, Rgb::new(255, 128, 0), "the configured color wins");
    let themed = Look::of(&config_with("background = #000000\nforeground = #ffffff\n"), &core, 1.0);
    assert_eq!(
        themed.divider,
        ngterm_core::chrome::split_divider_color(None, Rgb::BLACK, Rgb::WHITE),
        "else the theme background a tenth toward its foreground"
    );
    assert_ne!(themed.divider, themed.background);
}

// MARK: - the deck in a window

/// A loop that keeps what is posted for the test to run; a delayed task runs at once unless the test holds them
/// (`Some`), so a timed panel stays up for the test to read.
#[derive(Default)]
struct Posted(Mutex<Vec<MainTask<AppState>>>, Mutex<Option<Vec<MainTask<AppState>>>>);

impl MainLoop<AppState> for Posted {
    fn post(&self, task: MainTask<AppState>) -> Result<(), MainLoopClosed> {
        self.0.lock().unwrap().push(task);
        Ok(())
    }

    fn post_after(&self, _: Duration, task: MainTask<AppState>) -> Result<(), MainLoopClosed> {
        if let Some(held) = self.1.lock().unwrap().as_mut() {
            held.push(task);
            return Ok(());
        }
        self.post(task)
    }
}

/// A launcher that starts [`idle_command`] whatever it is asked to launch, keeping each launch.
fn test_launcher(launches: Arc<Mutex<Vec<Launch>>>) -> pane::Launcher {
    Rc::new(move |launch: &Launch| -> Spawn {
        launches.lock().unwrap().push(launch.clone());
        let command = idle_command();
        Box::new(move |config: PaneConfig| Pane::spawn(&command, &config))
    })
}

/// A core over `library`, its state attached to a recording loop, a deck of `window` in a test window.
struct Harness<'a> {
    state: AppState,
    posted: Arc<Posted>,
    _loop: Arc<dyn MainLoop<AppState>>,
    deck: Entity<Deck>,
    window: Uuid,
    launches: Arc<Mutex<Vec<Launch>>>,
    state_dir: tempfile::TempDir,
    cx: &'a mut VisualTestContext,
    _end: QuitAtEnd,
}

fn core_of(library: WindowLibrary) -> Core {
    let mut core = Core::new(
        CoreConfig {
            app: AppIdentity::from_recorded("1.2.3", None),
            capabilities: Vec::new(),
        },
        CoreState {
            library,
            ..CoreState::default()
        },
    );
    // the tests type the Linux chords
    core.set_keymap_os(ngterm_core::keymap::KeymapOs::Linux);
    core
}

fn harness(cx: &mut TestAppContext, core: Core, window: Uuid) -> Harness<'_> {
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let spawner = test_launcher(Arc::clone(&recorded));
    harness_with(cx, core, window, recorded, spawner)
}

/// [`harness`] with its terminals launched by `launcher`, which records into `launches`.
fn harness_with(
    cx: &mut TestAppContext,
    core: Core,
    window: Uuid,
    launches: Arc<Mutex<Vec<Launch>>>,
    spawner: pane::Launcher,
) -> Harness<'_> {
    // the panes' threads wake their pumps from outside the test scheduler
    cx.executor().allow_parking();
    let posted = Arc::new(Posted::default());
    let main_loop: Arc<dyn MainLoop<AppState>> = Arc::clone(&posted) as _;
    let mut state = AppState::new(core);
    state.attach(Arc::downgrade(&main_loop));
    let state_dir = tempfile::tempdir().unwrap();
    let env = Rc::new(DeckEnv::new(
        PaneContext {
            socket: "/tmp/ngterm-test.sock".to_owned(),
            program_version: "1.2.3".to_owned(),
        },
        spawner,
        TerminalConfig::default(),
        Arc::downgrade(&main_loop),
        Watermarks {
            state_dir: state_dir.path().to_path_buf(),
            config_with: Rc::new(config_with),
        },
    ));
    let end = QuitAtEnd(cx.clone());
    let (deck, cx) = cx.add_window_view(|_, _| Deck::new(window, env));
    cx.simulate_scale_factor_change(1.0);
    cx.simulate_resize(size(px(803.), px(600.)));
    // an active window, so focus moves reach the focus listeners as on a desktop
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    Harness {
        state,
        posted,
        _loop: main_loop,
        deck,
        window,
        launches,
        state_dir,
        cx,
        _end: end,
    }
}

/// The default config with `overlay` loaded over it, as the app loads a terminal's own overlay over its config.
pub(crate) fn config_with(overlay: &str) -> TerminalConfig {
    let mut loader = ngterm_core::ghostty_config::Loader::new(None);
    loader.load_text("overlay", overlay);
    TerminalConfig::from_ghostty(&loader.finish().finalize(false, &[]).config)
}

impl Harness<'_> {
    /// Runs the posted tasks, reconciles the deck, hands the granted panes their seeds and lets the app run: one turn
    /// of the app's loop and the windows' sync.
    fn turn(&mut self) {
        loop {
            let tasks = std::mem::take(&mut *self.posted.0.lock().unwrap());
            if tasks.is_empty() {
                break;
            }
            for task in tasks {
                task(&mut self.state);
            }
        }
        let (deck, state) = (self.deck.clone(), &mut self.state);
        let focused = self
            .cx
            .update(|window, cx| deck.update(cx, |deck, cx| deck.reconcile(&mut state.core, false, window, cx)));
        if focused {
            self.state.settle();
        }
        self.state.core.clear_pane_focus_requests();
        for grant in self.state.take_spawns() {
            self.deck.read_with(self.cx, |deck, _| deck.launch(&grant));
        }
        crate::terminal::run_frame(self.cx);
    }

    /// Turns until the panes' threads have posted nothing for [`QUIET`], or fails: what a pseudoconsole sends on its own
    /// once a pane starts (Windows' title and screen setup, whatever the program prints) is in before a test counts
    /// what one action posts.
    fn quiet(&mut self) {
        let deadline = Instant::now() + DEADLINE;
        let mut calm = Instant::now();
        loop {
            if !self.posted.0.lock().unwrap().is_empty() {
                calm = Instant::now();
            }
            self.turn();
            if calm.elapsed() >= QUIET {
                return;
            }
            assert!(Instant::now() < deadline, "timed out waiting for the panes to go quiet");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Turns until `done` holds (the panes' threads run meanwhile), or fails.
    fn until(&mut self, what: &str, done: impl FnMut(&mut Self) -> bool) {
        assert!(self.turns_until(done), "timed out waiting for {what}");
    }

    /// Turns until `done` holds or [`DEADLINE`] passes; whether it held.
    fn turns_until(&mut self, mut done: impl FnMut(&mut Self) -> bool) -> bool {
        let deadline = Instant::now() + DEADLINE;
        loop {
            self.turn();
            if done(self) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn store(&mut self) -> &mut ngterm_core::model::AppStore {
        self.state.core.library_mut().store_mut(self.window).unwrap()
    }

    fn session(&self, id: Uuid) -> &Session {
        self.state
            .core
            .library()
            .store(self.window)
            .unwrap()
            .session(id)
            .unwrap()
    }

    /// The token of `session`'s pane in role `pane`.
    fn token(&self, session: Uuid, pane: StatusPane) -> String {
        self.session(session)
            .pane_slot(pane)
            .get()
            .map(|surface| surface.pane_token().to_owned())
            .expect("the pane has a terminal")
    }

    fn realized(&self, session: Uuid, pane: StatusPane) -> bool {
        self.session(session)
            .pane_slot(pane)
            .get()
            .is_some_and(ngterm_host::Surface::is_realized)
    }

    fn shared(&mut self, session: Uuid, token: &str) -> Rc<Shared> {
        self.deck.read_with(self.cx, |deck, _| {
            Rc::clone(deck.terminal(session, token).expect("a terminal").shared())
        })
    }

    /// Whether the terminal carrying `token` holds the window's keyboard.
    fn focused(&mut self, session: Uuid, token: &str) -> bool {
        let deck = self.deck.clone();
        let token = token.to_owned();
        self.cx.update(|window, cx| {
            let handle = deck
                .read(cx)
                .terminal(session, &token)
                .map(|pane| pane.focus_handle(cx));
            handle.is_some_and(|handle| handle.is_focused(window))
        })
    }

    fn shown(&mut self, session: Uuid, token: &str) -> bool {
        self.deck.read_with(self.cx, |deck, cx| {
            deck.terminal(session, token)
                .is_some_and(|pane| pane.view.read(cx).is_shown())
        })
    }

    /// The pane's grid, as its program sees it.
    fn cols(&mut self, session: Uuid, token: &str) -> u16 {
        self.shared(session, token)
            .pane()
            .map_or(0, |pane| pane.frame().frame.cols)
    }

    fn wait_for_cols(&mut self, session: Uuid, token: &str) -> u16 {
        let mut cols = 0;
        self.until("the pane's first frame", |h| {
            cols = h.cols(session, token);
            cols > 0
        });
        cols
    }

    fn dispatch(&mut self, cmd: Command, session: Uuid, edit: impl FnOnce(&mut Args)) {
        let mut args = Args::default();
        edit(&mut args);
        let response = self.state.core.dispatch(&Request {
            cmd,
            target: Some(uuid_string(session)),
            args: Some(args),
        });
        assert!(response.ok, "{response:?}");
        self.state.settle();
    }
}

#[gpui_kit::test]
fn every_session_mounts_and_starts_while_only_the_selected_one_shows(cx: &mut TestAppContext) {
    let (library, window, ids) = three_sessions();
    let mut h = harness(cx, core_of(library), window);
    h.until("every pane to start", |h| {
        ids.iter().all(|id| h.realized(*id, StatusPane::Left))
    });
    let launched: Vec<Option<String>> = h
        .launches
        .lock()
        .unwrap()
        .iter()
        .map(|launch| launch.command.clone())
        .collect();
    assert_eq!(
        launched.len(),
        3,
        "each pane launched once, with its seed: {launched:?}"
    );
    assert!(
        launched.contains(&Some("htop".to_owned())),
        "the background session's command"
    );
    for (index, id) in ids.iter().enumerate() {
        let token = h.token(*id, StatusPane::Left);
        assert_eq!(h.shown(*id, &token), index == 0, "only the selected page draws");
    }
    h.deck.read_with(h.cx, |deck, _| assert_eq!(deck.shown(), Some(ids[0])));
    let first = h.token(ids[0], StatusPane::Left);
    assert!(h.focused(ids[0], &first), "the shown pane has the keyboard");

    // selecting another session is a visibility flip, never a new terminal
    h.store().select_session(Some(ids[2]));
    h.state.settle();
    h.turn();
    let third = h.token(ids[2], StatusPane::Left);
    assert!(h.shown(ids[2], &third) && !h.shown(ids[0], &first));
    assert!(h.focused(ids[2], &third), "the keyboard follows the selection");
    assert_eq!(h.launches.lock().unwrap().len(), 3);

    // a closed session's page goes
    h.store().close_session(ids[1]);
    h.state.settle();
    h.turn();
    h.deck.read_with(h.cx, |deck, _| assert!(deck.page(ids[1]).is_none()));
}

/// Lazy restore: every restored session gets its page, but only the selected one starts; another starts once it is
/// selected, or once a command needs its terminal.
#[gpui_kit::test]
fn a_restored_session_starts_only_once_it_is_shown(cx: &mut TestAppContext) {
    let (mut library, window, ids) = three_sessions();
    let store = library.store_mut(window).unwrap();
    for id in &ids {
        store.session_mut(*id).unwrap().was_restored = true;
    }
    let mut core = core_of(library);
    core.wake_shown_sessions();
    let mut h = harness(cx, core, window);
    h.until("the selected pane to start", |h| h.realized(ids[0], StatusPane::Left));
    // a few more turns, which would start an eager deck's background panes
    for _ in 0..20 {
        h.turn();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!h.realized(ids[1], StatusPane::Left) && !h.realized(ids[2], StatusPane::Left));
    assert_eq!(h.launches.lock().unwrap().len(), 1);
    h.deck
        .read_with(h.cx, |deck, _| assert!(ids.iter().all(|id| deck.page(*id).is_some())));

    h.store().select_session(Some(ids[2]));
    h.state.settle();
    h.until("the selected pane to start", |h| h.realized(ids[2], StatusPane::Left));
    assert!(!h.realized(ids[1], StatusPane::Left));

    // a command that needs the terminal wakes it without selecting it, though it finds it unrealized itself
    let response = h.state.core.dispatch(&Request {
        cmd: Command::Font(ngterm_proto::command::FontCmd::Inc),
        target: Some(uuid_string(ids[1])),
        args: None,
    });
    assert_eq!(response.error.as_deref(), Some("session not realized"));
    h.state.settle();
    h.until("the typed-into pane to start", |h| h.realized(ids[1], StatusPane::Left));
    h.deck.read_with(h.cx, |deck, _| assert_eq!(deck.shown(), Some(ids[2])));
    assert_eq!(h.launches.lock().unwrap().len(), 3);
}

/// One session in two windows has a terminal in each, with the same pane token, and each terminal asks for its own
/// launch: a deck whose terminal already runs leaves the grant to the window whose terminal still waits for one.
#[gpui_kit::test]
fn a_grant_passes_a_running_terminal_by_for_one_that_waits(cx: &mut TestAppContext) {
    let (mut library, window, ids) = three_sessions();
    let store = library.store_mut(window).unwrap();
    for id in &ids {
        store.session_mut(*id).unwrap().was_restored = true;
    }
    let mut core = core_of(library);
    core.wake_shown_sessions();
    let mut h = harness(cx, core, window);
    h.until("the selected pane to start", |h| h.realized(ids[0], StatusPane::Left));
    let grant = |h: &Harness<'_>, id: Uuid| PaneSpawn {
        session: id,
        token: h.token(id, StatusPane::Left),
        seed: LaunchSeed::default(),
    };

    let running = grant(&h, ids[0]);
    assert!(
        !h.deck.read_with(h.cx, |deck, _| deck.launch(&running)),
        "a running terminal takes no second launch"
    );
    let waiting = grant(&h, ids[1]);
    assert!(h.deck.read_with(h.cx, |deck, _| deck.launch(&waiting)));
    h.until("the granted pane to start", |h| h.realized(ids[1], StatusPane::Left));
    assert!(
        !h.deck.read_with(h.cx, |deck, _| deck.launch(&waiting)),
        "a started terminal takes no second launch"
    );
    assert_eq!(h.launches.lock().unwrap().len(), 2);
}

/// A terminal that asked for its launch and took another window's grant before the ask ran asks the core for nothing:
/// a second seed of a live pane would start a lead attachment no running terminal reports under.
#[gpui_kit::test]
fn a_terminal_a_grant_started_drops_its_queued_ask(cx: &mut TestAppContext) {
    let (mut library, window, ids) = three_sessions();
    let store = library.store_mut(window).unwrap();
    for id in &ids {
        store.session_mut(*id).unwrap().was_restored = true;
    }
    let mut core = core_of(library);
    core.wake_shown_sessions();
    let mut h = harness(cx, core, window);
    h.turn();
    assert!(
        !h.posted.0.lock().unwrap().is_empty(),
        "the shown pane asked for its launch"
    );
    let grant = PaneSpawn {
        session: ids[0],
        token: h.token(ids[0], StatusPane::Left),
        seed: LaunchSeed::default(),
    };
    assert!(h.deck.read_with(h.cx, |deck, _| deck.launch(&grant)));
    let tasks = std::mem::take(&mut *h.posted.0.lock().unwrap());
    for task in tasks {
        task(&mut h.state);
    }
    assert_eq!(h.state.take_spawns(), Vec::new(), "the ask seeded nothing");
}

#[gpui_kit::test]
fn a_shown_split_lays_both_panes_out_at_the_ratio_and_focus_follows_the_model(cx: &mut TestAppContext) {
    let (library, window, ids) = three_sessions();
    let mut h = harness(cx, core_of(library), window);
    let session = ids[0];
    h.until("the primary to start", |h| h.realized(session, StatusPane::Left));
    let primary = h.token(session, StatusPane::Left);
    // the fake face's 10 px cell, 2 px of padding each side: 803 px across is 79 columns
    h.until("the lone pane's grid", |h| h.cols(session, &primary) == 79);

    h.dispatch(Command::Session(SessionCmd::Split), session, |_| {});
    h.until("the split pane to start", |h| h.realized(session, StatusPane::Right));
    let split = h.token(session, StatusPane::Right);
    assert_eq!(
        h.session(session).split.ratio,
        Some(ngterm_core::model::pane::SPLIT_RATIO_DEFAULT),
        "a shown split reports its ratio"
    );
    // 802 px of content split evenly: 401 each, 39 columns
    h.until("the even split", |h| {
        h.cols(session, &primary) == 39 && h.cols(session, &split) == 39
    });
    assert!(h.shown(session, &primary) && h.shown(session, &split));
    assert!(h.focused(session, &split), "a new split's pane takes the keyboard");

    // a dragged ratio stored by the model lays the panes out anew
    h.state.set_split_ratio(session, 0.25);
    h.turn();
    // 802 * 0.25 = 200.5 rounds to 201 px for the primary, 601 px for the split: 19 and 59 columns
    h.until("the moved divider", |h| {
        h.cols(session, &primary) == 19 && h.cols(session, &split) == 59
    });

    // `session.focus` moves the keyboard to the pane it names
    h.dispatch(Command::Session(SessionCmd::Focus), session, |args| {
        args.pane = Some("left".to_owned());
    });
    h.turn();
    assert!(h.focused(session, &primary) && !h.focused(session, &split));
    assert!(!h.session(session).split.focused, "the model's split focus moved");

    // hiding the split shows the focused pane alone, the other one keeps running unseen
    h.dispatch(Command::Session(SessionCmd::Split), session, |args| {
        args.mode = Some("off".to_owned());
    });
    h.turn();
    assert!(h.shown(session, &primary) && !h.shown(session, &split));
    assert!(h.realized(session, StatusPane::Right));
    h.until("the lone pane's grid again", |h| h.cols(session, &primary) == 79);
}

/// Upstream's `TerminalDeckTests` and `SplitRatioAccessorTests` for #995: switching to or from a left/right split
/// session leaves both panes' grids alone, as every page lays out at the deck's own bounds, shown or not.
#[gpui_kit::test]
fn switching_to_and_from_a_left_right_split_keeps_both_panes_grids(cx: &mut TestAppContext) {
    let (library, window, ids) = three_sessions();
    let mut h = harness(cx, core_of(library), window);
    let (split, plain) = (ids[0], ids[1]);
    h.dispatch(Command::Session(SessionCmd::Split), split, |_| {});
    h.until("both panes to start", |h| {
        h.realized(split, StatusPane::Left) && h.realized(split, StatusPane::Right)
    });
    let panes = [h.token(split, StatusPane::Left), h.token(split, StatusPane::Right)];
    h.until("the even split", |h| panes.iter().all(|pane| h.cols(split, pane) == 39));
    let grids = |h: &mut Harness<'_>| -> Vec<(u16, usize)> {
        panes
            .iter()
            .map(|pane| {
                h.shared(split, pane).pane().map_or((0, 0), |pane| {
                    let frame = pane.frame();
                    (frame.frame.cols, frame.frame.rows.len())
                })
            })
            .collect()
    };
    h.quiet();
    let laid_out = grids(&mut h);
    for selected in [plain, split, plain, split] {
        h.store().select_session(Some(selected));
        h.state.settle();
        h.quiet();
        assert_eq!(
            grids(&mut h),
            laid_out,
            "a switch to {selected} resized the split's panes"
        );
    }
}

/// Two mounted splits with distinct axes and divider positions, as upstream's offscreen cursor regressions require.
fn two_split_sessions(cx: &mut TestAppContext) -> (Harness<'_>, [Uuid; 2]) {
    let (library, window, ids) = three_sessions();
    let mut h = harness(cx, core_of(library), window);
    let sessions = [ids[0], ids[1]];
    for (session, axis, ratio) in [(sessions[0], "vertical", 0.25), (sessions[1], "horizontal", 0.7)] {
        h.dispatch(Command::Session(SessionCmd::Split), session, |args| {
            args.axis = Some(axis.to_owned());
        });
        h.state.set_split_ratio(session, ratio);
    }
    h.until("both split sessions to start", |h| {
        sessions
            .iter()
            .all(|id| h.realized(*id, StatusPane::Left) && h.realized(*id, StatusPane::Right))
    });
    (h, sessions)
}

/// Dispatch a real pointer drag, observing which page's press handler ran before the gesture ends.
fn drag_split_at(h: &mut Harness<'_>, session: Uuid, from: (f32, f32), to: (f32, f32)) -> bool {
    use gpui_kit::{Modifiers, MouseButton, point};
    let from = point(px(from.0), px(from.1));
    let to = point(px(to.0), px(to.1));
    h.cx.simulate_mouse_move(from, None, Modifiers::default());
    h.cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    h.cx.run_until_parked();
    let grabbed = h
        .deck
        .read_with(h.cx, |deck, _| deck.page(session).unwrap().state.dragging());
    h.cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::default());
    h.cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
    h.turn();
    grabbed
}

fn assert_only_divider_painted(h: &mut Harness<'_>, shown: &'static str, hidden: &'static str) {
    assert!(h.cx.debug_bounds(shown).is_some());
    assert!(h.cx.debug_bounds(hidden).is_none());
}

/// A hidden Div exits before painting its children: the missing marker also proves the cursor-bearing divider
/// never paints and therefore cannot install a resize cursor. Pointer events exercise the actual GPUI hit testing.
#[gpui_kit::test]
fn hidden_split_dividers_install_no_cursor_or_drag_handler_and_return_when_selected(cx: &mut TestAppContext) {
    let (mut h, [first, second]) = two_split_sessions(cx);
    assert_only_divider_painted(&mut h, "split-divider-left-right", "split-divider-top-bottom");
    assert!(!drag_split_at(&mut h, second, (100., 420.), (100., 480.)));
    assert_eq!(h.session(second).split.ratio, Some(0.7));
    assert_eq!(h.session(first).split.ratio, Some(0.25));
    assert!(drag_split_at(&mut h, first, (201., 100.), (281., 100.)));
    let first_ratio = h.session(first).split.ratio.unwrap();
    assert!(first_ratio > 0.3, "the visible split still receives its drag");
    assert_eq!(h.session(second).split.ratio, Some(0.7));

    h.store().select_session(Some(second));
    h.state.settle();
    h.turn();
    assert_only_divider_painted(&mut h, "split-divider-top-bottom", "split-divider-left-right");
    assert!(!drag_split_at(&mut h, first, (281., 100.), (341., 100.)));
    assert_eq!(h.session(first).split.ratio, Some(first_ratio));
    assert!(drag_split_at(&mut h, second, (100., 420.), (100., 480.)));
    assert!(h.session(second).split.ratio.unwrap() > 0.75);

    h.store().select_session(Some(first));
    h.state.settle();
    h.turn();
    assert_only_divider_painted(&mut h, "split-divider-left-right", "split-divider-top-bottom");
    assert!(drag_split_at(&mut h, first, (281., 100.), (321., 100.)));
    assert!(h.session(first).split.ratio.unwrap() > first_ratio);
}

#[gpui_kit::test]
fn a_session_ask_suppresses_divider_input_until_dismissed(cx: &mut TestAppContext) {
    let (mut h, [first, second]) = two_split_sessions(cx);
    open_terminal_ask_over(&mut h, first, None);
    h.turn();
    assert!(ask_focused(&mut h, first));
    assert!(!drag_split_at(&mut h, first, (201., 100.), (281., 100.)));
    assert_eq!(h.session(first).split.ratio, Some(0.25));
    assert_eq!(h.session(second).split.ratio, Some(0.7));
    h.cx.simulate_keystrokes("escape");
    h.turn();
    assert!(h.session(first).ask().is_none());
    assert!(drag_split_at(&mut h, first, (201., 100.), (281., 100.)));
    assert!(h.session(first).split.ratio.unwrap() > 0.3);
}

#[gpui_kit::test]
fn resizing_and_removing_a_hidden_split_preserves_the_stored_ratios_and_shown_divider(cx: &mut TestAppContext) {
    let (mut h, [first, second]) = two_split_sessions(cx);
    for (width, height) in [(403., 300.), (803., 600.)] {
        h.cx.simulate_resize(size(px(width), px(height)));
        h.turn();
        assert_eq!(h.session(first).split.ratio, Some(0.25));
        assert_eq!(
            h.session(second).split.ratio,
            Some(0.7),
            "offscreen layout cannot capture a new ratio"
        );
    }
    h.store().select_session(Some(second));
    h.state.settle();
    h.turn();
    let restored = h.cx.debug_bounds("split-divider-top-bottom").unwrap();
    assert!(
        (f32::from(restored.center().y) - 420.).abs() < 2.,
        "the offscreen ratio is restored on selection"
    );
    h.store().select_session(Some(first));
    h.store().close_session(second);
    h.state.settle();
    h.turn();
    h.deck.read_with(h.cx, |deck, _| assert!(deck.page(second).is_none()));
    assert!(
        h.cx.debug_bounds("split-divider-top-bottom").is_none(),
        "a detached page has no cursor-bearing element"
    );
    assert!(
        drag_split_at(&mut h, first, (201., 100.), (281., 100.)),
        "removing one split leaves the other interactive"
    );
}

#[gpui_kit::test]
fn queued_focus_moves_settle_on_the_last_one(cx: &mut TestAppContext) {
    let (library, window, ids) = three_sessions();
    let mut h = harness(cx, core_of(library), window);
    let session = ids[0];
    h.dispatch(Command::Session(SessionCmd::Split), session, |_| {});
    h.until("both panes to start", |h| {
        h.realized(session, StatusPane::Left) && h.realized(session, StatusPane::Right)
    });
    let (primary, split) = (h.token(session, StatusPane::Left), h.token(session, StatusPane::Right));

    // the deck's own focus moves reach the model as they happen: none waits in the queue to undo a later one
    for _ in 0..3 {
        for (pane, token) in [("left", &primary), ("right", &split)] {
            h.dispatch(Command::Session(SessionCmd::Focus), session, |args| {
                args.pane = Some(pane.to_owned());
            });
            h.turn();
            assert!(h.focused(session, token), "{pane} holds the keyboard");
        }
    }
    h.turn();
    h.turn();
    assert!(h.focused(session, &split), "the last move holds the keyboard");
    assert!(h.session(session).split.focused, "the model's focus is the last move's");
}

/// Gives the terminal carrying `token` the keyboard as a click would, and lets its focus listeners run.
fn click_focus(h: &mut Harness<'_>, session: Uuid, token: &str) {
    let deck = h.deck.clone();
    h.cx.update(|window, cx| {
        let handle = deck.read(cx).terminal(session, token).unwrap().focus_handle(cx);
        window.focus(&handle, cx);
    });
    h.cx.run_until_parked();
}

/// Reconciles the deck without running the queued tasks first: a sync that comes before them.
fn reconcile_only(h: &mut Harness<'_>) -> bool {
    let (deck, state) = (h.deck.clone(), &mut h.state);
    h.cx.update(|window, cx| deck.update(cx, |deck, cx| deck.reconcile(&mut state.core, false, window, cx)))
}

#[gpui_kit::test]
fn a_users_focus_move_outlasts_a_sync_before_its_report(cx: &mut TestAppContext) {
    let (library, window, ids) = three_sessions();
    let mut h = harness(cx, core_of(library), window);
    let session = ids[0];
    h.dispatch(Command::Session(SessionCmd::Split), session, |_| {});
    h.until("both panes to start", |h| {
        h.realized(session, StatusPane::Left) && h.realized(session, StatusPane::Right)
    });
    let (primary, split) = (h.token(session, StatusPane::Left), h.token(session, StatusPane::Right));
    assert!(h.session(session).split.focused, "the new split's pane has the focus");

    // a click's report is queued behind whatever the main loop runs first; a sync before it keeps the user's pane
    click_focus(&mut h, session, &primary);
    assert!(!reconcile_only(&mut h), "the deck gave no focus of its own");
    assert!(h.focused(session, &primary), "the sync did not take the click back");
    h.turn();
    assert!(!h.session(session).split.focused, "the click's report landed");
    assert!(h.focused(session, &primary));

    // a report a later move overtook is dropped when it runs
    click_focus(&mut h, session, &split);
    h.store().select_session(Some(ids[1]));
    h.state.settle();
    let _gave = reconcile_only(&mut h);
    assert_eq!(h.deck.read_with(h.cx, |deck, _| deck.shown()), Some(ids[1]));
    h.turn();
    assert!(
        !h.session(session).split.focused,
        "the overtaken report changed nothing"
    );
}

/// Gives a focus handle outside the deck the keyboard, as a popup or a text field takes it.
fn focus_elsewhere(h: &mut Harness<'_>) -> gpui_kit::FocusHandle {
    let handle = h.cx.update(|window, cx| {
        let handle = cx.focus_handle();
        window.focus(&handle, cx);
        handle
    });
    h.cx.run_until_parked();
    handle
}

fn hold(h: &mut Harness<'_>, held: bool, owner: Option<&gpui_kit::FocusHandle>) {
    h.deck.update(h.cx, |deck, _| deck.hold_keyboard(held, owner.cloned()));
}

#[gpui_kit::test]
fn a_held_keyboard_stays_with_its_popup_until_it_closes(cx: &mut TestAppContext) {
    let (library, window, ids) = three_sessions();
    let mut h = harness(cx, core_of(library), window);
    let (first, second, third) = (ids[0], ids[1], ids[2]);
    h.until("the panes to start", |h| {
        ids.iter().all(|id| h.realized(*id, StatusPane::Left))
    });
    let tokens: Vec<String> = ids.iter().map(|id| h.token(*id, StatusPane::Left)).collect();
    assert!(h.focused(first, &tokens[0]));

    // the sidebar's row menu holds the keyboard while the selection a right-click narrowed lands
    let menu = focus_elsewhere(&mut h);
    hold(&mut h, true, None);
    h.store().select_session(Some(second));
    h.state.settle();
    h.turn();
    assert_eq!(h.deck.read_with(h.cx, |deck, _| deck.shown()), Some(second));
    assert!(
        h.cx.update(|window, _| menu.is_focused(window)),
        "the menu keeps the keyboard"
    );
    // it closes, handing the keyboard back to the terminal it took it from: the shown one takes it
    click_focus(&mut h, first, &tokens[0]);
    hold(&mut h, false, None);
    h.turn();
    assert!(h.focused(second, &tokens[1]), "the shown terminal takes the keyboard");

    // an item that gave the keyboard to a field of its own (Rename) keeps it there
    let _menu = focus_elsewhere(&mut h);
    hold(&mut h, true, None);
    h.store().select_session(Some(third));
    h.state.settle();
    h.turn();
    let field = focus_elsewhere(&mut h);
    hold(&mut h, false, Some(&field));
    h.turn();
    h.turn();
    assert!(h.cx.update(|window, _| field.is_focused(window)), "the field keeps it");
    assert!(!h.focused(third, &tokens[2]));

    // the popup hands the keyboard back to a field gone meanwhile (a rename the outside press committed): the
    // shown terminal still takes it
    let _menu = focus_elsewhere(&mut h);
    hold(&mut h, true, None);
    h.store().select_session(Some(first));
    h.state.settle();
    h.turn();
    let _stale = focus_elsewhere(&mut h);
    hold(&mut h, false, None);
    h.turn();
    assert!(h.focused(first, &tokens[0]), "a focus no live owner holds yields");

    // an item that moves nothing (Reload Keymap) closes a popup that kept the keyboard: the terminal takes it back
    let _menu = focus_elsewhere(&mut h);
    hold(&mut h, true, None);
    h.turn();
    hold(&mut h, false, None);
    h.turn();
    assert!(
        h.focused(first, &tokens[0]),
        "the shown terminal takes the keyboard back"
    );

    // the find bar had the keyboard, and the popup gives it back there though nothing moved: the bar keeps it
    let (keeper, find) = (focus_elsewhere(&mut h), focus_elsewhere(&mut h));
    h.deck
        .update(h.cx, |deck, _| deck.set_fields(keeper, Some(find.clone())));
    let _menu = focus_elsewhere(&mut h);
    hold(&mut h, true, None);
    h.turn();
    h.cx.update(|window, cx| window.focus(&find, cx));
    hold(&mut h, false, None);
    h.turn();
    assert!(
        h.cx.update(|window, _| find.is_focused(window)),
        "the find bar keeps it"
    );
    assert!(!h.focused(first, &tokens[0]));
}

#[gpui_kit::test]
fn the_inactive_pane_wash_follows_the_focus(cx: &mut TestAppContext) {
    let (library, window, ids) = three_sessions();
    let mut h = harness(cx, core_of(library), window);
    let session = ids[0];
    h.dispatch(Command::Session(SessionCmd::Split), session, |_| {});
    h.until("both panes to start", |h| {
        h.realized(session, StatusPane::Left) && h.realized(session, StatusPane::Right)
    });
    let wash = |h: &mut Harness<'_>| {
        h.deck
            .read_with(h.cx, |deck, _| deck.page(session).unwrap().washes().pane)
    };
    let muted = wash(&mut h).expect("the unfocused pane is washed");
    assert_eq!(muted.slot, Slot::Primary, "the split has the focus");
    assert!(!muted.overlay);
    assert!((muted.opacity - 0.4).abs() < 1e-9, "the default strength 5");

    h.dispatch(Command::Session(SessionCmd::Focus), session, |args| {
        args.pane = Some("left".to_owned());
    });
    h.turn();
    assert_eq!(
        wash(&mut h).map(|muted| muted.slot),
        Some(Slot::Split),
        "the wash moved"
    );

    // a page off screen washes nothing
    h.store().select_session(Some(ids[1]));
    h.state.settle();
    h.turn();
    assert_eq!(wash(&mut h), None);
}

/// A resources directory holding the zsh integration a live wrap checks for.
fn live_resources() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let integration = dir.path().join("shell-integration/zsh");
    std::fs::create_dir_all(&integration).unwrap();
    std::fs::write(integration.join(".zshenv"), "").unwrap();
    dir
}

/// The core of `library` with live sessions over a fake session host.
fn live_core(library: WindowLibrary, resources: &Path) -> Core {
    live_core_on(library, resources, Arc::new(FakeSessionHost::new()))
}

/// [`live_core`] over `host`.
fn live_core_on(library: WindowLibrary, resources: &Path, host: Arc<dyn SessionHost>) -> Core {
    let mut core = core_of(library);
    core.set_restore_launch(RestoreLaunchDecision::new(RestoreMode::Live, None));
    core.install_live_sessions(LiveInstall {
        host,
        endpoint: ControlLiveEndpoint {
            peer: None,
            attach_bridge: None,
            executable: "/opt/ngterm/bin/ngterm-session".to_owned(),
            socket_directory: "/tmp/ngterm-live-test".to_owned(),
        },
        wrap: Inputs {
            // an executable file, as the wrap requires
            executable: if cfg!(windows) {
                std::env::current_exe().unwrap()
            } else {
                "/bin/sh".into()
            },
            login_shell: Some("/bin/zsh".to_owned()),
            resources_dir: Some(resources.to_path_buf()),
            state_dir: resources.join("state"),
            ..Inputs::default()
        },
        state_dir: resources.to_path_buf(),
        outdated_before: None,
    });
    core
}

/// The attachment nonce of the first live launch.
fn first_live_nonce(h: &Harness<'_>) -> String {
    let launches = h.launches.lock().unwrap();
    launches
        .iter()
        .find_map(|launch| {
            launch
                .env
                .iter()
                .find(|(key, _)| key == "NGTERM_LIVE_MANAGED")
                .map(|(_, value)| value.clone())
        })
        .expect("a live launch carries its attachment")
}

/// The title of the lead cover over the pane carrying `token`.
fn cover_title(h: &Harness<'_>, session: Uuid, token: &str) -> Option<&'static str> {
    h.deck.read_with(h.cx, |deck, _| {
        deck.page(session)?.cover(token)?.cover.as_ref().map(|lead| lead.title)
    })
}

/// A live pane another client leads, covered and holding its keys: its harness, session, token and terminal.
fn covered_live_pane<'a>(cx: &'a mut TestAppContext, resources: &Path) -> (Harness<'a>, Uuid, String, Rc<Shared>) {
    let mut library = WindowLibrary::seeded("/home/u");
    let window = library.active_window_id().unwrap();
    let store = library.store_mut(window).unwrap();
    let session = store.sessions().next().unwrap().id();
    let workspace = store.workspaces()[0].id();
    store.add_session(workspace, NewSession::at_cwd("/srv"));
    store.select_session(Some(session));
    let mut h = harness(cx, live_core(library, resources), window);
    h.until("the live pane to start", |h| h.realized(session, StatusPane::Left));
    let token = h.token(session, StatusPane::Left);
    let nonce = first_live_nonce(&h);
    let shared = h.shared(session, &token);
    assert!(shared.is_live(), "the seed made the terminal a live client");
    assert!(!shared.holds_keys());

    // another client leads: the pane is covered and holds its keys
    let report = ngterm_core::PaneReport::Title(format!("ngterm-live-role;{nonce}:follower:1"));
    h.state.report_pane(session, &token, &report);
    h.turn();
    let cover = h
        .deck
        .read_with(h.cx, |deck, _| deck.page(session).unwrap().cover(&token).cloned());
    let cover = cover.expect("the pane has a cover");
    assert_eq!(cover.cover.map(|lead| lead.title), Some("In use from another machine"));
    assert!(cover.holds_keys && shared.holds_keys() && shared.lead_covered());
    assert!(h.focused(session, &token));
    (h, session, token, shared)
}

#[gpui_kit::test]
fn a_key_press_on_a_covered_pane_takes_it_over_in_a_fresh_terminal(cx: &mut TestAppContext) {
    let resources = live_resources();
    let (mut h, session, token, shared) = covered_live_pane(cx, resources.path());
    let clicks = h.deck.read_with(h.cx, |deck, _| {
        super::cover_clicks(h.state.poster(), session, deck.terminal(session, &token).unwrap())
    });
    // a click on the reconnect panel only retries, and a pane not waiting has nothing to retry
    click_asks_nothing(&mut h, &clicks.retry);
    // a key press takes the pane over: the core asks for a fresh attach with the claim, which replaces the terminal
    h.cx.simulate_keystrokes("a");
    h.turn();
    let replacements = h.state.core.take_pane_replacements();
    assert_eq!(replacements.len(), 1, "one takeover");
    let replacement = &replacements[0];
    assert_eq!(
        (replacement.session, replacement.token.as_str()),
        (session, token.as_str())
    );
    assert!(
        replacement
            .env
            .iter()
            .any(|(key, value)| key == "NGTERM_LIVE_MANAGED_CLAIM" && value == "1")
    );
    let (deck, state) = (h.deck.clone(), &mut h.state);
    let replaced = h.cx.update(|window, cx| {
        deck.update(cx, |deck, cx| {
            deck.replace_pane(&mut state.core, replacement, window, cx)
        })
    });
    assert!(replaced);
    h.state.core.pane_replaced(replacement);
    h.turn();
    assert!(shared.is_torn_down(), "the covered terminal is gone");
    let fresh = h.shared(session, &token);
    assert!(!Rc::ptr_eq(&fresh, &shared), "a fresh terminal carries the pane");
    assert_eq!(h.token(session, StatusPane::Left), token, "with the pane's own token");
    h.until("the fresh terminal to start", |h| h.realized(session, StatusPane::Left));
    assert!(fresh.is_live());
    assert_eq!(
        cover_title(&h, session, &token),
        Some("Taking over…"),
        "covered until the fresh attach reports"
    );
    // a click on the cover asks for what a key asks for: nothing more while a takeover is on its way
    click_asks_nothing(&mut h, &clicks.take);
}

/// The panel of a cover offers any key, also one that a binding of the terminal has.
#[gpui_kit::test]
fn a_bound_chord_on_a_covered_pane_takes_it_over(cx: &mut TestAppContext) {
    let resources = live_resources();
    let (mut h, ..) = covered_live_pane(cx, resources.path());
    h.cx.simulate_keystrokes("shift-pageup");
    h.turn();
    assert_eq!(h.state.core.take_pane_replacements().len(), 1);
}

#[gpui_kit::test]
fn a_bound_chord_closes_a_held_exit_that_a_cover_hides(cx: &mut TestAppContext) {
    let resources = live_resources();
    let (mut h, session, token, shared) = covered_live_pane(cx, resources.path());
    end_held(&mut h, session, &token);
    assert!(shared.lead_covered() && shared.holds_keys());
    h.cx.simulate_keystrokes("shift-pageup");
    h.turn();
    assert!(h.store().session(session).is_none());
}

/// What a screen reader reads in the focused terminal; `None` when the terminal gives no text.
fn read_aloud(h: &mut Harness<'_>) -> Option<String> {
    h.cx.update(|window, _| window.refresh());
    h.cx.run_until_parked();
    let update = h.cx.a11y_tree_update().expect("the window's accessibility tree");
    let tree = accesskit_consumer::Tree::new(update, true);
    let terminal = tree.state().focus().expect("a focused node");
    assert_eq!(terminal.role(), gpui_kit::Role::MultilineTextInput);
    terminal
        .supports_text_ranges()
        .then(|| terminal.document_range().text())
}

#[gpui_kit::test]
fn a_screen_reader_gets_no_text_from_below_the_lead_cover(cx: &mut TestAppContext) {
    let resources = live_resources();
    let (mut h, session, token, shared) = covered_live_pane(cx, resources.path());
    h.cx.activate_a11y();
    assert_eq!(read_aloud(&mut h), None, "the cover hides the terminal");
    let nonce = first_live_nonce(&h);
    let report = ngterm_core::PaneReport::Title(format!("ngterm-live-role;{nonce}:leader:1"));
    h.state.report_pane(session, &token, &report);
    h.until("the cover to go", |_| !shared.lead_covered());
    assert!(read_aloud(&mut h).is_some(), "the user sees the terminal again");
}

/// Another client takes and gives back the lead of a pane: the deck draws again only while the pane's cover is on the
/// screen, on its page or in a cell of the dashboard.
#[gpui_kit::test]
fn a_cover_out_of_sight_asks_for_no_frame(cx: &mut TestAppContext) {
    let resources = live_resources();
    let (mut h, session, token, shared) = covered_live_pane(cx, resources.path());
    let nonce = first_live_nonce(&h);
    let asked = Rc::new(std::cell::Cell::new(0));
    let counter = Rc::clone(&asked);
    let deck = h.deck.clone();
    h.cx.update(|_, cx| cx.observe(&deck, move |_, _| counter.set(counter.get() + 1)).detach());
    let mut covered = true;
    let mut frames_for_a_role = |h: &mut Harness<'_>| {
        h.quiet();
        asked.set(0);
        covered = !covered;
        let role = if covered { "follower" } else { "leader" };
        let report = ngterm_core::PaneReport::Title(format!("ngterm-live-role;{nonce}:{role}:1"));
        h.state.report_pane(session, &token, &report);
        h.turn();
        assert_eq!(shared.lead_covered(), covered);
        asked.get()
    };
    assert!(frames_for_a_role(&mut h) > 0, "on its page");
    let other = h.store().sessions().map(Session::id).find(|id| *id != session);
    h.store().select_session(other);
    assert_eq!(frames_for_a_role(&mut h), 0, "behind another page");
    assert_eq!(frames_for_a_role(&mut h), 0, "behind another page");
    dashboard::open_dashboard(&mut h, |args| args.targets = Some(vec![uuid_string(session)]));
    assert!(frames_for_a_role(&mut h) > 0, "in a cell");
}

/// A lead mirror (the pane's copy in a second window) shares the pane's cover: the core cannot tell which client leads,
/// so it holds its keys, and a key takes the pane over as on the pane's other terminal.
#[gpui_kit::test]
fn a_lead_mirror_of_a_covered_pane_shares_its_cover(cx: &mut TestAppContext) {
    let resources = live_resources();
    let (mut h, session, token, shared) = covered_live_pane(cx, resources.path());
    shared.set_lead_mirror(true);
    h.turn();
    let cover = h
        .deck
        .read_with(h.cx, |deck, _| deck.page(session).unwrap().cover(&token).cloned());
    assert_eq!(
        cover.and_then(|cover| cover.cover).map(|lead| lead.title),
        Some("In use from another machine")
    );
    assert!(shared.holds_keys() && shared.lead_covered());
    h.cx.simulate_keystrokes("a");
    h.turn();
    let replacements = h.state.core.take_pane_replacements();
    assert_eq!(replacements.len(), 1, "a key takes the pane over");
}

/// Runs a cover click and asserts it asked the core for no fresh attach.
fn click_asks_nothing(h: &mut Harness<'_>, click: &pane_lead::Click) {
    h.cx.update(|window, cx| click(window, cx));
    h.turn();
    assert!(h.state.core.take_pane_replacements().is_empty());
}

/// Runs `paste` on a pane another client leads: the covered text shows over the row, and the lead stays with the
/// other client (upstream's Edit ▸ Paste and `performDragOperation`).
fn assert_a_covered_pane_refuses(cx: &mut TestAppContext, paste: impl FnOnce(&mut VisualTestContext, &Path)) {
    let resources = live_resources();
    let (mut h, session, token, shared) = covered_live_pane(cx, resources.path());
    install_hud(&mut h);
    *h.posted.1.lock().unwrap() = Some(Vec::new());
    paste(h.cx, resources.path());
    let panel = |h: &Harness<'_>| h.session(session).overlay.effective_hud_spec().map(|spec| spec.message);
    h.until("the paste to end", |h| panel(h).is_some());
    assert_eq!(panel(&h), Some(format!("Paste: {}", crate::terminal::paste::COVERED)));
    assert!(
        h.state.core.take_pane_replacements().is_empty(),
        "the paste took the lead"
    );
    assert!(shared.lead_covered() && !shared.is_torn_down());
    assert_eq!(h.token(session, StatusPane::Left), token);
}

#[gpui_kit::test]
fn the_paste_chord_on_a_covered_pane_shows_the_refusal_and_keeps_the_lead(cx: &mut TestAppContext) {
    assert_a_covered_pane_refuses(cx, |cx, _| cx.simulate_keystrokes("ctrl-shift-v"));
}

#[gpui_kit::test]
fn a_drop_on_a_covered_pane_shows_the_refusal_and_keeps_the_lead(cx: &mut TestAppContext) {
    assert_a_covered_pane_refuses(cx, |cx, dir| {
        let viewport = cx.update(|window, _| window.viewport_size());
        let over = gpui_kit::point(viewport.width * 0.75, viewport.height * 0.5);
        let paths = gpui_kit::ExternalPaths(vec![dir.join("dropped.txt")].into());
        cx.simulate_event(gpui_kit::FileDropEvent::Entered { position: over, paths });
        cx.simulate_event(gpui_kit::FileDropEvent::Pending { position: over });
        cx.simulate_event(gpui_kit::FileDropEvent::Submit { position: over });
    });
}

/// The terminal of the pane `token` reports that its program ended with 1 and holds the exit.
fn end_held(h: &mut Harness<'_>, session: Uuid, token: &str) {
    let status = ngterm_term::ExitStatus {
        code: 1,
        unknown: false,
        signal: None,
        held: true,
    };
    h.deck.update_in(h.cx, |deck, window, cx| {
        let event = TerminalEvent::Pane(ngterm_term::PaneEvent::Exited(status));
        deck.terminal_event(session, token, &event, window, cx);
    });
}

#[gpui_kit::test]
fn a_held_exit_closes_its_pane_on_the_next_key(cx: &mut TestAppContext) {
    let (library, window, ids) = three_sessions();
    let mut h = harness(cx, core_of(library), window);
    let session = ids[0];
    h.until("the pane to start", |h| h.realized(session, StatusPane::Left));
    let token = h.token(session, StatusPane::Left);
    let shared = h.shared(session, &token);
    end_held(&mut h, session, &token);
    assert!(shared.holds_keys(), "a held exit waits for a key");
    assert!(
        !shared.lead_covered(),
        "a held exit takes a paste, as upstream's surface"
    );
    h.turn();
    h.cx.simulate_keystrokes("ctrl-shift-v");
    h.turn();
    assert!(
        h.state.core.library().store(window).unwrap().session(session).is_some(),
        "a binding does its action and leaves the pane"
    );
    h.cx.simulate_keystrokes("x");
    h.turn();
    assert!(
        h.state.core.library().store(window).unwrap().session(session).is_none(),
        "the key closed the pane, and its session with it"
    );
}

/// A started pane of a machine that nobody uses, which holds the question of its agent for a paired phone. The delayed
/// tasks wait in `posted.1`.
fn holding_pane<'a>(cx: &'a mut TestAppContext, resources: &Path) -> (Harness<'a>, Uuid, Rc<FakeActivity>, String) {
    let library = WindowLibrary::seeded("/home/u");
    let window = library.active_window_id().unwrap();
    let session = library.store(window).unwrap().sessions().next().unwrap().id();
    let mut core = live_core(library, resources);
    let activity = Rc::new(FakeActivity::default());
    activity.set(HostActivity {
        locked: true,
        ..HostActivity::default()
    });
    core.set_activity_source(activity.clone());
    core.serve_origin_windows("this".to_owned(), None);
    core.hold_questions(HeldQuestions::default(), Box::new(|| true));
    let mut h = harness(cx, core, window);
    h.until("the pane to start", |h| h.realized(session, StatusPane::Left));
    *h.posted.1.lock().unwrap() = Some(Vec::new());
    let token = h.token(session, StatusPane::Left);
    let args = serde_json::json!({
        "title": "Which one?", "paneID": token, "buttons": [{"id": "send", "label": "Send"}],
    });
    let asked = h.state.core.dispatch(&Request {
        cmd: Command::Ask(AskCmd::Agent),
        target: Some(uuid_string(session)),
        args: Some(serde_json::from_value(args).unwrap()),
    });
    assert!(asked.ok, "{asked:?}");
    let id = asked.result.unwrap()["id"].as_str().unwrap().to_owned();
    h.state.settle();
    h.turn();
    (h, session, activity, id)
}

fn question_state(h: &mut Harness<'_>, id: &str) -> String {
    let response = h.state.core.dispatch(&Request {
        cmd: Command::Ask(AskCmd::Result),
        target: Some(id.to_owned()),
        args: None,
    });
    response.result.unwrap()["ask"]["result"].as_str().unwrap().to_owned()
}

/// Presses `keys` while the state is the running app's, as [`crate::app`] installs it.
fn press_in_the_app(h: &mut Harness<'_>, keys: &str) {
    let idle = AppState::new(core_of(WindowLibrary::seeded("/home/u")));
    let running = std::mem::replace(&mut h.state, idle);
    let state = h.cx.new(|_| running);
    h.cx.update(|_, cx| crate::state::install(&state, cx));
    h.cx.simulate_keystrokes(keys);
    let running = &mut h.state;
    h.cx.update(|_, cx| state.update(cx, |state, _| std::mem::swap(running, state)));
}

#[gpui_kit::test]
fn a_key_on_a_pane_that_holds_a_question_gives_it_back_to_the_agent(cx: &mut TestAppContext) {
    let resources = live_resources();
    let (mut h, session, _activity, id) = holding_pane(cx, resources.path());
    let token = h.token(session, StatusPane::Left);
    assert!(h.focused(session, &token));
    assert_eq!(question_state(&mut h, &id), "pending");
    press_in_the_app(&mut h, "escape");
    h.turn();
    assert_eq!(question_state(&mut h, &id), "cancelled");
}

/// The window drew no frame after the answer, so only the core knows that the question ended.
#[gpui_kit::test]
fn a_key_right_after_the_answer_of_the_phone_reaches_the_program(cx: &mut TestAppContext) {
    let resources = live_resources();
    let (mut h, session, _activity, id) = holding_pane(cx, resources.path());
    let token = h.token(session, StatusPane::Left);
    let answer = serde_json::json!({ "question": id, "paneID": token, "button": "send" });
    let answered = h.state.core.dispatch(&Request {
        cmd: Command::Question(QuestionCmd::Answer),
        target: Some(uuid_string(session)),
        args: Some(serde_json::from_value(answer).unwrap()),
    });
    assert!(answered.ok, "{answered:?}");
    press_in_the_app(&mut h, "q");
    h.until("the program's echo", |h| {
        let pane = h.shared(session, &token).pane().expect("a pane");
        pane.frame().frame.lines().join("\n").contains('q')
    });
    assert_eq!(question_state(&mut h, &id), "answered");
}

#[gpui_kit::test]
fn a_held_question_is_checked_again_until_somebody_uses_the_machine(cx: &mut TestAppContext) {
    let resources = live_resources();
    let (mut h, _, activity, id) = holding_pane(cx, resources.path());
    let sweep = |h: &mut Harness<'_>| {
        let delayed = h.posted.1.lock().unwrap().replace(Vec::new()).unwrap();
        for task in delayed {
            task(&mut h.state);
        }
        h.turn();
    };
    sweep(&mut h);
    assert_eq!(question_state(&mut h, &id), "pending");
    activity.set(HostActivity::default());
    sweep(&mut h);
    assert_eq!(question_state(&mut h, &id), "cancelled");
    sweep(&mut h);
    assert!(
        h.posted.1.lock().unwrap().as_ref().unwrap().is_empty(),
        "no hold, no check"
    );
}

/// A relay that tells the test of each alert and refuses it, so that the next episode is loud again.
struct Refusing(std::sync::mpsc::Sender<Alert>);

impl AlertSender for Refusing {
    fn send(&self, alert: &Alert) -> Answer {
        let _ = self.0.send(alert.clone());
        Answer::Failed
    }
}

/// Alerts one paired phone of `core` through a [`Refusing`] relay. `state_dir` gets the files of both.
fn alert_a_phone(core: &mut Core, state_dir: &Path) -> std::sync::mpsc::Receiver<Alert> {
    const KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIMHCtnLre6AZ/zDNVPpJEoGvjh0pksTSeh0RvKT546El";
    let keys = state_dir.join("authorized_keys");
    let line = format!("restrict,pty {KEY} ngterm-phone:0f2c7a4e-9b1d-4c3a-8e5f-1a2b3c4d5e6f:2026-12-01:Pocket\n");
    std::fs::write(&keys, line).unwrap();
    let phones = AuthorizedPhones::new(keys);
    let book = PushBook::new(state_dir);
    book.set("reg_1", &PhoneKey::parse(KEY).unwrap(), &phones).unwrap();
    let (sender, alerts) = std::sync::mpsc::channel();
    let sender = Arc::new(Refusing(sender));
    let delivery = Delivery { book, phones, sender };
    core.alert_phones(PhonePush::new(delivery, "box", Box::new(std::time::SystemTime::now)));
    alerts
}

#[gpui_kit::test]
fn an_alert_waits_for_the_user_to_leave_and_its_outcome_reaches_the_core(cx: &mut TestAppContext) {
    let resources = live_resources();
    let (mut h, session, activity, _) = holding_pane(cx, resources.path());
    let dir = tempfile::tempdir().unwrap();
    let alerts = alert_a_phone(&mut h.state.core, dir.path());
    let status = |h: &mut Harness<'_>, status: &str| {
        let set = h.state.core.dispatch(&Request {
            cmd: Command::Session(SessionCmd::Status),
            target: Some(uuid_string(session)),
            args: Some(serde_json::from_value(serde_json::json!({"status": status})).unwrap()),
        });
        assert!(set.ok, "{set:?}");
        h.state.settle();
        h.turn();
    };
    let later = |h: &mut Harness<'_>| {
        let delayed = h.posted.1.lock().unwrap().replace(Vec::new()).unwrap();
        for task in delayed {
            task(&mut h.state);
        }
        h.turn();
    };
    activity.set(HostActivity::default());
    status(&mut h, "blocked");
    later(&mut h);
    assert!(alerts.try_recv().is_err());
    activity.set(HostActivity {
        locked: true,
        ..HostActivity::default()
    });
    later(&mut h);
    let alert = alerts.recv_timeout(DEADLINE).unwrap();
    assert_eq!((alert.session, alert.registration.as_str()), (session, "reg_1"));

    // an alert on its way mutes the next episode, until its outcome comes back through the loop
    let deadline = Instant::now() + DEADLINE;
    loop {
        status(&mut h, "active");
        status(&mut h, "blocked");
        if alerts.recv_timeout(Duration::from_millis(20)).is_ok() {
            break;
        }
        assert!(Instant::now() < deadline, "the refused alert still mutes its session");
    }
}

/// Counts the commands an origin was sent; it refuses each.
#[derive(Default)]
struct RefusingOrigin(AtomicUsize);

impl RemoteCommandRunner for RefusingOrigin {
    fn run(&self, _argv: &[String], _deadline: Duration) -> RemoteCommandResult {
        self.0.fetch_add(1, Ordering::Relaxed);
        RemoteCommandResult {
            status: 1,
            stdout: String::new(),
            stderr: String::new(),
        }
    }
}

#[gpui_kit::test]
fn a_key_closes_no_remote_pane_until_its_origin_settled_what_its_exit_means(cx: &mut TestAppContext) {
    let (mut library, window, _) = three_sessions();
    let store = library.store_mut(window).unwrap();
    let workspace = store.workspaces()[0].id();
    let row = NewSession {
        remote_host: Some("build.example".to_owned()),
        command: Some("attach".to_owned()),
        wait: true,
        ..NewSession::at_cwd("/srv")
    };
    let session = store.add_session(workspace, row).unwrap();
    store.select_session(Some(session));
    let mut h = harness(cx, core_of(library), window);
    h.until("the pane to start", |h| h.realized(session, StatusPane::Left));
    // the remote tick arms itself again for as long as the origin is asked
    *h.posted.1.lock().unwrap() = Some(Vec::new());
    let runner = Arc::new(RefusingOrigin::default());
    h.state.core.set_remote_runner(Arc::clone(&runner) as _);
    let token = h.token(session, StatusPane::Left);
    let pane = Uuid::parse_str(&token).unwrap();
    let origin = ngterm_core::model::RemoteOrigin {
        host: "build.example".to_owned(),
        endpoint: ControlLiveEndpoint {
            peer: None,
            attach_bridge: None,
            executable: "/opt/ngterm/bin/ngterm-session".to_owned(),
            socket_directory: "/tmp/ngterm-live-test".to_owned(),
        },
        session_name: "build".to_owned(),
    };
    let daemons = HashMap::from([(pane, "ngterm-0000000000000000000000000000002a".to_owned())]);
    let binding = ngterm_core::model::RemoteBinding::new("ORIGIN", daemons, Some(1), Some(origin));
    h.state
        .core
        .library_mut()
        .store_mut(window)
        .unwrap()
        .bind_remote(binding, session);
    end_held(&mut h, session, &token);
    h.turn();
    h.cx.simulate_keystrokes("x");
    h.turn();
    let held = |h: &Harness<'_>| h.state.core.library().store(window).unwrap().session(session).is_some();
    assert!(held(&h), "the origin may still run the pane");

    // the clock runs ahead, so only a key makes a read due at the real time
    let mut ahead = Instant::now() + Duration::from_secs(600);
    h.until("the origin to refuse", |h| {
        ahead += Duration::from_millis(1);
        h.state.core.remote_tick(ahead);
        h.state.core.pane_notice(&token, ahead).is_some()
    });
    let asked = runner.0.load(Ordering::Relaxed);
    h.state.core.remote_tick(Instant::now());
    h.turn();
    h.cx.simulate_keystrokes("shift-pageup");
    h.turn();
    h.until("a chord with a binding to ask the origin again", |h| {
        h.state.core.remote_tick(Instant::now());
        runner.0.load(Ordering::Relaxed) > asked
    });
    assert!(held(&h), "the key closed nothing");

    let store = h.state.core.library_mut().store_mut(window).unwrap();
    store.remote_pane_resumed(pane, session);
    h.state.core.remote_tick(Instant::now());
    h.cx.simulate_keystrokes("x");
    h.turn();
    assert!(!held(&h), "a later key is asked again");
}

#[gpui_kit::test]
fn a_directory_report_follows_a_new_name_of_the_machine(cx: &mut TestAppContext) {
    thread_local!(static NAME: std::cell::Cell<&'static str> = const { std::cell::Cell::new("old") });
    let (library, window, ids) = three_sessions();
    let mut h = harness(cx, core_of(library), window);
    h.deck.update(h.cx, |deck, _| {
        Rc::get_mut(&mut deck.env).unwrap().hostname = || Some(NAME.get().to_owned());
    });
    let session = ids[0];
    h.until("the pane to start", |h| h.realized(session, StatusPane::Left));
    let token = h.token(session, StatusPane::Left);
    for (name, uri, expected) in [
        ("old", "kitty-shell-cwd://old/a", "/a"),
        ("new", "kitty-shell-cwd://old/b", "/a"),
        ("new", "kitty-shell-cwd://new/c", "/c"),
    ] {
        NAME.set(name);
        h.deck.update_in(h.cx, |deck, window, cx| {
            let event = TerminalEvent::Pane(ngterm_term::PaneEvent::Pwd(uri.to_owned()));
            deck.terminal_event(session, &token, &event, window, cx);
        });
        h.turn();
        assert_eq!(
            h.session(session).current_cwd.as_deref(),
            Some(expected),
            "{uri} on {name}"
        );
    }
}

#[gpui_kit::test]
fn a_replaced_terminals_queued_exit_leaves_the_pane_to_its_successor(cx: &mut TestAppContext) {
    // A restart ends the pane's shell and replaces its terminal; the dying terminal's exit can reach the deck while
    // the restart's step that installs the replacement already waits on the main loop. Its report, queued behind
    // that step, must not close the pane the new terminal now holds (upstream's `claimProcessExit` in `replacePane`).
    let (library, window, ids) = three_sessions();
    let mut h = harness(cx, core_of(library), window);
    let session = ids[0];
    h.until("the pane to start", |h| h.realized(session, StatusPane::Left));
    let token = h.token(session, StatusPane::Left);
    let old = h.shared(session, &token);
    let status = ngterm_term::ExitStatus {
        code: 1,
        unknown: false,
        signal: None,
        held: false,
    };
    h.deck.update_in(h.cx, |deck, window, cx| {
        let event = TerminalEvent::Pane(ngterm_term::PaneEvent::Exited(status));
        deck.terminal_event(session, &token, &event, window, cx);
    });
    let replacement = ngterm_core::PaneReplacement {
        session,
        token: token.clone(),
        command: "restarted".to_owned(),
        attach: None,
        env: Vec::new(),
        cwd: None,
        remote: false,
        legacy_keys: false,
    };
    let (deck, state) = (h.deck.clone(), &mut h.state);
    let replaced = h.cx.update(|window, cx| {
        deck.update(cx, |deck, cx| {
            deck.replace_pane(&mut state.core, &replacement, window, cx)
        })
    });
    assert!(replaced);
    h.state.core.pane_replaced(&replacement);
    // the old terminal's queued exit runs now
    h.turn();
    assert!(old.is_torn_down(), "the replaced terminal is gone");
    assert!(
        h.state.core.library().store(window).unwrap().session(session).is_some(),
        "the replaced terminal's exit closed the pane its successor holds"
    );
    assert_eq!(h.token(session, StatusPane::Left), token);
    assert!(!Rc::ptr_eq(&h.shared(session, &token), &old));
}

/// A remote replica's reattach to a Windows origin launches with the legacy keys its replacement carries, and one to
/// any other origin without them.
#[gpui_kit::test]
fn a_remote_replacement_launches_with_its_legacy_keys(cx: &mut TestAppContext) {
    let (library, window, ids) = three_sessions();
    let mut h = harness(cx, core_of(library), window);
    let session = ids[0];
    h.until("the pane to start", |h| h.realized(session, StatusPane::Left));
    let token = h.token(session, StatusPane::Left);
    for legacy_keys in [true, false] {
        let replacement = ngterm_core::PaneReplacement {
            session,
            token: token.clone(),
            command: "ssh -tt origin attach".to_owned(),
            attach: None,
            env: Vec::new(),
            cwd: None,
            remote: true,
            legacy_keys,
        };
        let (deck, state) = (h.deck.clone(), &mut h.state);
        let replaced = h.cx.update(|window, cx| {
            deck.update(cx, |deck, cx| {
                deck.replace_pane(&mut state.core, &replacement, window, cx)
            })
        });
        assert!(replaced);
        h.state.core.pane_replaced(&replacement);
        let launch = h.launches.lock().unwrap().last().cloned().unwrap();
        assert_eq!(launch.command.as_deref(), Some("ssh -tt origin attach"));
        assert!(launch.remote);
        assert_eq!(launch.legacy_keys, legacy_keys);
    }
}

#[gpui_kit::test]
fn a_pane_terminal_is_owned_by_its_pane_and_its_keys_clear_the_status(cx: &mut TestAppContext) {
    let (library, window, ids) = three_sessions();
    let mut h = harness(cx, core_of(library), window);
    let session = ids[0];
    h.until("the pane to start", |h| h.realized(session, StatusPane::Left));
    let token = h.token(session, StatusPane::Left);
    assert_eq!(
        h.shared(session, &token).owner(),
        Some(ngterm_core::keymap::SurfaceOwner::Pane {
            session,
            token: token.clone()
        }),
        "a custom command typed here names this pane"
    );
    assert!(h.focused(session, &token));
    let status = |h: &Harness<'_>| h.session(session).agent_indicator.status;
    h.dispatch(Command::Session(SessionCmd::Status), session, |args| {
        args.status = Some("active".to_owned());
    });
    h.turn();
    h.cx.simulate_keystrokes("a enter");
    h.turn();
    assert_eq!(
        status(&h),
        ngterm_core::model::AgentStatus::Active,
        "typing and a submit keep an active glyph"
    );
    h.cx.simulate_keystrokes("escape");
    h.turn();
    assert_ne!(
        status(&h),
        ngterm_core::model::AgentStatus::Active,
        "an interrupt clears it"
    );
}

/// Upstream's `DisabledMenuChordTests` and `testDefaultKeepsCompletedThroughAGreyedOutMenuChord`: Forward held at its
/// last step turns its own menu item off, and neither its repeats nor a new press of it is typing in the pane it reached,
/// so that session keeps its completed glyph until a key is really typed.
#[gpui_kit::test]
fn a_held_forward_chord_types_nothing_once_its_menu_item_is_off(cx: &mut TestAppContext) {
    use crate::keymap_dispatch::{self, KeyOrigin};
    use ngterm_core::app_actions::ActionOrigin;
    use ngterm_core::keymap::BuiltinAction;
    use ngterm_core::model::AgentStatus;
    let (library, window, ids) = three_sessions();
    let mut h = harness(cx, core_of(library), window);
    let (first, second) = (ids[0], ids[1]);
    h.until("both panes to start", |h| {
        h.realized(first, StatusPane::Left) && h.realized(second, StatusPane::Left)
    });
    let poster = h.state.poster().clone();
    let handle = h.cx.update(|root, cx| {
        keymap_dispatch::init(cx);
        root.window_handle()
    });
    keymap_dispatch::sync(&h.state.core, &poster);
    keymap_dispatch::register_window(handle, KeyOrigin::Window(window));
    let origin = ActionOrigin { window, quick: false };
    h.state.core.perform_builtin(origin, BuiltinAction::NextSession);
    h.state.core.perform_builtin(origin, BuiltinAction::SessionBack);
    h.state.settle();
    h.turn();
    let selected = |h: &Harness<'_>| h.state.core.library().store(window).unwrap().selected_session_id();
    let status = |h: &Harness<'_>| h.session(second).agent_indicator.status;
    let forward_is_on = |h: &Harness<'_>| {
        let store = h.state.core.library().store(window).unwrap();
        store.can_navigate_history(true)
    };
    assert_eq!(selected(&h), Some(first));
    assert!(forward_is_on(&h));
    h.dispatch(Command::Session(SessionCmd::Status), second, |args| {
        args.status = Some("completed".to_owned());
    });
    h.turn();
    let _ = keymap_dispatch::take_fired();

    let chord = crate::parse_keystroke("alt-shift-right");
    let down = |h: &mut Harness<'_>| {
        let pressed = chord.clone();
        h.cx.update(|root, cx| root.dispatch_keystroke(pressed, cx));
        h.turn();
    };
    let up = |h: &mut Harness<'_>| {
        h.cx.simulate_event(gpui_kit::KeyUpEvent {
            keystroke: chord.clone(),
        });
        h.turn();
    };
    down(&mut h);
    assert_eq!(selected(&h), Some(second), "the press went forward");
    assert!(!forward_is_on(&h), "the last step: the item is off");
    let token = h.token(second, StatusPane::Left);
    h.until("the reached pane to take the keyboard", |h| h.focused(second, &token));
    for _ in 0..3 {
        down(&mut h);
    }
    assert_eq!(status(&h), AgentStatus::Completed, "the repeats are no typing");
    assert_eq!(keymap_dispatch::take_fired().len(), 1, "one press, one step");
    up(&mut h);
    down(&mut h);
    up(&mut h);
    assert_eq!(status(&h), AgentStatus::Completed, "nor is a new press of the chord");
    h.cx.simulate_keystrokes("a");
    h.turn();
    assert_eq!(status(&h), AgentStatus::Idle, "a typed key is");
    keymap_dispatch::unregister_window(handle);
}

#[gpui_kit::test]
fn focus_follows_the_mouse_into_a_pane_as_a_click_would(cx: &mut TestAppContext) {
    let (library, window, ids) = three_sessions();
    let mut h = harness(cx, core_of(library), window);
    let session = ids[0];
    h.dispatch(Command::Session(SessionCmd::Split), session, |_| {});
    h.until("both panes to start", |h| {
        h.realized(session, StatusPane::Left) && h.realized(session, StatusPane::Right)
    });
    let primary = h.token(session, StatusPane::Left);
    assert!(h.session(session).split.focused);
    let terminal = h.deck.read_with(h.cx, |deck, _| {
        deck.terminal(session, &primary).unwrap().terminal.clone()
    });
    terminal.update(h.cx, |_, cx| cx.emit(TerminalEvent::FocusFollowsMouse));
    h.cx.run_until_parked();
    assert!(h.focused(session, &primary), "the pointer's pane took the keyboard");
    h.turn();
    assert!(!h.session(session).split.focused, "the model's focus followed");
}

#[gpui_kit::test]
fn a_press_on_a_panes_cover_that_closes_a_popup_gives_the_pane_the_keyboard(cx: &mut TestAppContext) {
    let resources = live_resources();
    let (mut h, session, left, _) = covered_live_pane(cx, resources.path());
    h.dispatch(Command::Session(SessionCmd::Split), session, |_| {});
    h.until("the split to start", |h| h.realized(session, StatusPane::Right));
    let right = h.token(session, StatusPane::Right);
    assert!(h.focused(session, &right));
    let _menu = focus_elsewhere(&mut h);
    hold(&mut h, true, None);
    h.turn();
    h.cx.hold_frames(true);
    let over_the_left = gpui_kit::point(px(20.), px(20.));
    h.cx.simulate_mouse_down(
        over_the_left,
        gpui_kit::MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    hold(&mut h, false, None);
    let _gave = reconcile_only(&mut h);
    assert!(h.focused(session, &left), "the sync leaves it there");
    h.cx.hold_frames(false);
    h.turn();
    assert!(h.focused(session, &left));
    assert!(!h.session(session).split.focused, "the model follows");
}

/// The popup gives the keyboard back to the pane that had it, and the model names the other pane by then.
#[gpui_kit::test]
fn the_keyboard_that_a_popup_gives_back_is_no_click_of_the_user(cx: &mut TestAppContext) {
    let (library, window, ids) = three_sessions();
    let mut h = harness(cx, core_of(library), window);
    let session = ids[0];
    h.dispatch(Command::Session(SessionCmd::Split), session, |_| {});
    h.until("both panes to start", |h| {
        h.realized(session, StatusPane::Left) && h.realized(session, StatusPane::Right)
    });
    let (left, right) = (h.token(session, StatusPane::Left), h.token(session, StatusPane::Right));
    click_focus(&mut h, session, &left);
    h.turn();
    let _menu = focus_elsewhere(&mut h);
    hold(&mut h, true, None);
    h.dispatch(Command::Session(SessionCmd::Focus), session, |args| {
        args.pane = Some("right".to_owned());
    });
    h.turn();
    click_focus(&mut h, session, &left);
    hold(&mut h, false, None);
    h.turn();
    assert!(
        h.focused(session, &right),
        "the first sync gives it to the model's pane"
    );
    assert!(h.session(session).split.focused, "the model keeps its pane");
}

#[gpui_kit::test]
fn focus_follows_the_mouse_only_after_the_popup_that_has_the_keyboard_closes(cx: &mut TestAppContext) {
    let (library, window, ids) = three_sessions();
    let mut h = harness(cx, core_of(library), window);
    let session = ids[0];
    h.dispatch(Command::Session(SessionCmd::Split), session, |_| {});
    h.until("both panes to start", |h| {
        h.realized(session, StatusPane::Left) && h.realized(session, StatusPane::Right)
    });
    let (left, right) = (h.token(session, StatusPane::Left), h.token(session, StatusPane::Right));
    let terminal = h
        .deck
        .read_with(h.cx, |deck, _| deck.terminal(session, &left).unwrap().terminal.clone());
    terminal.update(h.cx, |terminal, cx| {
        terminal.set_config(config_with("focus-follows-mouse = true\n"), cx);
    });
    h.turn();
    assert!(h.focused(session, &right));

    let menu = focus_elsewhere(&mut h);
    hold(&mut h, true, None);
    let over_the_left = |h: &mut Harness<'_>, x: f32| {
        h.cx.simulate_mouse_move(gpui_kit::point(px(x), px(20.)), None, gpui_kit::Modifiers::default());
        h.cx.run_until_parked();
    };
    over_the_left(&mut h, 20.);
    assert!(
        h.cx.update(|window, _| menu.is_focused(window)),
        "the popup keeps the keyboard"
    );
    click_focus(&mut h, session, &right);
    hold(&mut h, false, None);
    h.turn();
    assert!(h.focused(session, &right), "the popup gave the keyboard back");
    over_the_left(&mut h, 24.);
    assert!(h.focused(session, &left), "the next move takes it");
}

#[gpui_kit::test]
fn a_goto_split_key_moves_the_keyboard_to_the_other_pane(cx: &mut TestAppContext) {
    let (library, window, ids) = three_sessions();
    let mut h = harness(cx, core_of(library), window);
    let session = ids[0];
    h.until("the primary to start", |h| h.realized(session, StatusPane::Left));
    let primary = h.token(session, StatusPane::Left);
    let next = "goto_split:next".parse().unwrap();
    let performed = |h: &mut Harness<'_>, token: &str| {
        crate::terminal::TerminalSurface::new(h.shared(session, token)).perform(&next)
    };
    assert!(
        !performed(&mut h, &primary),
        "with no split a performable key goes to the program"
    );

    h.dispatch(Command::Session(SessionCmd::Split), session, |_| {});
    h.until("the split pane to start", |h| h.realized(session, StatusPane::Right));
    let split = h.token(session, StatusPane::Right);
    h.until("the split pane's focus", |h| h.focused(session, &split));
    h.cx.simulate_keystrokes("ctrl-alt-left");
    h.until("goto_split:left", |h| h.focused(session, &primary));
    assert!(!h.session(session).split.focused, "the model's focus moved");
    h.cx.simulate_keystrokes("ctrl-alt-right");
    h.until("goto_split:right", |h| h.focused(session, &split));
    assert!(h.session(session).split.focused);

    h.dispatch(Command::Session(SessionCmd::SplitClose), session, |_| {});
    h.turn();
    assert!(!performed(&mut h, &primary), "the split is gone");
}

#[gpui_kit::test]
fn a_session_background_reaches_its_terminals_and_a_pane_override_wins(cx: &mut TestAppContext) {
    use ngterm_core::model::{BackgroundWatermark, WatermarkKind};
    let (library, window, ids) = three_sessions();
    let mut h = harness(cx, core_of(library), window);
    let session = ids[0];
    h.dispatch(Command::Session(SessionCmd::Split), session, |_| {});
    h.until("both panes to start", |h| {
        h.realized(session, StatusPane::Left) && h.realized(session, StatusPane::Right)
    });
    let (left, right) = (h.token(session, StatusPane::Left), h.token(session, StatusPane::Right));
    let background = |h: &mut Harness<'_>, token: &str| {
        let theme = h.shared(session, token).config().theme.background;
        (theme.r, theme.g, theme.b)
    };
    let default = background(&mut h, &left);
    let color = |hex: &str| BackgroundWatermark {
        kind: WatermarkKind::Color,
        image_path: None,
        text: None,
        color_hex: Some(hex.to_owned()),
        opacity: None,
        fit: None,
        position: None,
        repeats: None,
    };
    h.store().session_mut(session).unwrap().background_watermark = Some(color("#201414"));
    h.turn();
    assert_eq!(background(&mut h, &left), (0x20, 0x14, 0x14), "the session default");
    assert_eq!(background(&mut h, &right), (0x20, 0x14, 0x14));
    h.store().session_mut(session).unwrap().pane_backgrounds.right = Some(color("#0a0b0c"));
    h.turn();
    assert_eq!(background(&mut h, &left), (0x20, 0x14, 0x14));
    assert_eq!(background(&mut h, &right), (0x0a, 0x0b, 0x0c), "the pane's own wins");

    // a text background is drawn to its file under the state dir
    h.store().session_mut(session).unwrap().background_watermark = Some(BackgroundWatermark {
        kind: WatermarkKind::Text,
        text: Some("PROD".to_owned()),
        color_hex: None,
        ..color("#000000")
    });
    let image = |h: &mut Harness<'_>, token: &str| {
        h.shared(session, token)
            .config()
            .background_image
            .path
            .as_ref()
            .map(|path| path.path.clone())
    };
    let file = ngterm_core::watermark::rendered_text_path(h.state_dir.path(), session, None);
    h.until("the text image", |h| image(h, &left).as_deref() == Some(file.as_path()));
    assert!(
        file.is_file(),
        "the left pane's inherited text is drawn to {}",
        file.display()
    );
    assert_eq!(
        background(&mut h, &left),
        default,
        "an image leaves the background color alone"
    );
    assert_eq!(
        image(&mut h, &left).as_deref(),
        Some(file.as_path()),
        "the terminal draws the text's file"
    );

    // an image background reaches the terminal's `background-image`
    let picture = h.state_dir.path().join("picture.png");
    std::fs::write(&picture, b"not decoded here").unwrap();
    h.store().session_mut(session).unwrap().pane_backgrounds.right = Some(BackgroundWatermark {
        kind: WatermarkKind::Image,
        image_path: Some(picture.display().to_string()),
        color_hex: None,
        ..color("#000000")
    });
    h.turn();
    assert_eq!(image(&mut h, &right).as_deref(), Some(picture.as_path()));
    assert_eq!(image(&mut h, &left).as_deref(), Some(file.as_path()));

    // cleared: the overlay goes, and so does the text file no terminal draws any more
    h.store().session_mut(session).unwrap().background_watermark = None;
    h.store().session_mut(session).unwrap().pane_backgrounds.right = None;
    h.turn();
    assert_eq!(background(&mut h, &left), default);
    assert_eq!(background(&mut h, &right), default);
    assert!(!file.exists(), "the stale text image is removed");
}

#[gpui_kit::test]
fn a_text_render_leaves_the_ui_free_and_a_clear_cancels_its_result(cx: &mut TestAppContext) {
    use ngterm_core::model::{BackgroundWatermark, WatermarkKind};
    let worker = watermark::PausedWorker::new();
    let (library, window, ids) = three_sessions();
    let mut h = harness(cx, core_of(library), window);
    h.until("the panes to start", |h| {
        h.realized(ids[0], StatusPane::Left) && h.realized(ids[1], StatusPane::Left)
    });
    let first = h.token(ids[0], StatusPane::Left);
    let second = h.token(ids[1], StatusPane::Left);
    let mark = BackgroundWatermark {
        kind: WatermarkKind::Text,
        text: Some("NOTES".into()),
        image_path: None,
        color_hex: None,
        opacity: None,
        fit: None,
        position: None,
        repeats: None,
    };
    h.store().session_mut(ids[0]).unwrap().background_watermark = Some(mark.clone());
    h.turn();
    let file = ngterm_core::watermark::rendered_text_path(h.state_dir.path(), ids[0], None);
    assert!(!file.exists(), "a text render waits for its worker");
    assert!(h.shared(ids[0], &first).config().background_image.path.is_none());

    h.store().session_mut(ids[1]).unwrap().background_watermark = Some(BackgroundWatermark {
        kind: WatermarkKind::Color,
        color_hex: Some("#102030".into()),
        ..mark
    });
    h.turn();
    let color = h.shared(ids[1], &second).config().theme.background;
    assert_eq!((color.r, color.g, color.b), (0x10, 0x20, 0x30));

    h.store().session_mut(ids[0]).unwrap().background_watermark = None;
    h.turn();
    worker.complete_next();
    h.turn();
    assert!(!file.exists(), "a clear cancels the old text image");
    assert!(h.shared(ids[0], &first).config().background_image.path.is_none());
}

/// Upstream's `applyOSCBackground` under window translucency: the terminals render no background of their own then,
/// so a program's OSC 11 background lifts its terminal's `background-opacity` to the window's, and its OSC 111 reset
/// drops the lift; a change of the window opacity follows while the color shows.
#[gpui_kit::test]
#[cfg_attr(
    windows,
    ignore = "has `cat` repeat an OSC sequence; ConPTY renders a program's output anew"
)]
fn a_programs_osc_background_shows_at_the_window_opacity_until_it_resets(cx: &mut TestAppContext) {
    let (library, window, ids) = three_sessions();
    let mut h = harness(cx, core_of(library), window);
    let session = ids[0];
    h.until("the pane to start", |h| h.realized(session, StatusPane::Left));
    let left = h.token(session, StatusPane::Left);
    let set_opacity = |h: &mut Harness<'_>, opacity: f64| {
        h.cx.update(|_, cx| {
            cx.set_global(crate::chrome::Translucency {
                opacity,
                blur: false,
                sidebar_shift: 0.0,
            });
        });
    };
    set_opacity(&mut h, 0.5);
    let alpha = |h: &mut Harness<'_>| h.shared(session, &left).config().palette.background_alpha;
    // the harness's config carries no translucency pin: the terminal's own background is opaque
    assert_eq!(alpha(&mut h), 255);
    // the pane runs `cat`: the line it reads comes back raw, the escape sequences with it
    let pane = h.shared(session, &left).pane().expect("the pane runs");
    pane.write(b"\x1b]11;rgb:12/34/56\x07\n").unwrap();
    h.until("the OSC 11 lift", |h| alpha(h) == 128);
    set_opacity(&mut h, 0.25);
    h.until("the lift following the opacity", |h| alpha(h) == 64);
    pane.write(b"\x1b]111\x07\n").unwrap();
    h.until("the reset dropping the lift", |h| alpha(h) == 255);
}

// MARK: - the terminal ask and the HUD (Task 21)

/// Opens a terminal ask over `session` with buttons Yes (`y`) and No (`n`); its id.
fn open_terminal_ask(h: &mut Harness<'_>, session: Uuid) -> String {
    open_terminal_ask_over(h, session, None)
}

/// Opens a terminal ask over `session`, or its `pane`, with buttons Yes (`y`) and No (`n`); its id.
fn open_terminal_ask_over(h: &mut Harness<'_>, session: Uuid, pane: Option<&str>) -> String {
    h.dispatch(Command::Ask(ngterm_proto::command::AskCmd::Open), session, |args| {
        args.pane = pane.map(str::to_owned);
        args.title = Some("Deploy?".to_owned());
        args.buttons = Some(vec![
            ngterm_proto::AskButton {
                id: "yes".to_owned(),
                label: "Yes".to_owned(),
                hotkey: Some("y".to_owned()),
            },
            ngterm_proto::AskButton {
                id: "no".to_owned(),
                label: "No".to_owned(),
                hotkey: Some("n".to_owned()),
            },
        ]);
    });
    h.session(session).ask().expect("the ask waits").ask.id.clone()
}

/// Whether `session`'s terminal ask holds the window's keyboard.
fn ask_focused(h: &mut Harness<'_>, session: Uuid) -> bool {
    let deck = h.deck.clone();
    h.cx.update(|window, cx| {
        let handle = deck
            .read(cx)
            .page(session)
            .and_then(Page::ask)
            .map(|ask| ask.dialog.read(cx).focus_handle().clone());
        handle.is_some_and(|handle| handle.is_focused(window))
    })
}

/// The retained outcome of ask `id`, as `ask.result` reports it.
fn ask_result(h: &mut Harness<'_>, id: &str) -> String {
    let response = h.state.core.dispatch(&Request {
        cmd: Command::Ask(ngterm_proto::command::AskCmd::Result),
        target: Some(id.to_owned()),
        args: None,
    });
    assert!(response.ok, "{response:?}");
    format!("{:?}", response.result)
}

#[gpui_kit::test]
fn a_terminal_ask_takes_the_keyboard_answers_by_its_keys_and_gives_it_back(cx: &mut TestAppContext) {
    let (library, window, ids) = three_sessions();
    let mut h = harness(cx, core_of(library), window);
    let session = ids[0];
    h.until("the pane to start", |h| h.realized(session, StatusPane::Left));
    let token = h.token(session, StatusPane::Left);
    assert!(h.focused(session, &token));

    let id = open_terminal_ask(&mut h, session);
    h.turn();
    assert!(
        h.deck
            .read_with(h.cx, |deck, _| deck.page(session).and_then(Page::ask).is_some())
    );
    assert!(
        ask_focused(&mut h, session),
        "the dialog takes the keyboard in place of the terminal"
    );
    assert!(!h.focused(session, &token));
    let dialog = h.deck.read_with(h.cx, |deck, _| {
        deck.page(session)
            .and_then(Page::ask)
            .map(|ask| ask.dialog.clone())
            .unwrap()
    });
    assert_eq!(dialog.read_with(h.cx, |dialog, _| dialog.highlighted()), Some(0));
    h.cx.simulate_keystrokes("tab");
    assert_eq!(
        dialog.read_with(h.cx, |dialog, _| dialog.highlighted()),
        Some(1),
        "Tab moves on"
    );
    h.cx.simulate_keystrokes("x");
    h.turn();
    assert!(h.session(session).ask().is_some(), "no such hotkey");
    h.cx.simulate_keystrokes("enter");
    h.turn();
    assert!(h.session(session).ask().is_none(), "the answer reached the core");
    let result = ask_result(&mut h, &id);
    assert!(result.contains("\"no\""), "{result}");
    assert!(
        h.deck
            .read_with(h.cx, |deck, _| deck.page(session).and_then(Page::ask).is_none())
    );
    assert!(h.focused(session, &token), "the terminal takes the keyboard back");

    // Escape dismisses, the hotkey answers
    let id = open_terminal_ask(&mut h, session);
    h.turn();
    h.cx.simulate_keystrokes("escape");
    h.turn();
    assert!(ask_result(&mut h, &id).to_lowercase().contains("escaped"));
    let id = open_terminal_ask(&mut h, session);
    h.turn();
    h.cx.simulate_keystrokes("y");
    h.turn();
    assert!(ask_result(&mut h, &id).contains("\"yes\""));
    assert!(h.focused(session, &token));
}

#[gpui_kit::test]
fn a_click_on_a_pane_asks_button_answers_without_moving_the_keyboard(cx: &mut TestAppContext) {
    let (library, window, ids) = three_sessions();
    let mut h = harness(cx, core_of(library), window);
    let session = ids[0];
    h.dispatch(Command::Session(SessionCmd::Split), session, |_| {});
    h.until("both panes to start", |h| {
        h.realized(session, StatusPane::Left) && h.realized(session, StatusPane::Right)
    });
    let primary = h.token(session, StatusPane::Left);
    h.dispatch(Command::Session(SessionCmd::Focus), session, |args| {
        args.pane = Some("left".to_owned());
    });
    h.turn();
    assert!(h.focused(session, &primary));

    // an ask over the unfocused pane leaves the keyboard where it is
    let id = open_terminal_ask_over(&mut h, session, Some("right"));
    h.turn();
    h.turn();
    assert!(!ask_focused(&mut h, session) && h.focused(session, &primary));
    // a click on its button answers; the press is the button's, not the dialog's (upstream's tap skips the buttons)
    let yes =
        h.cx.debug_bounds("ask-button-yes")
            .expect("the button is laid out")
            .center();
    h.cx.simulate_click(yes, gpui_kit::Modifiers::default());
    h.turn();
    assert!(ask_result(&mut h, &id).contains("\"yes\""));
    assert!(!h.session(session).split.focused, "the click selected no pane");
    assert!(
        h.focused(session, &primary),
        "the keyboard stays with the pane that had it"
    );
}

/// Whether `session`'s terminal ask dims the region it covers.
fn ask_shaded(h: &mut Harness<'_>, session: Uuid) -> Option<bool> {
    h.deck.read_with(h.cx, |deck, cx| {
        deck.page(session)
            .and_then(Page::ask)
            .map(|ask| ask.dialog.read(cx).shaded())
    })
}

/// Upstream's 401ff29 on the deck: a pane ask over a shown session-wide program draws no dim wash, which would stop at
/// the divider, while its pane-sized click layer stays; hiding the program brings the wash back, and a session-wide ask
/// keeps it throughout.
#[gpui_kit::test]
fn a_pane_ask_over_a_shown_session_program_draws_no_wash(cx: &mut TestAppContext) {
    let (library, window, ids) = three_sessions();
    let mut h = harness(cx, core_of(library), window);
    let session = ids[0];
    h.dispatch(Command::Session(SessionCmd::Split), session, |_| {});
    h.until("both panes to start", |h| {
        h.realized(session, StatusPane::Left) && h.realized(session, StatusPane::Right)
    });
    let id = open_terminal_ask_over(&mut h, session, Some("right"));
    h.turn();
    assert_eq!(ask_shaded(&mut h, session), Some(true), "no cover: the pane is dimmed");

    h.dispatch(Command::Session(SessionCmd::OverlayOpen), session, |args| {
        args.command = Some("exec cat".to_owned());
    });
    h.turn();
    assert_eq!(ask_shaded(&mut h, session), Some(false));
    let scope = h.deck.read_with(h.cx, |deck, _| {
        deck.page(session).and_then(Page::ask).map(|ask| ask.scope)
    });
    assert_eq!(
        scope,
        Some(crate::split::AskScope::Pane(Slot::Split)),
        "the pane-sized click layer stays"
    );
    assert!(
        h.cx.debug_bounds("ask-button-yes").is_some(),
        "the dialog is still drawn"
    );

    h.dispatch(Command::Session(SessionCmd::OverlayHide), session, |_| {});
    h.turn();
    assert_eq!(
        ask_shaded(&mut h, session),
        Some(true),
        "a hidden program keeps the wash"
    );

    let cancelled = h.state.core.dispatch(&Request {
        cmd: Command::Ask(ngterm_proto::command::AskCmd::Cancel),
        target: Some(id.clone()),
        args: None,
    });
    assert!(cancelled.ok, "{cancelled:?}");
    h.turn();
    assert!(ask_result(&mut h, &id).to_lowercase().contains("cancel"));
    h.dispatch(Command::Session(SessionCmd::OverlayShow), session, |_| {});
    open_terminal_ask(&mut h, session);
    h.turn();
    assert_eq!(
        ask_shaded(&mut h, session),
        Some(true),
        "a session-wide ask keeps the wash"
    );
}

#[gpui_kit::test]
fn a_terminal_ask_on_a_hidden_session_waits_and_shows_once_selected(cx: &mut TestAppContext) {
    let (library, window, ids) = three_sessions();
    let mut h = harness(cx, core_of(library), window);
    h.until("the panes to start", |h| {
        ids.iter().all(|id| h.realized(*id, StatusPane::Left))
    });
    open_terminal_ask(&mut h, ids[1]);
    h.turn();
    assert!(
        h.deck
            .read_with(h.cx, |deck, _| deck.page(ids[1]).and_then(Page::ask).is_none()),
        "a hidden page draws no ask"
    );
    let first = h.token(ids[0], StatusPane::Left);
    assert!(h.focused(ids[0], &first));
    h.store().select_session(Some(ids[1]));
    h.state.settle();
    h.turn();
    assert!(ask_focused(&mut h, ids[1]), "selected, its ask takes the keyboard");
}

/// Whether the deck's focus target is the handle of `session`'s terminal carrying `token`.
fn focus_target_is(h: &mut Harness<'_>, session: Uuid, token: &str) -> bool {
    h.deck.read_with(h.cx, |deck, cx| {
        let pane = deck.terminal(session, token).map(|pane| pane.focus_handle(cx));
        pane.is_some() && deck.focus_target(cx) == pane
    })
}

/// Upstream's `testBackgroundSessionScratchTakesTheKeyboardOnlyOnceSelected` (#730): a background session's scratch
/// spawns unselected and leaves the keyboard on the shown page; selecting its session hands the keyboard to it.
#[gpui_kit::test]
fn a_background_scratch_takes_the_keyboard_only_once_its_session_is_selected(cx: &mut TestAppContext) {
    let (library, window, ids) = three_sessions();
    let mut h = harness(cx, core_of(library), window);
    h.until("the panes to start", |h| {
        ids.iter().all(|id| h.realized(*id, StatusPane::Left))
    });
    let first = h.token(ids[0], StatusPane::Left);
    h.dispatch(Command::Session(SessionCmd::Scratch), ids[1], |a| {
        a.mode = Some("on".into());
    });
    h.until("the background scratch to start", |h| {
        h.realized(ids[1], StatusPane::Scratch)
    });
    assert_eq!(h.store().selected_session_id(), Some(ids[0]), "showing never selects");
    let scratch = h.token(ids[1], StatusPane::Scratch);
    h.deck.read_with(h.cx, |deck, _| assert_eq!(deck.shown(), Some(ids[0])));
    assert!(
        focus_target_is(&mut h, ids[0], &first),
        "the shown page keeps the focus target"
    );
    assert!(h.focused(ids[0], &first) && !h.focused(ids[1], &scratch));

    h.store().select_session(Some(ids[1]));
    h.state.settle();
    h.turn();
    assert!(
        focus_target_is(&mut h, ids[1], &scratch),
        "selected, its scratch is the target"
    );
    assert!(h.focused(ids[1], &scratch), "and takes the keyboard");
}

/// In Live sessions mode the scratch attaches a live session of its own, carrying its identity, and is led like a
/// pane: covered while another client leads, and taken over in its own slot.
#[gpui_kit::test]
fn a_live_scratch_attaches_its_own_live_session_and_is_taken_over_in_its_slot(cx: &mut TestAppContext) {
    let resources = live_resources();
    let (library, window, ids) = three_sessions();
    let mut h = harness(cx, live_core(library, resources.path()), window);
    h.until("the pane to start", |h| h.realized(ids[0], StatusPane::Left));
    h.dispatch(Command::Session(SessionCmd::Scratch), ids[0], |a| {
        a.mode = Some("on".into());
    });
    h.until("the scratch to start", |h| h.realized(ids[0], StatusPane::Scratch));
    let token = h.token(ids[0], StatusPane::Scratch);
    let identity = h.store().session(ids[0]).unwrap().live_scratch_identity;
    assert_eq!(identity.map(ngterm_core::pane_env::uuid_string), Some(token.clone()));
    let launch = h.launches.lock().unwrap().last().cloned().expect("a launch");
    let attach = launch.live.as_ref().expect("the scratch attaches a live session");
    assert_eq!(attach.session, ngterm_core::live::daemon_name(identity.unwrap()));
    let nonce = launch
        .env
        .iter()
        .find(|(key, _)| key == "NGTERM_LIVE_MANAGED")
        .map(|(_, nonce)| nonce.clone())
        .expect("the scratch's attachment");
    let shared = h.shared(ids[0], &token);
    assert!(shared.is_live());

    let report = ngterm_core::PaneReport::Title(format!("ngterm-live-role;{nonce}:follower:1"));
    h.state.report_pane(ids[0], &token, &report);
    h.turn();
    let cover = h
        .deck
        .read_with(h.cx, |deck, _| deck.page(ids[0]).unwrap().cover(&token).cloned());
    assert!(cover.is_some_and(|cover| cover.cover.is_some() && cover.holds_keys));

    let target = ngterm_core::pane_env::uuid_string(ids[0]);
    let lead = h.state.core.dispatch(&ngterm_proto::Request {
        cmd: "session.lead".parse().unwrap(),
        target: Some(target),
        args: Some(ngterm_proto::Args {
            pane: Some("scratch".into()),
            ..ngterm_proto::Args::default()
        }),
    });
    assert!(lead.ok, "{lead:?}");
    let replacements = h.state.core.take_pane_replacements();
    assert_eq!(replacements.len(), 1);
    let (deck, state) = (h.deck.clone(), &mut h.state);
    let replaced = h.cx.update(|window, cx| {
        deck.update(cx, |deck, cx| {
            deck.replace_pane(&mut state.core, &replacements[0], window, cx)
        })
    });
    assert!(replaced, "the scratch is attached again in its own slot");
    h.state.core.pane_replaced(&replacements[0]);
    h.turn();
    assert!(shared.is_torn_down());
    assert_eq!(h.token(ids[0], StatusPane::Scratch), token);
    h.until("the fresh scratch to start", |h| {
        h.realized(ids[0], StatusPane::Scratch)
    });
    assert!(h.shared(ids[0], &token).is_live());
}

/// An attached row's origin scratch whose attach ended is mounted again under the same key (upstream's
/// `replaceScratchSurface`): the fresh terminal keeps the keyboard the old one had, as the deck builds it.
#[gpui_kit::test]
fn a_scratch_mounted_again_under_its_own_key_keeps_the_keyboard(cx: &mut TestAppContext) {
    let (library, window, ids) = three_sessions();
    let mut h = harness(cx, core_of(library), window);
    h.until("the pane to start", |h| h.realized(ids[0], StatusPane::Left));
    let key = Uuid::new_v4();
    h.store().session_mut(ids[0]).unwrap().origin_scratch_client = Some(key);
    h.dispatch(Command::Session(SessionCmd::Scratch), ids[0], |a| {
        a.mode = Some("on".into());
    });
    h.until("the scratch to start", |h| h.realized(ids[0], StatusPane::Scratch));
    let token = h.token(ids[0], StatusPane::Scratch);
    assert_eq!(token, ngterm_core::pane_env::uuid_string(key));
    assert!(h.focused(ids[0], &token), "the shown scratch holds the keyboard");
    let old = h.shared(ids[0], &token);

    h.store().replace_scratch_surface(ids[0], "ssh origin attach".into());
    h.state.settle();
    h.turn();
    h.until("the scratch to start again", |h| {
        h.realized(ids[0], StatusPane::Scratch)
    });
    assert!(old.is_torn_down());
    assert_eq!(h.token(ids[0], StatusPane::Scratch), token, "the same key");
    assert!(h.shown(ids[0], &token));
    assert!(h.focused(ids[0], &token), "the fresh scratch keeps the keyboard");
}

/// A terminal ask holds the keyboard's record, which names no pane: a field the user then focuses (an inline rename,
/// the find bar) keeps the keyboard over every later sync.
#[gpui_kit::test]
fn a_field_focused_over_a_terminal_ask_keeps_the_keyboard_over_syncs(cx: &mut TestAppContext) {
    let (library, window, ids) = three_sessions();
    let mut h = harness(cx, core_of(library), window);
    let session = ids[0];
    h.until("the pane to start", |h| h.realized(session, StatusPane::Left));
    let _id = open_terminal_ask(&mut h, session);
    h.turn();
    assert!(ask_focused(&mut h, session), "the dialog holds the keyboard");

    let field = focus_elsewhere(&mut h);
    for _ in 0..3 {
        assert!(!reconcile_only(&mut h), "the deck gave no focus of its own");
        h.turn();
    }
    assert!(h.cx.update(|window, _| field.is_focused(window)), "the field keeps it");
    assert!(!ask_focused(&mut h, session));
}

/// Upstream's `testScratchCommandReplacesAShownScratch` (#730): `--command` against a shown scratch tears the old one
/// down and mounts a fresh terminal that runs the new program, all in one store call.
#[gpui_kit::test]
fn a_scratch_command_replaces_a_shown_scratch(cx: &mut TestAppContext) {
    let (library, window, ids) = three_sessions();
    let mut h = harness(cx, core_of(library), window);
    h.until("the panes to start", |h| {
        ids.iter().all(|id| h.realized(*id, StatusPane::Left))
    });
    h.dispatch(Command::Session(SessionCmd::Scratch), ids[0], |a| {
        a.mode = Some("on".into());
    });
    h.until("the scratch to start", |h| h.realized(ids[0], StatusPane::Scratch));
    let old = h.token(ids[0], StatusPane::Scratch);
    h.dispatch(Command::Session(SessionCmd::Scratch), ids[0], |a| {
        a.mode = Some("on".into());
        a.command = Some("htop -d 5".into());
    });
    h.until("the replacement scratch to start", |h| {
        h.realized(ids[0], StatusPane::Scratch) && h.token(ids[0], StatusPane::Scratch) != old
    });
    let fresh = h.token(ids[0], StatusPane::Scratch);
    h.deck.read_with(h.cx, |deck, _| {
        assert!(
            deck.terminal(ids[0], &old).is_none(),
            "the torn-down scratch is dropped"
        );
        assert!(deck.terminal(ids[0], &fresh).is_some(), "a fresh scratch is mounted");
    });
    assert!(h.shown(ids[0], &fresh) && h.focused(ids[0], &fresh));
    let last = h.launches.lock().unwrap().last().cloned().expect("a launch");
    assert_eq!(last.command.as_deref(), Some("htop -d 5"), "the new program runs");
    assert_eq!(h.session(ids[0]).scratch_command, None, "the command is spent");

    let exited = ngterm_term::ExitStatus {
        code: 0,
        unknown: false,
        signal: None,
        held: false,
    };
    h.deck.update_in(h.cx, |deck, window, cx| {
        let event = TerminalEvent::Pane(ngterm_term::PaneEvent::Exited(exited));
        deck.terminal_event(ids[0], &fresh, &event, window, cx);
    });
    h.until("the exited scratch to go", |h| !h.realized(ids[0], StatusPane::Scratch));
    h.dispatch(Command::Session(SessionCmd::Scratch), ids[0], |a| {
        a.mode = Some("on".into());
    });
    h.until("the scratch to start again", |h| {
        h.realized(ids[0], StatusPane::Scratch)
    });
    assert_ne!(h.token(ids[0], StatusPane::Scratch), fresh);
    let respawn = h.launches.lock().unwrap().last().cloned().expect("a launch");
    assert_eq!(respawn.command, None, "a respawn is a login shell");
}

/// Installs the HUD's body directory and the cell estimate, as the app does at launch.
fn install_hud(h: &mut Harness<'_>) {
    let body = h.state_dir.path().join("hud-bodies");
    h.state.core.set_hud_body_dir(body);
    let text = h.cx.update(|_, cx| {
        crate::terminal::register_embedded_fonts(cx.text_system());
        Arc::clone(cx.text_system())
    });
    h.state.core.set_cell_estimator(crate::hud::cell_estimator(text));
}

/// Asserts that the paste sink of `shared` closes a copy's progress panel over `session`'s row.
fn assert_the_paste_sink_ends_a_copy(h: &mut Harness<'_>, session: Uuid, shared: &Shared) {
    install_hud(h);
    let copying = ngterm_core::paste_transfer::PasteNotice::Copying {
        host: "me@box".to_owned(),
    };
    assert!(h.state.core.paste_notice(session, 9, &copying));
    assert!(h.session(session).overlay.hud_active(), "the copy's panel opens");
    let sink = shared.paste_sink().expect("the terminal has a paste sink");
    sink(9, ngterm_core::paste_transfer::PasteNotice::Done);
    h.turn();
    assert!(!h.session(session).overlay.hud_active(), "the sink closes the panel");
}

#[gpui_kit::test]
fn a_pane_terminal_ends_a_copy_through_its_paste_sink(cx: &mut TestAppContext) {
    let (library, window, ids) = three_sessions();
    let mut h = harness(cx, core_of(library), window);
    let session = ids[0];
    h.until("the pane to start", |h| h.realized(session, StatusPane::Left));
    let token = h.token(session, StatusPane::Left);
    let shared = h.shared(session, &token);
    assert_the_paste_sink_ends_a_copy(&mut h, session, &shared);
}

fn hud_generation(h: &mut Harness<'_>, session: Uuid) -> Option<u64> {
    h.deck.read_with(h.cx, |deck, _| {
        deck.page(session)
            .and_then(|page| page.hud().panel())
            .map(crate::hud::HudPanel::generation)
    })
}

#[gpui_kit::test]
fn a_hud_panel_mounts_passive_is_replaced_and_goes_with_the_slot(cx: &mut TestAppContext) {
    let (library, window, ids) = three_sessions();
    let mut h = harness(cx, core_of(library), window);
    let session = ids[0];
    h.until("the pane to start", |h| h.realized(session, StatusPane::Left));
    let token = h.token(session, StatusPane::Left);
    install_hud(&mut h);
    let open = |h: &mut Harness<'_>, message: &str| {
        let message = message.to_owned();
        h.dispatch(Command::Session(SessionCmd::HudOpen), session, |args| {
            args.message = Some(message);
        });
        h.turn();
    };
    open(&mut h, "first");
    let first = hud_generation(&mut h, session).expect("the panel mounts");
    let (role, visible) = h.deck.read_with(h.cx, |deck, cx| {
        let hud = deck.page(session).unwrap().hud();
        (hud.panel().unwrap().view().read(cx).role(), hud.is_visible())
    });
    assert_eq!(role, crate::terminal::ViewRole::Passive);
    assert!(visible, "it shows over the shown page");
    assert!(h.focused(session, &token), "the pane keeps the keyboard");
    h.until("the panel's painter to start", |h| {
        h.deck.read_with(h.cx, |deck, cx| {
            deck.page(session)
                .and_then(|page| page.hud().panel())
                .is_some_and(|panel| panel.terminal().read(cx).shared().is_realized())
        })
    });
    assert!(h.session(session).overlay.surface.is_present(), "installed in the slot");

    open(&mut h, "second");
    let second = hud_generation(&mut h, session).expect("a fresh panel");
    assert_ne!(first, second, "a replacement is a fresh terminal");

    // a hidden page hides its panel; showing it again shows it
    h.store().select_session(Some(ids[1]));
    h.state.settle();
    h.turn();
    assert!(
        !h.deck
            .read_with(h.cx, |deck, _| deck.page(session).unwrap().hud().is_visible())
    );
    h.store().select_session(Some(session));
    h.state.settle();
    h.turn();
    assert!(
        h.deck
            .read_with(h.cx, |deck, _| deck.page(session).unwrap().hud().is_visible())
    );

    h.dispatch(Command::Session(SessionCmd::HudClose), session, |_| {});
    h.turn();
    assert_eq!(hud_generation(&mut h, session), None, "a close drops it");
}

/// Opens a HUD with a link over the pane of `session`, which is shown: a place on the link.
#[expect(clippy::cast_possible_truncation, reason = "test coordinates")]
fn hud_link(h: &mut Harness<'_>, session: Uuid) -> gpui_kit::Point<Pixels> {
    install_hud(h);
    h.dispatch(Command::Session(SessionCmd::HudOpen), session, |args| {
        // wide enough for the link on one row
        args.message = Some("a panel as wide as this line of text, for its link".to_owned());
        args.position = Some("center".to_owned());
    });
    h.turn();
    h.until("the panel's terminal to start", |h| {
        h.deck.read_with(h.cx, |deck, cx| {
            deck.page(session)
                .and_then(|page| page.hud().panel())
                .is_some_and(|panel| panel.terminal().read(cx).shared().is_realized())
        })
    });
    let (terminal, view) = h.deck.read_with(h.cx, |deck, _| {
        let panel = deck.page(session).unwrap().hud().panel().unwrap();
        (panel.terminal().clone(), panel.view().clone())
    });
    // the test launcher runs the idle program: the terminal echoes what is written, on the panel's first row
    let pane = terminal.read_with(h.cx, |terminal, _| terminal.shared().pane().unwrap());
    pane.write(b"https://example.com/hud").unwrap();
    h.until("the link to show on the panel", |h| {
        view.read_with(h.cx, |view, _| {
            view.painted()
                .is_some_and(|frame| frame.lines().join("\n").contains("example.com/hud"))
        })
    });
    let (placement, area) = h.deck.read_with(h.cx, |deck, _| {
        let shown = deck.page(session).unwrap();
        (shown.hud().placement().unwrap(), shown.rect(None).unwrap())
    });
    let rect = placement.style.panel_frame(area);
    let (cell_x, cell_y) = terminal.read_with(h.cx, |terminal, _| terminal.shared().cell_size());
    gpui_kit::point(
        px((f64::from(rect.x) + 8.0 + 5.5 * cell_x) as f32),
        px((f64::from(rect.y) + 6.0 + 0.75 * cell_y) as f32),
    )
}

#[gpui_kit::test]
fn the_platform_link_modifier_opens_a_hud_link_and_a_plain_click_reaches_the_pane(cx: &mut TestAppContext) {
    let (library, window, ids) = three_sessions();
    let mut h = harness(cx, core_of(library), window);
    let session = ids[0];
    h.until("the pane to start", |h| h.realized(session, StatusPane::Left));
    let at = hud_link(&mut h, session);
    h.cx.simulate_click(
        at,
        gpui_kit::Modifiers {
            platform: cfg!(target_os = "macos"),
            control: !cfg!(target_os = "macos"),
            ..gpui_kit::Modifiers::default()
        },
    );
    h.turn();
    let opened = h.state.take_frontend_work().open_urls;
    assert_eq!(opened, ["https://example.com/hud"], "the panel's link opened");

    // a plain click goes through the passive panel to the pane under it
    let token = h.token(session, StatusPane::Left);
    let elsewhere = focus_elsewhere(&mut h);
    h.cx.simulate_click(at, gpui_kit::Modifiers::default());
    h.turn();
    assert!(h.focused(session, &token), "the pane under the panel took the click");
    assert!(!h.cx.update(|window, _| elsewhere.is_focused(window)));
    assert!(h.state.take_frontend_work().open_urls.is_empty());
}

#[gpui_kit::test]
fn a_realized_pane_waits_for_its_first_frame_after_a_busy_capture(cx: &mut TestAppContext) {
    let (library, window, ids) = three_sessions();
    let mut h = harness(cx, core_of(library), window);
    let hidden = ids[1];
    h.until("the hidden pane to start", |h| h.realized(hidden, StatusPane::Left));
    let token = h.token(hidden, StatusPane::Left);
    assert!(!h.shown(hidden, &token));
    let pane = h.shared(hidden, &token).pane().unwrap();
    pane.stall_next_paint();
    let first = pane.frame();
    assert!(first.stale);
    assert_eq!(first.frame.cols, 0, "a busy first capture has no published grid");

    pane.stall_next_paint();
    assert_eq!(h.wait_for_cols(hidden, &token), 79, "the hidden pane has the full grid");
    assert!(!h.shown(hidden, &token));
}

/// Upstream's #747 (launch with many restored sessions): every hidden page's terminal is laid out at the deck's own
/// bounds, never probed at other sizes, and a selection or a size change re-creates no terminal view.
#[gpui_kit::test]
fn many_pages_lay_out_at_the_decks_bounds_and_a_selection_or_resize_keeps_their_views(cx: &mut TestAppContext) {
    let (mut library, window, mut ids) = three_sessions();
    let store = library.store_mut(window).unwrap();
    let workspace = store.workspaces()[0].id();
    for index in 0..9 {
        ids.push(
            store
                .add_session(workspace, NewSession::at_cwd(format!("/tmp/{index}")))
                .unwrap(),
        );
    }
    let mut h = harness(cx, core_of(library), window);
    h.until("every pane to start", |h| {
        ids.iter().all(|id| h.realized(*id, StatusPane::Left))
    });
    let tokens: Vec<String> = ids.iter().map(|id| h.token(*id, StatusPane::Left)).collect();
    let views = |h: &mut Harness<'_>| -> Vec<gpui_kit::EntityId> {
        ids.iter()
            .zip(&tokens)
            .map(|(id, token)| {
                h.deck
                    .read_with(h.cx, |deck, _| deck.terminal(*id, token).unwrap().view.entity_id())
            })
            .collect()
    };
    let grids =
        |h: &mut Harness<'_>| -> Vec<u16> { ids.iter().zip(&tokens).map(|(id, token)| h.cols(*id, token)).collect() };
    let shown_cols = h.wait_for_cols(ids[0], &tokens[0]);
    assert_ne!(shown_cols, 0, "the shown page is laid out");
    h.until("every hidden page laid out at the deck's bounds", |h| {
        grids(h).iter().all(|cols| *cols == shown_cols)
    });
    let before = views(&mut h);
    let launched = h.launches.lock().unwrap().len();
    assert_eq!(launched, ids.len());

    // a selection change only flips visibility
    for id in [ids[7], ids[3], ids[11]] {
        h.store().select_session(Some(id));
        h.state.settle();
        h.turn();
    }
    assert_eq!(views(&mut h), before, "no view re-created by a selection");
    assert!(grids(&mut h).iter().all(|cols| *cols == shown_cols));

    // a wider deck: every page follows it, hidden ones included, in the same views
    h.cx.simulate_resize(size(px(1203.), px(600.)));
    h.until("every page laid out at the new bounds", |h| {
        let grids = grids(h);
        grids.iter().all(|cols| *cols == grids[0]) && grids[0] > shown_cols
    });
    assert_eq!(views(&mut h), before, "no view re-created by a resize");
    assert_eq!(h.launches.lock().unwrap().len(), launched, "no terminal launched again");
}

mod ask_form;
#[cfg(unix)]
mod color_scheme;
mod dashboard;
mod last_frame;
mod overlay;
mod overlay_visibility;
#[cfg(all(feature = "html", target_os = "linux"))]
mod page_sessions;
mod restart;

/// An attached row's scratch of its origin carries the row's own key for that attach as its token, so two rows of one
/// origin session keep apart (upstream's "give each attached row its own key for the origin scratch").
#[test]
fn an_origin_scratch_carries_the_rows_own_key() {
    let mut session = ngterm_core::model::Session::new(ngterm_core::model::SessionSeed {
        initial_cwd: "/srv".to_owned(),
        remote_host: Some("box".to_owned()),
        ..ngterm_core::model::SessionSeed::default()
    });
    let client = Uuid::new_v4();
    session.catalog_scratch = Some(ngterm_core::model::CatalogScratchMark {
        identity: Uuid::new_v4(),
        shown: true,
    });
    session.origin_scratch_client = Some(client);
    let launch = ScratchLaunch {
        command: Some("attach".to_owned()),
        live: None,
        home: "/local/home".to_owned(),
    };
    let (spec, seed) = launch.spec(Uuid::new_v4(), Uuid::new_v4(), &mut session);
    assert_eq!(spec.token, uuid_string(client));
    assert!(seed.is_none());
    assert_eq!(session.scratch_cwd, None);
}

/// Upstream's #1001: a session link hovered in a pane shows the session it selects, which the landing after the hover
/// names.
#[gpui_kit::test]
fn a_hovered_session_link_in_a_pane_shows_the_session_it_selects(cx: &mut TestAppContext) {
    let (library, window, ids) = three_sessions();
    let mut h = harness(cx, core_of(library), window);
    let (session, target) = (ids[0], ids[1]);
    h.store().session_mut(target).unwrap().custom_name = Some("build".to_owned());
    h.until("the pane to start", |h| h.realized(session, StatusPane::Left));
    let token = h.token(session, StatusPane::Left);
    let view = h
        .deck
        .read_with(h.cx, |deck, _| deck.terminal(session, &token).unwrap().view.clone());
    let link = format!("ngterm://session/{target}");
    let shared = h.shared(session, &token);
    print_link(&mut h, &view, &shared, &link);
    hover_first_link(&mut h, &view, &shared);
    assert_eq!(
        view.read_with(h.cx, |view, _| view.link_target().map(str::to_owned)),
        Some(link.clone())
    );
    h.turn();
    assert_eq!(
        view.read_with(h.cx, |view, _| view.link_label()).as_deref(),
        Some("Session: build")
    );
}

/// Echoes `link` in the pane of `shared` and waits until `view` paints it.
fn print_link(h: &mut Harness<'_>, view: &Entity<TerminalView>, shared: &Shared, link: &str) {
    shared.pane().unwrap().write(format!("{link}\n").as_bytes()).unwrap();
    h.until("the link to show", |h| {
        view.read_with(h.cx, |view, _| {
            view.painted()
                .is_some_and(|frame| frame.lines().join("\n").contains(link))
        })
    });
}

/// Moves the pointer with the link modifier along the first row of the pane laid out at the deck's left edge until
/// `view` hovers a link.
fn hover_first_link(h: &mut Harness<'_>, view: &Entity<TerminalView>, shared: &Shared) {
    let modifiers = gpui_kit::Modifiers {
        platform: cfg!(target_os = "macos"),
        control: !cfg!(target_os = "macos"),
        ..gpui_kit::Modifiers::default()
    };
    let (cell_x, cell_y) = shared.cell_size();
    for column in 0..20_u32 {
        #[expect(clippy::cast_possible_truncation, reason = "test coordinates")]
        let at = gpui_kit::point(
            px((4.0 + (f64::from(column) + 0.5) * cell_x) as f32),
            px((4.0 + 0.5 * cell_y) as f32),
        );
        h.cx.simulate_mouse_move(at, None, modifiers);
        if view.read_with(h.cx, |view, _| view.link_target().is_some()) {
            return;
        }
    }
}

/// Upstream's #1001: the label of a pane that does not hold the keyboard goes when the link modifier goes up, which
/// GPUI tells only the focused view, and no pane of a page shows its label while the page's HUD has the pointer.
#[gpui_kit::test]
fn an_unfocused_panes_label_goes_with_the_modifier_or_under_the_hud_pointer(cx: &mut TestAppContext) {
    let (library, window, ids) = three_sessions();
    let mut h = harness(cx, core_of(library), window);
    let session = ids[0];
    h.until("the primary to start", |h| h.realized(session, StatusPane::Left));
    h.dispatch(Command::Session(SessionCmd::Split), session, |_| {});
    h.until("the split pane to start", |h| h.realized(session, StatusPane::Right));
    let (primary, split) = (h.token(session, StatusPane::Left), h.token(session, StatusPane::Right));
    h.until("the even split", |h| {
        h.cols(session, &primary) == 39 && h.cols(session, &split) == 39
    });
    assert!(h.focused(session, &split) && !h.focused(session, &primary));
    let view = h
        .deck
        .read_with(h.cx, |deck, _| deck.terminal(session, &primary).unwrap().view.clone());
    let shared = h.shared(session, &primary);
    // fills the primary's first row, so the edge cell nearest a pointer over the split is on it
    let link = "https://example.com/0123456789abcdefghi";
    assert_eq!(link.len(), 39);
    print_link(&mut h, &view, &shared, link);
    hover_first_link(&mut h, &view, &shared);
    h.turn();
    assert_eq!(view.read_with(h.cx, |view, _| view.link_label()).as_deref(), Some(link));

    let pointer = h
        .deck
        .read_with(h.cx, |deck, _| Rc::clone(deck.page(session).unwrap().hud().pointer()));
    pointer.set(true);
    assert_eq!(
        view.read_with(h.cx, |view, _| view.link_label()),
        None,
        "the HUD over the page takes the link"
    );
    pointer.set(false);

    let deck = h.deck.clone();
    h.cx.update(|window, cx| {
        deck.update(cx, |deck, cx| {
            deck.modifiers_changed(gpui_kit::Modifiers::default(), window, cx);
        });
    });
    assert!(view.read_with(h.cx, |view, _| view.link_target().is_none()));
    assert_eq!(view.read_with(h.cx, |view, _| view.link_label()), None);

    let (_, cell_y) = shared.cell_size();
    #[expect(clippy::cast_possible_truncation, reason = "test coordinates")]
    let over_split = gpui_kit::point(px(600.), px((4.0 + 0.5 * cell_y) as f32));
    h.cx.simulate_mouse_move(over_split, None, gpui_kit::Modifiers::default());
    h.cx.update(|window, cx| {
        deck.update(cx, |deck, cx| {
            deck.modifiers_changed(gpui_kit::Modifiers::control(), window, cx);
        });
    });
    assert!(
        view.read_with(h.cx, |view, _| view.link_target().is_none()),
        "a pointer over another pane lights no link here"
    );
    hover_first_link(&mut h, &view, &shared);
    assert!(view.read_with(h.cx, |view, _| view.link_target().is_some()));
    // the Windows backend tells a window exit only by its hover flag
    let out = h.deck.read_with(h.cx, |deck, _| Rc::clone(deck.pointer_out()));
    out.painted(true);
    out.painted(false);
    h.cx.update(|window, cx| {
        deck.update(cx, |deck, cx| {
            deck.modifiers_changed(gpui_kit::Modifiers::control(), window, cx);
        });
    });
    assert!(
        view.read_with(h.cx, |view, _| view.link_target().is_none()),
        "a modifier pressed after the pointer left the window lights no link"
    );
}

/// A hidden page hears of no key: shown again, its pointer has the shape of the keys held then.
#[gpui_kit::test]
fn a_page_shown_again_shapes_its_pointer_by_the_keys_held_now(cx: &mut TestAppContext) {
    use gpui_kit::{CursorStyle, Modifiers};
    let (library, window, ids) = three_sessions();
    let mut h = harness(cx, core_of(library), window);
    h.until("every pane to start", |h| {
        ids.iter().all(|id| h.realized(*id, StatusPane::Left))
    });
    let token = h.token(ids[0], StatusPane::Left);
    let view = h
        .deck
        .read_with(h.cx, |deck, _| deck.terminal(ids[0], &token).unwrap().view.clone());
    let shape = |h: &Harness<'_>| view.read_with(h.cx, |view, _| view.pointer_style());
    let show = |h: &mut Harness<'_>, id: Uuid| {
        h.store().select_session(Some(id));
        h.turn();
    };
    let block = Modifiers {
        control: !cfg!(target_os = "macos"),
        alt: true,
        ..Modifiers::default()
    };

    h.cx.simulate_modifiers_change(block);
    assert_eq!(shape(&h), CursorStyle::Crosshair);
    show(&mut h, ids[1]);
    h.cx.simulate_modifiers_change(Modifiers::default());
    show(&mut h, ids[0]);
    assert_eq!(shape(&h), CursorStyle::IBeam, "the keys went up over another page");

    show(&mut h, ids[1]);
    h.cx.simulate_modifiers_change(block);
    show(&mut h, ids[0]);
    assert_eq!(shape(&h), CursorStyle::Crosshair, "the keys are down");

    show(&mut h, ids[1]);
    h.cx.deactivate_window();
    // Wayland and X11 still give the keys of the last event
    h.cx.update(|window, _| window.set_modifiers(block));
    show(&mut h, ids[0]);
    assert_eq!(shape(&h), CursorStyle::IBeam, "an inactive window hears of no release");
}

/// A hidden terminal hears of no move: shown again while the link modifier is down, it lights the link of its old pointer
/// position only if the pointer still rests there.
#[gpui_kit::test]
fn a_terminal_shown_again_lights_no_link_that_the_pointer_left(cx: &mut TestAppContext) {
    use gpui_kit::{Modifiers, point};
    let (library, window, ids) = three_sessions();
    let mut h = harness(cx, core_of(library), window);
    h.until("every pane to start", |h| {
        ids.iter().all(|id| h.realized(*id, StatusPane::Left))
    });
    let token = h.token(ids[0], StatusPane::Left);
    let view = h
        .deck
        .read_with(h.cx, |deck, _| deck.terminal(ids[0], &token).unwrap().view.clone());
    let shared = h.shared(ids[0], &token);
    print_link(&mut h, &view, &shared, "https://example.com/0123456789");
    let held = Modifiers {
        platform: cfg!(target_os = "macos"),
        control: !cfg!(target_os = "macos"),
        ..Modifiers::default()
    };
    let lit = |h: &Harness<'_>| view.read_with(h.cx, |view, _| view.link_target().is_some());
    for scratch in [false, true] {
        let hide = |h: &mut Harness<'_>, hidden: bool| {
            if scratch {
                h.dispatch(Command::Session(SessionCmd::Scratch), ids[0], |_| {});
            } else {
                h.store().select_session(Some(ids[usize::from(hidden)]));
            }
            h.turn();
        };
        hover_first_link(&mut h, &view, &shared);
        assert!(lit(&h), "scratch {scratch}");
        hide(&mut h, true);
        hide(&mut h, false);
        assert!(lit(&h), "scratch {scratch}: the pointer did not move");
        // X11 rounds the position it gives after a resize or an activation
        h.cx.update(gpui_kit::Window::bounds_changed);
        let deck = h.deck.clone();
        for modifiers in [Modifiers::default(), held] {
            h.cx.update(|window, cx| deck.update(cx, |deck, cx| deck.modifiers_changed(modifiers, window, cx)));
        }
        assert!(lit(&h), "scratch {scratch}: only the window changed");

        hide(&mut h, true);
        h.cx.simulate_mouse_move(point(px(400.), px(300.)), None, held);
        hide(&mut h, false);
        assert!(!lit(&h), "scratch {scratch}: the pointer is on no link");
    }
}

/// A terminal that hides during a drag still hears the button go up: shown again, the pointer drags no selection.
#[gpui_kit::test]
fn a_button_released_over_another_page_ends_the_drag(cx: &mut TestAppContext) {
    use gpui_kit::Modifiers;
    let (library, window, ids) = three_sessions();
    let mut h = harness(cx, core_of(library), window);
    h.until("every pane to start", |h| {
        ids.iter().all(|id| h.realized(*id, StatusPane::Left))
    });
    let token = h.token(ids[0], StatusPane::Left);
    let view = h
        .deck
        .read_with(h.cx, |deck, _| deck.terminal(ids[0], &token).unwrap().view.clone());
    let shared = h.shared(ids[0], &token);
    print_link(&mut h, &view, &shared, "https://example.com/0123456789");
    let at = |x: f32| point(px(x), px(10.));
    let selected = || shared.pane().unwrap().selection();
    let show = |h: &mut Harness<'_>, id: Uuid| {
        h.store().select_session(Some(id));
        h.turn();
    };

    h.cx.simulate_mouse_down(at(3.), MouseButton::Left, Modifiers::default());
    h.cx.simulate_mouse_move(at(60.), Some(MouseButton::Left), Modifiers::default());
    let dragged = selected();
    assert!(dragged.is_some());
    show(&mut h, ids[1]);
    h.cx.simulate_mouse_up(at(60.), MouseButton::Left, Modifiers::default());
    show(&mut h, ids[0]);
    h.cx.simulate_mouse_move(at(150.), None, Modifiers::default());
    assert_eq!(selected(), dragged);
}

/// A click is a press and a release on a link that shows: a release over another page opens nothing.
#[gpui_kit::test]
fn a_release_over_another_page_opens_no_link_of_the_hidden_one(cx: &mut TestAppContext) {
    use gpui_kit::Modifiers;
    let (library, window, ids) = three_sessions();
    let mut h = harness(cx, core_of(library), window);
    h.until("every pane to start", |h| {
        ids.iter().all(|id| h.realized(*id, StatusPane::Left))
    });
    let token = h.token(ids[0], StatusPane::Left);
    let (view, terminal) = h.deck.read_with(h.cx, |deck, _| {
        let pane = deck.terminal(ids[0], &token).unwrap();
        (pane.view.clone(), pane.terminal.clone())
    });
    let shared = h.shared(ids[0], &token);
    print_link(&mut h, &view, &shared, "https://example.com/0123456789");
    let opened = Rc::new(std::cell::Cell::new(0));
    let count = Rc::clone(&opened);
    h.cx.update(|_, cx| {
        cx.subscribe(&terminal, move |_, event, _| {
            if matches!(event, crate::terminal::TerminalEvent::OpenUrl { .. }) {
                count.set(count.get() + 1);
            }
        })
        .detach();
    });
    let held = Modifiers {
        platform: cfg!(target_os = "macos"),
        control: !cfg!(target_os = "macos"),
        ..Modifiers::default()
    };
    for (over, opens) in [(ids[1], 0), (ids[0], 1)] {
        hover_first_link(&mut h, &view, &shared);
        let at = h.cx.update(|window, _| window.mouse_position());
        h.cx.simulate_mouse_down(at, MouseButton::Left, held);
        h.store().select_session(Some(over));
        h.turn();
        h.cx.simulate_mouse_up(at, MouseButton::Left, held);
        assert_eq!(opened.get(), opens);
        h.store().select_session(Some(ids[0]));
        h.turn();
    }
}

/// The keys of a block selection, which make the pointer a crosshair.
fn block_keys() -> gpui_kit::Modifiers {
    gpui_kit::Modifiers {
        control: !cfg!(target_os = "macos"),
        alt: true,
        ..gpui_kit::Modifiers::default()
    }
}

/// A new terminal heard of no key: it opens under a resting pointer with the shape of the keys held then, also while the
/// sidebar's search keeps the keyboard.
#[gpui_kit::test]
fn a_scratch_that_opens_shapes_its_pointer_by_the_keys_held_now(cx: &mut TestAppContext) {
    use gpui_kit::CursorStyle;
    let (library, window, ids) = three_sessions();
    let mut h = harness(cx, core_of(library), window);
    let session = ids[0];
    h.until("the pane to start", |h| h.realized(session, StatusPane::Left));
    let search = focus_elsewhere(&mut h);
    h.deck.update(h.cx, |deck, _| deck.set_fields(search.clone(), None));
    h.cx.simulate_modifiers_change(block_keys());
    h.dispatch(Command::Session(SessionCmd::Scratch), session, |_| {});
    h.until("the scratch to start", |h| h.realized(session, StatusPane::Scratch));
    let shape = |h: &mut Harness<'_>, session: Uuid, pane: StatusPane| {
        let token = h.token(session, pane);
        assert!(h.shown(session, &token) && !h.focused(session, &token));
        h.deck.read_with(h.cx, |deck, cx| {
            deck.terminal(session, &token).unwrap().view.read(cx).pointer_style()
        })
    };
    assert_eq!(shape(&mut h, session, StatusPane::Scratch), CursorStyle::Crosshair);

    h.store().select_session(Some(ids[1]));
    h.turn();
    h.cx.deactivate_window();
    // Wayland and X11 still give the keys of the last event
    h.cx.update(|window, _| window.set_modifiers(block_keys()));
    h.dispatch(Command::Session(SessionCmd::Scratch), ids[1], |_| {});
    h.until("the scratch to start", |h| h.realized(ids[1], StatusPane::Scratch));
    assert_eq!(
        shape(&mut h, ids[1], StatusPane::Scratch),
        CursorStyle::IBeam,
        "an inactive window hears of no release"
    );
}

/// A pane that moves under a resting pointer has another cell there, so its link goes, and comes back with the pane.
#[gpui_kit::test]
fn a_pane_that_moves_under_the_pointer_lights_only_the_link_there_now(cx: &mut TestAppContext) {
    use gpui_kit::Modifiers;
    let (library, window, ids) = three_sessions();
    let mut h = harness(cx, core_of(library), window);
    let session = ids[0];
    h.until("the primary to start", |h| h.realized(session, StatusPane::Left));
    h.dispatch(Command::Session(SessionCmd::Split), session, |_| {});
    h.until("the split pane to start", |h| h.realized(session, StatusPane::Right));
    let token = h.token(session, StatusPane::Right);
    h.until("the even split", |h| h.cols(session, &token) == 39);
    let view = h
        .deck
        .read_with(h.cx, |deck, _| deck.terminal(session, &token).unwrap().view.clone());
    let shared = h.shared(session, &token);
    print_link(&mut h, &view, &shared, "https://e.test");
    let held = Modifiers {
        platform: cfg!(target_os = "macos"),
        control: !cfg!(target_os = "macos"),
        ..Modifiers::default()
    };
    let lit = |h: &Harness<'_>| view.read_with(h.cx, |view, _| view.link_target().is_some());

    h.cx.simulate_mouse_move(point(px(430.), px(10.)), None, held);
    assert!(lit(&h));
    for (ratio, cols, live) in [(0.25, 59, false), (0.5, 39, true)] {
        h.state.set_split_ratio(session, ratio);
        h.until("the moved divider", |h| h.cols(session, &token) == cols);
        assert_eq!(lit(&h), live, "ratio {ratio}");
    }
}

#[test]
fn a_hover_flag_change_moves_the_pointer_out_or_back_in() {
    let out = PointerOut::default();
    out.painted(true);
    out.painted(false);
    assert!(out.is_out(), "the flag going down is an exit");
    out.painted(true);
    assert!(!out.is_out(), "the flag coming back with no move is a return");
    out.painted(false);
    out.moved(true);
    out.painted(false);
    assert!(out.is_out(), "a pass in and out within one frame ends out");
    out.moved(false);
    out.painted(false);
    assert!(!out.is_out(), "a move with no flag keeps the pointer in");
    out.exited();
    assert!(out.is_out());
    out.painted(true);
    out.exited();
    out.painted(true);
    assert!(
        !out.is_out(),
        "the flag coming back after an exit event with no paint between is a return"
    );
}

/// The first key asks for the lead and is no input, as in upstream. The next keys wait for the lead.
#[gpui_kit::test]
fn the_keys_after_the_one_that_takes_the_lead_reach_the_program_once_the_pane_leads(cx: &mut TestAppContext) {
    the_keys_after_the_ask_reach_the_program(cx, |h, _, _| {
        h.cx.simulate_keystrokes("a");
        // held a little too long
        crate::keymap_dispatch::simulate_repeats(true);
        h.cx.simulate_keystrokes("a a");
        crate::keymap_dispatch::simulate_repeats(false);
    });
}

#[gpui_kit::test]
fn the_keys_after_a_click_that_takes_the_lead_reach_the_program_once_the_pane_leads(cx: &mut TestAppContext) {
    the_keys_after_the_ask_reach_the_program(cx, |h, session, token| {
        let clicks = h.deck.read_with(h.cx, |deck, _| {
            super::cover_clicks(h.state.poster(), session, deck.terminal(session, token).unwrap())
        });
        h.cx.update(|window, cx| (clicks.take)(window, cx));
    });
}

fn the_keys_after_the_ask_reach_the_program(cx: &mut TestAppContext, ask: impl FnOnce(&mut Harness<'_>, Uuid, &str)) {
    let resources = live_resources();
    let (mut h, session, token, shared) = covered_live_pane(cx, resources.path());
    ask(&mut h, session, &token);
    h.cx.simulate_keystrokes("b c");
    let nonce = take_over(&mut h, session, "d");
    h.cx.simulate_keystrokes("e");
    let fresh = h.shared(session, &token);
    assert!(!Rc::ptr_eq(&fresh, &shared));
    assert!(
        !shown_text(&fresh).contains('b'),
        "the program gets nothing before the pane leads"
    );
    report_role(&mut h, session, &token, &nonce, "leader");
    h.until("the keys in the program", |_| shown_text(&fresh).contains("bcde"));
    assert!(!shown_text(&fresh).contains('a'), "the key that asked is no input");
}

/// Another client can take the lead again before this one has it. The cover then offers the takeover as at first.
#[gpui_kit::test]
fn the_key_after_a_takeover_that_failed_asks_again_and_is_no_input(cx: &mut TestAppContext) {
    let resources = live_resources();
    let (mut h, session, token, _) = covered_live_pane(cx, resources.path());
    h.cx.simulate_keystrokes("a b");
    let nonce = take_over(&mut h, session, "c");
    report_role(&mut h, session, &token, &nonce, "follower");
    assert!(h.shared(session, &token).lead_covered());

    h.cx.simulate_keystrokes("x y");
    let nonce = take_over(&mut h, session, "z");
    // the user still holds the key that asked
    crate::keymap_dispatch::simulate_repeats(true);
    h.cx.simulate_keystrokes("x");
    crate::keymap_dispatch::simulate_repeats(false);
    report_role(&mut h, session, &token, &nonce, "leader");
    let fresh = h.shared(session, &token);
    h.until("the keys in the program", |_| shown_text(&fresh).contains("yz"));
    let text = shown_text(&fresh);
    assert!(!text.contains(['a', 'b', 'c', 'x']), "{text:?}");
}

/// The windows can sync for another task while the ask is still in the queue.
#[gpui_kit::test]
fn a_sync_before_the_core_has_the_ask_keeps_the_input_after_it(cx: &mut TestAppContext) {
    the_keys_after_the_ask_reach_the_program(cx, |h, _, _| {
        h.cx.simulate_keystrokes("a");
        let (deck, state) = (h.deck.clone(), &mut h.state);
        h.cx.update(|window, cx| deck.update(cx, |deck, cx| deck.reconcile(&mut state.core, false, window, cx)));
    });
}

/// An ask that starts no attach leaves the cover as it was, and the next key asks again.
#[gpui_kit::test]
fn a_key_after_an_ask_that_started_nothing_asks_again(cx: &mut TestAppContext) {
    let resources = live_resources();
    let (mut h, session, token, shared) = covered_live_pane(cx, resources.path());
    h.cx.simulate_keystrokes("a");
    h.cx.simulate_keystrokes("b");
    h.turn();
    for replacement in h.state.core.take_pane_replacements() {
        h.state.core.replacement_dropped(&replacement);
    }
    h.turn();
    h.cx.simulate_keystrokes("x y");
    let nonce = take_over(&mut h, session, "z");
    report_role(&mut h, session, &token, &nonce, "leader");
    let fresh = h.shared(session, &token);
    assert!(!Rc::ptr_eq(&fresh, &shared));
    h.until("the keys in the program", |_| shown_text(&fresh).contains("yz"));
    let text = shown_text(&fresh);
    assert!(!text.contains(['a', 'b', 'x']), "{text:?}");
}

fn shown_text(shared: &Shared) -> String {
    shared.pane().unwrap().frame().frame.lines().join("\n")
}

/// Runs the one takeover that the core asked for, `typed` between the new terminal and the start of its program; the nonce
/// of its attachment.
fn take_over(h: &mut Harness<'_>, session: Uuid, typed: &'static str) -> String {
    h.turn();
    let replacements = h.state.core.take_pane_replacements();
    assert_eq!(replacements.len(), 1, "one takeover");
    let (deck, state) = (h.deck.clone(), &mut h.state);
    assert!(h.cx.update(|window, cx| {
        deck.update(cx, |deck, cx| {
            deck.replace_pane(&mut state.core, &replacements[0], window, cx)
        })
    }));
    h.state.core.pane_replaced(&replacements[0]);
    h.cx.simulate_keystrokes(typed);
    h.until("the fresh terminal to start", |h| h.realized(session, StatusPane::Left));
    let env = &replacements[0].env;
    let nonce = env.iter().find(|(key, _)| key == "NGTERM_LIVE_MANAGED").unwrap();
    nonce.1.clone()
}

fn report_role(h: &mut Harness<'_>, session: Uuid, token: &str, nonce: &str, role: &str) {
    let report = ngterm_core::PaneReport::Title(format!("ngterm-live-role;{nonce}:{role}:1"));
    h.state.report_pane(session, token, &report);
    h.turn();
}
