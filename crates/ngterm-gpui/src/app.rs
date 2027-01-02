//! The app shell: who this build is, the core and its control server on the main loop, the windows brought in line
//! with the model after every task that changed something (`windows.rs`), the frontend's work landed with the app
//! context, and the quit path.
//! Ported from `agterm-gtk/src/app.rs`.
//!
//! Order on launch follows the GTK build (and upstream's `agtermApp`): the control server settles socket ownership
//! before anything could spawn a shell, so a shell's `NGTERM_SOCKET` is right from the start (`<socket>.unavailable`
//! when another instance owns the socket), and the server starts serving once the state is attached.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use gpui_kit::{App, AppContext, Entity, QuitMode};
use ngterm_app::launch_trace::{self, Stage};
use ngterm_core::first_run::FirstRunWelcome;
use ngterm_core::paths::{self, Env, ProcessEnv};
use ngterm_core::persist::{LibraryPersistence, SettingsStore};
use ngterm_core::restore::autosave::{UI_TEST_SECONDS, autosave_interval};
use ngterm_core::{Core, CoreConfig, CoreState};
use ngterm_host::MainLoop;
use ngterm_proto::{AppIdentity, Request};
use ngterm_server::ControlServer;
use ngterm_session::launch::Runtime;

use crate::deck::{DeckEnv, Watermarks};
use crate::instance::{Activation, BusRequest};
use crate::main_loop::{self, GpuiMainLoop};
use crate::pane::PaneContext;
use crate::session_host::{self, AppConfig};
use crate::state::{AppState, Poster, post};
use crate::windows::{ConfigHost, Windows};

/// The capabilities of the Rust target profile this build implements (`conformance/docs/rust-build.md`). Each is
/// claimed once its commands work in this frontend (plan > Development Approach). Windows claims neither
/// `posix-command-line` (a command line runs through `cmd.exe` there, `ngterm_host::command_line`) nor
/// `untitled-panes` (the console host titles each pane with its program's path); it claims `cmd-command-line`, a
/// hook's, a custom command's, an overlay program's and a scratch command's line run as `cmd`'s command text, and
/// `windows-shells`, a pane running PowerShell or `cmd.exe` gets a rerun's replay quoted for it
/// (`ngterm_core::shell_dialect`). Nor does it claim `osc-answers`: its pseudoconsole drops the OSC answers on their
/// way to a pane's program. macOS does not claim `private-primary`: a program's primary-selection write goes to the
/// system pasteboard there; nor `tab-reaches-every-control`: whether Tab reaches more than the text fields of Settings
/// is a system setting there. Every OS claims `agent-chat`, the Rust-only agent record and `ngtermctl agent` behind the
/// Android chat view, which serve no UI, `pages-survive`, the Rust-only parking of a page whose presenter went until
/// the next one is handed it, `kitty-clipboard`, a program's Kitty clipboard protocol, `agterm-peer`, attaching an
/// upstream agterm Mac's sessions, and `shell-profiles`, the Rust-only shell profiles a pane runs in place of the login
/// shell, `sidebar-search`, the sidebar's session search, `auto-follow-skips-ended`, auto-follow's skip of a blocked
/// session that runs nothing, `live-attach-no-select`, `live attach --no-select`, `split-focus-survives-relaunch`,
/// a split's focused pane kept across a relaunch, and `live-attach-one-row`, a second `live attach` of a shown
/// session answering with its row, and `own-updater`, ngterm's own updater, with no update feed outside a release
/// archive and an "Update needs attention" state, and `hud-text`, `session.hud.text`'s read-back of a HUD's painted
/// text, and `hud-fits-pane`, a plain HUD's rows wrapped at the width of its panel. Linux alone claims
/// `web-worker-faults`: its pages' engine runs in the `ngterm-web` worker, which a launch can make misbehave,
/// `private-clipboard`: its clipboard is its own display's, which macOS and Windows share with the desktop, and
/// `viewer-opens-urls`: a program's web address on a remote origin opens in the viewer's browser, which only the Linux
/// harness can stand in for.
#[cfg(not(any(windows, target_os = "macos")))]
pub const CAPABILITIES: &[&str] = &[
    "posix-shell",
    "hidden-split-holds-focus",
    "posix-command-line",
    "untitled-panes",
    "osc-answers",
    "private-primary",
    "tab-reaches-every-control",
    "agent-chat",
    "pages-survive",
    "kitty-clipboard",
    "agterm-peer",
    "shell-profiles",
    "sidebar-search",
    "auto-follow-skips-ended",
    "live-attach-no-select",
    "split-focus-survives-relaunch",
    "live-attach-one-row",
    "own-updater",
    "hud-text",
    "hud-fits-pane",
    "web-worker-faults",
    "private-clipboard",
    "viewer-opens-urls",
];
/// The capabilities of the Rust target profile this build implements on macOS (see Linux's above).
#[cfg(target_os = "macos")]
pub const CAPABILITIES: &[&str] = &[
    "posix-shell",
    "hidden-split-holds-focus",
    "posix-command-line",
    "untitled-panes",
    "osc-answers",
    "agent-chat",
    "pages-survive",
    "kitty-clipboard",
    "agterm-peer",
    "shell-profiles",
    "sidebar-search",
    "auto-follow-skips-ended",
    "live-attach-no-select",
    "split-focus-survives-relaunch",
    "live-attach-one-row",
    "own-updater",
    "hud-text",
    "hud-fits-pane",
];
/// The capabilities of the Rust target profile this build implements on Windows (see Linux's above).
#[cfg(windows)]
pub const CAPABILITIES: &[&str] = &[
    "posix-shell",
    "hidden-split-holds-focus",
    "cmd-command-line",
    "windows-shells",
    "private-primary",
    "tab-reaches-every-control",
    "agent-chat",
    "pages-survive",
    "kitty-clipboard",
    "agterm-peer",
    "shell-profiles",
    "sidebar-search",
    "auto-follow-skips-ended",
    "live-attach-no-select",
    "split-focus-survives-relaunch",
    "live-attach-one-row",
    "own-updater",
    "hud-text",
    "hud-fits-pane",
];

/// `e2e-feed` in a build of that feature, the e2e suite's own: it takes releases from a loopback feed.
const E2E_FEED: &[&str] = if ngterm_update::E2E_FEED { &["e2e-feed"] } else { &[] };
/// `e2e-web-engine` in such a build on Linux, the one platform whose pages download their engine.
const E2E_WEB_ENGINE: &[&str] = if ngterm_update::E2E_FEED && cfg!(target_os = "linux") {
    &["e2e-web-engine"]
} else {
    &[]
};

/// The capabilities this host claims: the profile's, and the `live` ones by host ([`session_host::claims`]).
#[must_use]
pub fn capabilities(live: &[&str]) -> Vec<String> {
    CAPABILITIES
        .iter()
        .chain(E2E_FEED)
        .chain(E2E_WEB_ENGINE)
        .chain(live)
        .copied()
        .map(str::to_owned)
        .collect()
}

/// The serving build, projected into `version`, `tree.app` and every shell's `TERM_PROGRAM_VERSION`.
#[must_use]
pub fn identity() -> AppIdentity {
    AppIdentity::from_recorded(env!("CARGO_PKG_VERSION"), option_env!("NGTERM_BUILD_COMMIT"))
}

/// The version of the GPUI this build links (`build.rs`).
pub const GPUI_VERSION: &str = env!("NGTERM_GPUI_VERSION");

/// The argument that makes `ngterm` print the identity this build records ([`build_identity_text`]) and end before
/// anything of the app starts: `scripts/stage.sh` writes the staged identity file from it.
pub const BUILD_IDENTITY_FLAG: &str = "--build-identity";

/// [`identity`] as the staged layout's identity file holds it (`ngterm_core::identity::staged_text`), and a third line
/// in an `e2e-feed` build, which the release workflow's identity checks then refuse.
#[must_use]
pub fn build_identity_text() -> String {
    let mut text = ngterm_core::identity::staged_text(&identity());
    for feature in E2E_FEED {
        text.push_str(feature);
        text.push('\n');
    }
    text
}

/// The socket the app binds.
#[must_use]
pub fn control_socket(env: &dyn Env) -> PathBuf {
    paths::app_socket_path(env)
}

/// What shells get as `NGTERM_SOCKET`. A path that is not UTF-8 is spelled lossily, which names a path nothing
/// serves: a shell then reaches no instance rather than another one.
#[must_use]
pub fn advertised_socket(server: &ControlServer) -> String {
    server.advertised_path().to_string_lossy().into_owned()
}

/// The model as the last run left it in the state dir (upstream's launch bootstrap), with the settings.
fn load_state(env: &dyn Env) -> CoreState {
    let state_dir = paths::state_dir(env);
    let home = paths::home_dir(env).map_or_else(|| "/".to_owned(), |home| home.to_string_lossy().into_owned());
    let settings = SettingsStore::new(&state_dir).load();
    let mut persistence = LibraryPersistence::new(&state_dir);
    let library = persistence.bootstrap_with_flagged_layout(&home, settings.effective_flagged_view_layout());
    CoreState {
        library,
        settings,
        persistence: Some(persistence),
    }
}

/// The process seam of the hooks and custom commands: children start through [`SystemLauncher`], and each exit comes
/// back as a main-loop task that settles.
///
/// [`SystemLauncher`]: ngterm_app::hook_runner::SystemLauncher
fn process_host(poster: &Poster, socket: String) -> ngterm_core::ProcessHost {
    let posting = poster.clone();
    ngterm_core::ProcessHost {
        launcher: Arc::new(ngterm_app::hook_runner::SystemLauncher),
        poster: Arc::new(move |task: ngterm_core::CoreTask| {
            post(&posting, move |state: &mut AppState| {
                task(&mut state.core);
                state.settle();
            });
        }),
        socket,
        cli_dir: std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_path_buf)),
        path: std::env::var("PATH").ok(),
    }
}

/// What the core reaches the host through, and the launch decisions frozen before the first terminal.
fn install_launch_hosts(core: &mut Core, runtime: &Runtime, poster: &Poster, socket: String) {
    // `version`'s `installed`: the build on disk where this executable was started from, re-read on every request
    core.set_installed_source(
        std::env::current_exe()
            .ok()
            .and_then(|executable| ngterm_core::identity::InstalledSource::of_executable(&executable)),
    );
    core.set_config_locator(paths::ConfigLocator::capture(&ProcessEnv));
    core.set_ui_test_launch(ngterm_core::is_ui_test_launch(&ProcessEnv));
    let decision = ngterm_app::restore_launch::launch_decision(core.settings(), runtime, &ProcessEnv);
    core.set_restore_launch(decision);
    core.load_restore_denylist_at_launch();
    core.set_process_table(
        Box::new(ngterm_app::process_table::ProcTable::new()),
        ngterm_app::restore_launch::shell_basename(&ProcessEnv),
    );
    core.set_process_host(process_host(poster, socket));
    // the launch reap and a pending live sessions reset finish before any window mounts (upstream's
    // `GhosttyApp.restoreLaunchDecision`), and the selected sessions wake before any window shows, so their panes
    // spawn on their first ask while the rest of the restore stays dormant
    session_host::install(core, runtime);
    core.wake_shown_sessions();
    // read at launch: a file edited later takes effect only on reload
    core.load_keymap_at_launch();
    core.load_hooks_at_launch();
    core.load_remotes_at_launch();
    core.set_self_check(ngterm_core::remote::this_machine::self_check(
        ngterm_term::pwd::local_hostname(),
    ));
    // the rows attached from other machines when it last ran, each machine listed off the main thread
    core.reattach_saved_remotes();
}

/// What a primary launch runs with.
pub struct Launch {
    /// The application id, which every window carries as its Wayland app id / X11 class.
    pub app_id: String,
    /// The bus requests other launches send (`instance.rs`), fed into the main loop once the app runs.
    pub requests: async_channel::Receiver<BusRequest>,
    /// What this launch was handed (read before GPUI started): its own X11 startup sequence ends on the first window.
    pub activation: Activation,
    /// The session link among this launch's arguments ([`crate::instance::launch_link`]): selected once every restored
    /// window is shown.
    pub link: Option<String>,
}

/// Runs the app until it quits; the exit status.
#[must_use]
pub fn run(launch: Launch) -> i32 {
    // GPUI's Linux default quits when the last window closes, which hiding the quick terminal (a removed layer
    // surface) would trigger: this app quits only through its own quit path
    let app = gpui_kit::application()
        .with_quit_mode(QuitMode::Explicit)
        .with_assets(crate::titlebar::Icons);
    let main_loop = Arc::new(GpuiMainLoop::<AppState>::new(app.background_executor()));
    let posting: Arc<dyn MainLoop<AppState>> = Arc::clone(&main_loop) as _;
    #[cfg(target_os = "macos")]
    {
        let poster = Arc::downgrade(&posting);
        app.on_reopen(move |_| {
            post(&poster, |state: &mut AppState| {
                state.activation_requested(Activation::default());
            });
        });
        let poster = Arc::downgrade(&posting);
        app.on_open_urls(move |urls| {
            crate::state::session_link_open::open_urls(&poster, urls, is_launching());
        });
    }
    // SIGTERM (the console's Ctrl events and the session's end on Windows) is this process's from here: it is the
    // primary
    if let Err(error) = crate::signals::quit_on_termination(Arc::downgrade(&posting)) {
        tracing::error!(%error, "the system's quit is not handled: it ends the app without the quit save");
    }
    app.run(move |cx| start(cx, launch, main_loop, posting));
    tracing::info!("quit: the application run returned");
    0
}

/// What the quit path stops, owned by the main thread from launch on.
struct Shell {
    main_loop: Arc<GpuiMainLoop<AppState>>,
    /// The strong side of every [`Poster`]: posters reach the loop while the shell lives.
    posting: Arc<dyn MainLoop<AppState>>,
    server: RefCell<ControlServer>,
    /// Held while the control socket is bound: App Nap stays off (macOS; Linux and Windows nap no app that serves).
    #[cfg(target_os = "macos")]
    serving: RefCell<Option<crate::macos::ServingActivity>>,
    state: Entity<AppState>,
    windows: RefCell<Windows>,
    /// Where the core's banners go: the desktop's notification server.
    banners: crate::notifications::Desktop,
    /// The orderly shutdown ran.
    shut_down: Cell<bool>,
}

fn start(cx: &mut App, launch: Launch, main_loop: Arc<GpuiMainLoop<AppState>>, posting: Arc<dyn MainLoop<AppState>>) {
    launch_trace::mark(Stage::DidFinishLaunchingEntry, "");
    // before this launch writes anything: the first launch seeds a window and saves it at once
    let had_prior_state = FirstRunWelcome::has_prior_state(&paths::state_dir(&ProcessEnv));
    let poster: Poster = Arc::downgrade(&posting);
    init_frontend(&poster, cx);
    let server = ControlServer::new(control_socket(&ProcessEnv));
    let identity = identity();
    let context = PaneContext {
        socket: advertised_socket(&server),
        program_version: identity.version.clone(),
    };
    let resources = session_host::resources();
    let mut core = launch_core(identity, resources.as_deref(), &poster, context.socket.clone(), cx);
    // the desktop's side before the config loads, so the first terminal starts on it (`appearance.rs`)
    let desktop = crate::appearance::DesktopSide::read(cx);
    let dark = desktop.is_dark();
    let windows = windows(context, resources, dark, &poster, &launch);
    core.set_menu_reader(windows.menu_reader());
    // the HTML overlays: the core's page host, their engine's event pump, and the terminals' colors they are drawn in
    crate::html_overlay::install(&mut core, paths::state_dir(&ProcessEnv), poster.clone());
    let host = ngterm_term::pwd::local_hostname().unwrap_or_else(|| "this machine".to_owned());
    core.serve_origin_windows(host, Some(&paths::state_dir(&ProcessEnv)));
    crate::html_overlay::init(cx);
    crate::html_overlay::refresh_themes(&crate::html_overlay::colors_of(&windows.env().config()), cx);
    let welcome_due = FirstRunWelcome::is_due(core.settings().welcome_shown, had_prior_state);
    let banners = crate::notifications::Desktop::start(launch.app_id.clone(), poster.clone(), cx.background_executor());
    // the windows open later, in `land`: the restored library's open windows are the ones this launch presents
    let presenting = core.library().open_ids().len();
    let state = cx.new(|_| {
        let mut state = AppState::new(core);
        state.launched_on(dark);
        state
    });
    crate::state::install(&state, cx);
    crate::updater::init(&state, poster.clone(), cx);
    let bundled = ngterm_app::integrations::Environment::process().and_then(|found| found.bundled_cli);
    crate::settings::phones::install(&ProcessEnv, bundled.as_deref(), cx);
    let tasks = main_loop.tasks();
    let shell = Rc::new(Shell {
        main_loop,
        posting,
        server: RefCell::new(server),
        #[cfg(target_os = "macos")]
        serving: RefCell::new(None),
        state: state.clone(),
        windows: RefCell::new(windows),
        banners,
        shut_down: Cell::new(false),
    });
    let landing = Rc::clone(&shell);
    main_loop::drive(tasks, state, move |state, cx| land(&landing, state, cx), cx).detach();
    let attaching = poster.clone();
    post(&poster, move |state: &mut AppState| state.attach(attaching));
    // after `launch_core` restored the tree (`load_state`) and loaded the hooks (`install_launch_hosts`), and after the
    // attach post: a hook on it calls back over the socket, so a launch whose server did not start emits none
    // (upstream's `emitAppLaunched(ready:)`)
    let ready = start_serving(&shell);
    post(&poster, move |state: &mut AppState| {
        state.core.emit_app_launched(ready);
        state.settle();
    });
    // last, once the windows are presented: the dialog opens over the frontmost one
    if welcome_due {
        post(&poster, AppState::request_welcome);
    }
    forward_bus_requests(launch.requests, poster.clone(), cx);
    open_launch_link(launch.link, &poster);
    // `remotes.conf` is read at launch (`install_launch_hosts`); from here its edits are followed, and the remote links
    // retried when the network comes back or the machine wakes
    post(&poster, AppState::watch_remotes);
    let autosave = autosave_interval(std::env::var(UI_TEST_SECONDS).ok().as_deref());
    post(&poster, move |state: &mut AppState| {
        state.arm_foreground_autosave(autosave);
    });
    crate::remote::observe_links(poster.clone());
    desktop.follow(&poster);
    // the last window closing quits, as in the GTK build
    let closing = poster;
    cx.on_window_closed(move |cx, _| {
        if cx.windows().is_empty() {
            post(&closing, AppState::request_quit);
        }
    })
    .detach();
    // a quit that did not come through the loop still saves and stops the control channel
    let quitting = Rc::clone(&shell);
    cx.on_app_quit(move |cx| {
        shut_down(&quitting, cx);
        async {}
    })
    .detach();
    launch_trace::mark(Stage::DidFinishLaunchingExit, &format!("windows={presenting}"));
}

/// Starts the control server, its requests answered on the main loop; whether it serves. While it does, App Nap stays
/// off (macOS).
fn start_serving(shell: &Shell) -> bool {
    let serving = Arc::clone(&shell.posting);
    let started = shell
        .server
        .borrow_mut()
        .start(serving, |state: &mut AppState, request: Request| {
            state.handle_request(&request)
        });
    if let Err(error) = &started {
        tracing::error!(%error, "the control server is not serving");
    }
    launch_trace::mark(Stage::Socket, &format!("bound={}", started.is_ok()));
    #[cfg(target_os = "macos")]
    if started.is_ok() {
        shell.serving.replace(Some(crate::macos::ServingActivity::begin()));
    }
    started.is_ok()
}

/// The frontend's app-wide parts: gpui-kit, the key monitor, the embedded fonts, the keyboard-layout lock.
fn init_frontend(poster: &Poster, cx: &mut App) {
    #[cfg(target_os = "macos")]
    crate::app_menu::macos::init(poster, cx);
    gpui_kit::init(cx);
    crate::keymap_dispatch::init(cx);
    crate::terminal::register_embedded_fonts(cx.text_system());
    crate::input_source::init(poster.clone(), cx);
}

/// The core over the state the last run left, with what it reaches the host through: the theme paths and the settings'
/// ghostty config (written before the config loads, so the first terminal has the theme), the launch hosts, the HUD's
/// painter and the cell a HUD over a session no terminal draws yet is sized with.
fn launch_core(identity: AppIdentity, resources: Option<&Path>, poster: &Poster, socket: String, cx: &App) -> Core {
    // the live launch's inputs, the shell ghostty `command` names among them, captured once: the claims, the restore
    // decision and the wrap all read this capture, which no config reload replaces
    let runtime = Runtime::capture(&ProcessEnv);
    let state = load_state(&ProcessEnv);
    ngterm_core::persist::writer::start(&paths::state_dir(&ProcessEnv));
    let mut core = Core::new(
        CoreConfig {
            app: identity,
            capabilities: capabilities(&session_host::claims(&runtime, &ProcessEnv)),
        },
        state,
    );
    core.set_theme_paths(
        session_host::themes_dir(resources),
        Some(session_host::settings_config_path(&ProcessEnv)),
    );
    // the windows draw Settings ▸ Appearance ▸ Window's translucency themselves (`chrome::Translucency`)
    core.set_translucent_host(true);
    core.write_settings_config();
    install_launch_hosts(&mut core, &runtime, poster, socket);
    core.set_hud_body_dir(paths::hud_body_dir(&ProcessEnv));
    core.set_activity_source(crate::host_activity::source());
    ngterm_app::held_questions::install(&mut core, &ProcessEnv);
    let host_name = ngterm_core::update_host_name(ngterm_term::pwd::local_hostname());
    ngterm_app::push_relay::install(&mut core, &ProcessEnv, &host_name);
    core.set_cell_estimator(crate::hud::cell_estimator(Arc::clone(cx.text_system())));
    core
}

/// The windows' registry: the config the terminals draw with (on the `dark` side of the desktop's appearance), the
/// host they launch under, what their shells are told (`context`), Ghostty's `resources`.
fn windows(context: PaneContext, resources: Option<PathBuf>, dark: bool, poster: &Poster, launch: &Launch) -> Windows {
    let config = AppConfig::load(&ProcessEnv, resources.as_deref(), dark);
    let opener = ngterm_term::opener::installed(&paths::state_dir(&ProcessEnv), session_host::bin_dir().as_deref());
    let host = Rc::new(RefCell::new(
        session_host::launch_host(&config, resources.clone()).with_opener(opener),
    ));
    let overlay_resources = resources.clone();
    let side = Rc::new(Cell::new(dark));
    let overlay_side = Rc::clone(&side);
    let watermarks = Watermarks {
        state_dir: paths::state_dir(&ProcessEnv),
        config_with: Rc::new(move |overlay: &str| {
            AppConfig::load_with(
                &ProcessEnv,
                overlay_resources.as_deref(),
                overlay_side.get(),
                Some(overlay),
            )
            .terminal()
        }),
    };
    let env = Rc::new(DeckEnv::new(
        context,
        session_host::launcher(Rc::clone(&host)),
        config.terminal(),
        poster.clone(),
        watermarks,
    ));
    Windows::new(
        env,
        launch.app_id.clone(),
        Some(ConfigHost {
            resources,
            host,
            dark: side,
        }),
        Some(launch.activation.clone()),
    )
}

/// Brings the windows in line with the model, then lands what the last task left to the frontend, unless the task
/// changed nothing the windows show ([`AppState::take_unchanged`]).
fn land(shell: &Shell, state: &Entity<AppState>, cx: &mut App) {
    if state.update(cx, |state, _| state.take_unchanged()) {
        return;
    }
    crate::updater::set_automatic(state.read(cx).core.settings().auto_update.unwrap_or(true), cx);
    let resettle = state.update(cx, |state, cx| {
        if state.is_quitting() {
            return false;
        }
        shell.windows.borrow_mut().sync(state, cx)
    });
    // the native menu is AppKit's, built on the main thread: tests (on libtest's threads) keep off it
    #[cfg(all(target_os = "macos", not(test)))]
    crate::app_menu::macos::sync(&state.read(cx).core);
    // the setting as the core holds it now: applied at once when it changed (the launch's load, a Settings edit)
    let settings = state.read(cx).core.settings();
    let (layout, mode) = (
        settings.terminal_input_source.clone(),
        settings.effective_input_source_mode(),
    );
    crate::input_source::set_target(layout, mode, cx);
    if resettle {
        // a dropped replacement closed its pane, or a pane the deck focused cleared its badge: committed by the next
        // settle
        let poster: Poster = Arc::downgrade(&shell.posting);
        post(&poster, AppState::settle);
    }
    if state.read(cx).session_link_pending() && drain_session_link(shell, state, cx) {
        let poster: Poster = Arc::downgrade(&shell.posting);
        post(&poster, AppState::settle);
    }
    let work = state.update(cx, |state, _| state.take_frontend_work());
    for activation in &work.activations {
        let frontmost = shell
            .windows
            .borrow()
            .frontmost(&state.read(cx).core)
            .map(|ui| ui.handle);
        if let Some(handle) = frontmost {
            let raised = handle.update(cx, |view, window, cx| {
                crate::activation::activate(window, cx, activation);
                view.present(window, cx);
            });
            if raised.is_err() {
                tracing::debug!("activation: the window is gone");
            }
        }
    }
    land_alerts(shell, state, &work, cx);
    if let Some(message) = work.quit_prompt.as_deref() {
        land_quit_prompt(shell, state, message, cx);
    }
    if let Some(alert) = &work.live_reset {
        land_live_reset(shell, state, alert, cx);
    }
    land_window_prompts(shell, &work, cx);
    if let Some(host) = work.settings {
        // upstream's picker reads the layouts as it appears
        crate::input_source::reload_layouts(cx);
        let opening = crate::settings::Opening::of(state.read(cx), cx);
        let frontmost = state.read(cx).core.library().active_window_id();
        shell.windows.borrow().present_settings(opening, host, frontmost, cx);
    }
    for url in &work.open_urls {
        cx.open_url(url);
    }
    for path in &work.reveals {
        cx.reveal_path(path);
    }
    let poster: Poster = Arc::downgrade(&shell.posting);
    for (action, close_grace) in work.actions {
        crate::keymap_actions::perform(&poster, action, close_grace, cx);
    }
    if work.quit {
        shut_down(shell, cx);
        cx.quit();
    }
}

/// Lands the status sounds and the banner posts and withdrawals the last tasks queued, and the welcome: the bell and
/// the welcome go to the frontmost window.
fn land_alerts(shell: &Shell, state: &Entity<AppState>, work: &crate::state::FrontendWork, cx: &mut App) {
    if work.sounds.is_empty() && work.banners.is_empty() && !work.welcome {
        return;
    }
    let frontmost = shell
        .windows
        .borrow()
        .frontmost(&state.read(cx).core)
        .map(|ui| ui.handle);
    for name in &work.sounds {
        crate::status_sound::play(name, || {
            if let Some(handle) = frontmost {
                let _ = handle.update(cx, |_, window, cx| crate::status_sound::ring(window, cx));
            }
        });
    }
    crate::notifications::deliver(&shell.banners, &work.banners);
    if work.welcome
        && let Some(handle) = frontmost
        && handle
            .update(cx, |_, window, cx| crate::welcome::present(window, cx))
            .is_err()
    {
        tracing::debug!("welcome: the window is gone");
    }
}

/// Asks over their windows whether to close them (the user's close of a window running sessions) and whether to clear
/// the flagged sessions; a window gone meanwhile asks nothing.
fn land_window_prompts(shell: &Shell, work: &crate::state::FrontendWork, cx: &mut App) {
    let poster: Poster = Arc::downgrade(&shell.posting);
    let handle = |id: uuid::Uuid| shell.windows.borrow().get(id).map(|ui| ui.handle);
    for close in &work.window_closes {
        let asked = handle(close.window).is_some_and(|handle| {
            handle
                .update(cx, |view, window, cx| view.ask_close(close, poster.clone(), window, cx))
                .is_ok()
        });
        if !asked {
            tracing::debug!(window = %close.window, "the window closed before its close confirmation");
        }
    }
    if let Some((id, count)) = work.clear_flags {
        let asked = handle(id).is_some_and(|handle| {
            handle
                .update(cx, |_, window, cx| {
                    crate::window::ask_clear_flags(id, count, poster.clone(), window, cx);
                })
                .is_ok()
        });
        if !asked {
            tracing::debug!(window = %id, "the window closed before Clear Flagged's confirmation");
        }
    }
}

/// Asks over the frontmost window whether to quit (the app menu's Quit); with no window to ask over, quits.
fn land_quit_prompt(shell: &Shell, state: &Entity<AppState>, message: &str, cx: &mut App) {
    let poster: Poster = Arc::downgrade(&shell.posting);
    let frontmost = shell
        .windows
        .borrow()
        .frontmost(&state.read(cx).core)
        .map(|ui| ui.handle);
    let asked = frontmost.is_some_and(|handle| {
        handle
            .update(cx, |_, window, cx| {
                crate::welcome::present_quit(message, poster.clone(), window, cx);
            })
            .is_ok()
    });
    if !asked {
        post(&poster, AppState::request_quit);
    }
}

/// Shows Reset Live Sessions…'s `alert` over the frontmost window (the menu that asked is in one).
fn land_live_reset(shell: &Shell, state: &Entity<AppState>, alert: &crate::live_runtime::ResetAlert, cx: &mut App) {
    let poster: Poster = Arc::downgrade(&shell.posting);
    let frontmost = shell
        .windows
        .borrow()
        .frontmost(&state.read(cx).core)
        .map(|ui| ui.handle);
    let shown = frontmost.is_some_and(|handle| {
        handle
            .update(cx, |_, window, cx| {
                crate::live_runtime::present(alert, poster.clone(), window, cx);
            })
            .is_ok()
    });
    if !shown {
        tracing::info!(?alert, "reset live sessions: no window to ask over");
    }
}

/// Saves, then stops the main loop and the control channel; once. Requests already queued are answered as shutting
/// down. The quit save runs first, while every terminal still lives (upstream's `applicationWillTerminate`).
fn shut_down(shell: &Shell, cx: &mut App) {
    if shell.shut_down.replace(true) {
        return;
    }
    tracing::info!("quit: it starts");
    // a quit past request_quit (GPUI's loop ended on its own) still ends the web worker as a quit
    crate::html_overlay::mark_quitting();
    // the layout the keyboard-layout lock replaced comes back before anything else goes
    crate::input_source::stop(cx);
    crate::settings::phones::close(cx);
    // the open windows' frames, as each window's close saves its own
    let known: Vec<uuid::Uuid> = shell
        .state
        .read(cx)
        .core
        .library()
        .windows()
        .iter()
        .map(|info| info.id)
        .collect();
    shell.windows.borrow_mut().save_frames(&known, cx);
    let live_reset = shell.state.update(cx, |state, _| {
        state.save_on_quit();
        tracing::info!("quit: the state is saved");
        // a confirmed live sessions reset is armed for the next launch, which this app then opens itself; without the
        // relauncher nothing reopens it, so the reset is not armed (upstream's `armLiveReset`)
        let live_reset = state.core.arm_live_reset_on_quit();
        if live_reset && !crate::live_runtime::spawn_relauncher() {
            state.core.disarm_live_reset();
        }
        live_reset
    });
    crate::updater::on_quit(live_reset, cx);
    shell.main_loop.close();
    tracing::info!("quit: the main loop is closed");
    shell.server.borrow_mut().stop();
    #[cfg(target_os = "macos")]
    shell.serving.replace(None);
    tracing::info!("quit: the control server is stopped");
    shell.windows.borrow().teardown_all(cx);
    // the web engine's pages close and its thread idles (or its worker ends, a bounded wait); the process then ends
    // without exit handlers (`main.rs`), which WebKit's static destructors need (they must run on its thread)
    crate::html_overlay::shutdown();
}

/// Tries the pending session link against the windows on screen; whether it selected a row.
fn drain_session_link(shell: &Shell, state: &Entity<AppState>, cx: &mut App) -> bool {
    let windows = shell.windows.borrow();
    state.update(cx, |state, _| {
        state.drain_session_link(&|id| windows.get(id).is_some(), Instant::now())
    })
}

/// Set until the launch has started the app.
pub(crate) static LAUNCHING: AtomicBool = AtomicBool::new(true);

/// Whether the launch still runs: a URL the system opens then came with it (upstream's `AppDelegate.launchFinished`),
/// and a quit cannot reach the main loop (`signals.rs`).
pub(crate) fn is_launching() -> bool {
    LAUNCHING.load(Ordering::Acquire)
}

/// The session link this launch was started with waits for the restored windows; from here a URL the system opens
/// came after the launch.
fn open_launch_link(link: Option<String>, poster: &Poster) {
    if let Some(link) = link {
        post(poster, move |state: &mut AppState| {
            state.session_link_opened(&link, Activation::default(), true, Instant::now());
        });
    }
    LAUNCHING.store(false, Ordering::Release);
}

/// The bus requests become main-loop tasks, in arrival order.
fn forward_bus_requests(requests: async_channel::Receiver<BusRequest>, poster: Poster, cx: &mut App) {
    cx.spawn(async move |_| {
        while let Ok(request) = requests.recv().await {
            match request {
                BusRequest::Activate(activation) => {
                    post(&poster, move |state: &mut AppState| {
                        state.activation_requested(activation);
                    });
                }
                BusRequest::OpenSessionLink { link, activation } => {
                    post(&poster, move |state: &mut AppState| {
                        state.session_link_opened(&link, activation, false, Instant::now());
                    });
                }
            }
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use ngterm_core::paths::MapEnv;

    use super::*;

    #[test]
    fn the_live_capabilities_join_the_profile() {
        assert_eq!(capabilities(&[]), [CAPABILITIES, E2E_FEED, E2E_WEB_ENGINE].concat());
        let live = capabilities(&[session_host::LIVE_ANY_SHELL]);
        assert_eq!(live.last().map(String::as_str), Some(session_host::LIVE_ANY_SHELL));
    }

    #[test]
    fn the_app_binds_the_control_socket_variable_else_the_state_dir() {
        let home = MapEnv::new().with("HOME", "/home/u");
        // the default state dir is the platform's (`paths`' own tests hold each form)
        let default = if cfg!(windows) {
            paths::state_dir(&home).join("ngterm.sock")
        } else {
            PathBuf::from("/home/u/.local/share/ngterm/ngterm.sock")
        };
        assert_eq!(control_socket(&home), default);
        let state = home.clone().with("NGTERM_STATE_DIR", "/tmp/st");
        assert_eq!(control_socket(&state), PathBuf::from("/tmp/st/ngterm.sock"));
        let socket = state.with("NGTERM_CONTROL_SOCKET", "/tmp/c.sock");
        assert_eq!(control_socket(&socket), PathBuf::from("/tmp/c.sock"));
        // ngtermctl's variable is not the app's
        let pane = home.with("NGTERM_SOCKET", "/tmp/other.sock");
        assert_eq!(control_socket(&pane), default);
    }

    #[test]
    fn the_terminal_advertises_the_owned_socket_or_the_unavailable_one() -> Result<(), Box<dyn std::error::Error>> {
        // a short path, so the socket fits a Unix socket address; Windows' is a named pipe
        let base = if cfg!(unix) {
            PathBuf::from("/tmp")
        } else {
            std::env::temp_dir()
        };
        let dir = tempfile::Builder::new().prefix("agt").tempdir_in(base)?;
        let socket = dir.path().join("ngterm.sock");
        let serving = ControlServer::new(&socket);
        let refused = ControlServer::new(&socket);
        assert_eq!(advertised_socket(&serving), socket.to_string_lossy());
        assert_eq!(
            advertised_socket(&refused),
            format!("{}.unavailable", socket.to_string_lossy())
        );
        Ok(())
    }

    #[test]
    fn the_identity_is_this_crates_version() {
        assert_eq!(identity().version, env!("CARGO_PKG_VERSION"));
    }

    /// A shell with a private persisted model, a real GPUI loop, and a launcher that starts no process.
    fn test_shell(dir: &Path, cx: &mut App) -> Shell {
        test_shell_with(dir, Rc::new(|_| Box::new(|_| Err(ngterm_term::PaneError::Closed))), cx)
    }

    /// [`test_shell`] with its terminals launched by `launcher`.
    fn test_shell_with(dir: &Path, launcher: crate::pane::Launcher, cx: &mut App) -> Shell {
        gpui_kit::init(cx);
        cx.set_global(crate::status_glyph::Motion::default());
        let env = MapEnv::new()
            .with("NGTERM_STATE_DIR", dir.as_os_str())
            .with("HOME", "/home/u");
        let main_loop = Arc::new(GpuiMainLoop::new(cx.background_executor().clone()));
        let posting: Arc<dyn MainLoop<AppState>> = main_loop.clone();
        let poster = Arc::downgrade(&posting);
        let core = Core::new(
            CoreConfig {
                app: identity(),
                capabilities: Vec::new(),
            },
            load_state(&env),
        );
        let state = cx.new(|_| AppState::new(core));
        state.update(cx, |state, _| state.attach(poster.clone()));
        let env = Rc::new(DeckEnv::new(
            PaneContext {
                socket: dir.join("control.sock").to_string_lossy().into_owned(),
                program_version: "1.2.3".to_owned(),
            },
            launcher,
            crate::terminal::TerminalConfig::default(),
            poster,
            Watermarks {
                state_dir: dir.to_path_buf(),
                config_with: Rc::new(|_| crate::terminal::TerminalConfig::default()),
            },
        ));
        Shell {
            main_loop,
            posting,
            server: RefCell::new(ControlServer::new(dir.join("control.sock"))),
            #[cfg(target_os = "macos")]
            serving: RefCell::new(None),
            state,
            windows: RefCell::new(Windows::new(env, "com.nickalie.ngterm.test".to_owned(), None, None)),
            banners: crate::notifications::Desktop::new().0,
            shut_down: Cell::new(false),
        }
    }

    fn drain(shell: &Shell, cx: &mut App) {
        while let Ok(task) = shell.main_loop.tasks().try_recv() {
            shell.state.update(cx, |state, _| task(state));
        }
    }

    fn alert_heading(shell: &Shell, cx: &mut App) -> Option<String> {
        let windows = shell.windows.borrow();
        let handle = windows.frontmost(&shell.state.read(cx).core)?.handle;
        handle
            .update(cx, |_, window, cx| {
                crate::modal::front_alert(window.window_handle(), cx).map(|alert| alert.read(cx).spec().heading.clone())
            })
            .ok()
            .flatten()
    }

    /// The pane that has the keyboard in the shown session of `window`, and whether it runs.
    fn pane_with_keyboard(
        window: gpui_kit::WindowHandle<crate::window::WindowView>,
        cx: &mut gpui_kit::TestAppContext,
    ) -> Option<(uuid::Uuid, ngterm_core::model::StatusPane, bool)> {
        window
            .update(cx, |view, window, cx| {
                let deck = view.deck().read(cx);
                let session = deck.shown()?;
                let panes = deck.page(session)?.panes();
                let pane = panes.iter().find(|pane| pane.focus_handle(cx).is_focused(window))?;
                Some((session, pane.spec.pane, pane.shared().is_realized()))
            })
            .unwrap()
    }

    /// The app with its loop, its window on a session with a split, and that window's other session, all of it run by
    /// `launcher`.
    fn split_app(
        dir: &Path,
        launcher: crate::pane::Launcher,
        cx: &mut App,
    ) -> (gpui_kit::WindowHandle<crate::window::WindowView>, uuid::Uuid, Rc<Shell>) {
        use ngterm_proto::{Args, Command, command::SessionCmd};

        let shell = Rc::new(test_shell_with(dir, launcher, cx));
        crate::keymap_dispatch::init(cx);
        let other = shell.state.update(cx, |state, _| {
            state.core.set_keymap_os(ngterm_core::keymap::KeymapOs::Linux);
            let split = Request {
                cmd: Command::Session(SessionCmd::Split),
                target: None,
                args: Some(Args::default()),
            };
            assert!(state.core.dispatch(&split).ok);
            let window = state.core.library().active_window_id().unwrap();
            let store = state.core.library_mut().store_mut(window).unwrap();
            let (workspace, active) = (store.workspaces()[0].id(), store.active_session().unwrap().id());
            let other = store.add_session(workspace, ngterm_core::model::NewSession::at_cwd("/other"));
            store.select_session(Some(active));
            other.unwrap()
        });
        let landing = Rc::clone(&shell);
        main_loop::drive(
            shell.main_loop.tasks(),
            shell.state.clone(),
            move |state, cx| land(&landing, state, cx),
            cx,
        )
        .detach();
        land(&shell, &shell.state, cx);
        let windows = shell.windows.borrow();
        let window = windows.frontmost(&shell.state.read(cx).core).unwrap().handle;
        drop(windows);
        (window, other, shell)
    }

    /// A click whose press and release come with no turn of the loop between or after them.
    fn click_at_once(
        window: gpui_kit::AnyWindowHandle,
        position: gpui_kit::Point<gpui_kit::Pixels>,
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::{MouseDownEvent, MouseUpEvent, PlatformInput};

        let (button, click_count) = (gpui_kit::MouseButton::Left, 1);
        let down = PlatformInput::MouseDown(MouseDownEvent {
            button,
            position,
            click_count,
            ..MouseDownEvent::default()
        });
        let up = PlatformInput::MouseUp(MouseUpEvent {
            button,
            position,
            click_count,
            ..MouseUpEvent::default()
        });
        for event in [down, up] {
            window
                .update(cx, |_, window, cx| window.dispatch_event(event, cx))
                .unwrap();
        }
    }

    /// The next key can come in the same pass of the system's queue, so nothing parks between the input and the check.
    #[gpui_kit::test]
    fn an_input_that_moves_the_focus_gives_the_keyboard_before_the_next_key(cx: &mut gpui_kit::TestAppContext) {
        use ngterm_core::model::StatusPane;

        cx.executor().allow_parking();
        let _end = crate::terminal::QuitAtEnd(cx.clone());
        let dir = tempfile::tempdir().unwrap();
        let launcher: crate::pane::Launcher = Rc::new(|_| {
            let command = crate::pane::tests::idle_command();
            Box::new(move |config| ngterm_term::Pane::spawn(&command, &config))
        });
        let (window, other, _shell) = cx.update(|cx| split_app(dir.path(), launcher, cx));
        let any = gpui_kit::AnyWindowHandle::from(window);
        let mut drawn = gpui_kit::VisualTestContext::from_window(any, cx);
        drawn.update(|window, _| window.activate_window());
        // `goto_split` is a binding of a terminal that runs
        let mut until_it_runs = |cx: &mut gpui_kit::TestAppContext| {
            let deadline = Instant::now() + std::time::Duration::from_secs(20);
            while pane_with_keyboard(window, cx).is_none_or(|(_, _, runs)| !runs) {
                assert!(Instant::now() < deadline, "the pane did not start");
                crate::terminal::run_frame(&mut drawn);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        let held = |cx: &mut gpui_kit::TestAppContext| pane_with_keyboard(window, cx).map(|(_, pane, _)| pane);
        until_it_runs(cx);
        assert_eq!(held(cx), Some(StatusPane::Right));
        for (keys, pane) in [
            ("ctrl-shift-left", StatusPane::Left),
            ("ctrl-shift-right", StatusPane::Right),
            ("ctrl-alt-left", StatusPane::Left),
        ] {
            let keystroke = gpui_kit::Keystroke::parse(keys).unwrap();
            let pressed = keystroke.clone();
            any.update(cx, |_, window, cx| window.dispatch_keystroke(pressed, cx))
                .unwrap();
            assert_eq!(held(cx), Some(pane), "{keys}");
            let up = gpui_kit::PlatformInput::KeyUp(gpui_kit::KeyUpEvent { keystroke });
            any.update(cx, |_, window, cx| window.dispatch_event(up, cx)).unwrap();
            until_it_runs(cx);
        }

        let row = drawn.debug_bounds("row:other").expect("the row is laid out").center();
        click_at_once(any, row, cx);
        let (session, pane, _) = pane_with_keyboard(window, cx).expect("a pane has the keyboard");
        assert_eq!((session, pane), (other, StatusPane::Left), "the click on a row");
    }

    /// As [`an_input_that_moves_the_focus_gives_the_keyboard_before_the_next_key`], for the two ends of a search.
    #[gpui_kit::test]
    fn the_keys_that_open_and_close_the_find_bar_move_the_keyboard_before_the_next_key(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.executor().allow_parking();
        let _end = crate::terminal::QuitAtEnd(cx.clone());
        let dir = tempfile::tempdir().unwrap();
        let launcher: crate::pane::Launcher = Rc::new(|_| {
            let command = crate::pane::tests::idle_command();
            Box::new(move |config| ngterm_term::Pane::spawn(&command, &config))
        });
        let (window, _, _shell) = cx.update(|cx| split_app(dir.path(), launcher, cx));
        let any = gpui_kit::AnyWindowHandle::from(window);
        let mut drawn = gpui_kit::VisualTestContext::from_window(any, cx);
        drawn.update(|window, _| window.activate_window());
        let deadline = Instant::now() + std::time::Duration::from_secs(20);
        while pane_with_keyboard(window, cx).is_none_or(|(_, _, runs)| !runs) {
            assert!(Instant::now() < deadline, "the pane did not start");
            crate::terminal::run_frame(&mut drawn);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let pane = pane_with_keyboard(window, cx);
        for find in ["ctrl-shift-f", "escape"] {
            for key in ["ctrl-shift-f", "f", "o", "o"] {
                let keystroke = gpui_kit::Keystroke::parse(key).unwrap();
                any.update(cx, |_, window, cx| window.dispatch_keystroke(keystroke, cx))
                    .unwrap();
            }
            let text = window.update(cx, |view, _, cx| view.search_bar().read(cx).field().read(cx).value());
            assert_eq!(text.unwrap(), "foo", "the field gets the keys after Find");
            let keystroke = gpui_kit::Keystroke::parse(find).unwrap();
            any.update(cx, |_, window, cx| window.dispatch_keystroke(keystroke, cx))
                .unwrap();
            assert_eq!(pane_with_keyboard(window, cx), pane, "{find} in the field");
            crate::terminal::run_frame(&mut drawn);
        }
    }

    /// As [`the_keys_that_open_and_close_the_find_bar_move_the_keyboard_before_the_next_key`], before the program starts.
    #[gpui_kit::test]
    fn find_takes_and_gives_back_the_keyboard_of_a_pane_that_did_not_start(cx: &mut gpui_kit::TestAppContext) {
        cx.executor().allow_parking();
        let _end = crate::terminal::QuitAtEnd(cx.clone());
        let dir = tempfile::tempdir().unwrap();
        let launcher: crate::pane::Launcher = Rc::new(|_| Box::new(|_| Err(ngterm_term::PaneError::Closed)));
        let (window, ..) = cx.update(|cx| split_app(dir.path(), launcher, cx));
        let any = gpui_kit::AnyWindowHandle::from(window);
        any.update(cx, |_, window, _| window.activate_window()).unwrap();
        let press = |cx: &mut gpui_kit::TestAppContext, key: &'static str| {
            let keystroke = gpui_kit::Keystroke::parse(key).unwrap();
            any.update(cx, |_, window, cx| window.dispatch_keystroke(keystroke, cx))
                .unwrap();
        };
        // New Session and the keys after it come with no frame between them
        press(cx, "ctrl-shift-t");
        let pane = pane_with_keyboard(window, cx);
        assert!(pane.is_some_and(|(_, _, runs)| !runs), "{pane:?}");
        for key in ["ctrl-shift-f", "f", "o", "o"] {
            press(cx, key);
        }
        let text = window.update(cx, |view, _, cx| view.search_bar().read(cx).field().read(cx).value());
        assert_eq!(text.unwrap(), "foo", "the field gets the keys after Find");
        press(cx, "escape");
        assert_eq!(pane_with_keyboard(window, cx), pane, "Escape in the field");
    }

    /// As [`an_input_that_moves_the_focus_gives_the_keyboard_before_the_next_key`], for keys that a part of the app has.
    #[gpui_kit::test]
    fn a_key_of_the_app_that_shows_a_session_gives_it_the_keyboard_before_the_next_key(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.executor().allow_parking();
        let _end = crate::terminal::QuitAtEnd(cx.clone());
        let dir = tempfile::tempdir().unwrap();
        let launcher: crate::pane::Launcher = Rc::new(|_| Box::new(|_| Err(ngterm_term::PaneError::Closed)));
        let (window, other, _shell) = cx.update(|cx| split_app(dir.path(), launcher, cx));
        let any = gpui_kit::AnyWindowHandle::from(window);
        let mut drawn = gpui_kit::VisualTestContext::from_window(any, cx);
        drawn.update(|window, _| window.activate_window());
        crate::terminal::run_frame(&mut drawn);
        let held = |cx: &mut gpui_kit::TestAppContext| pane_with_keyboard(window, cx).map(|(session, ..)| session);
        let press = |cx: &mut gpui_kit::TestAppContext, keys: &'static str| {
            let keystroke = gpui_kit::Keystroke::parse(keys).unwrap();
            let pressed = keystroke.clone();
            any.update(cx, |_, window, cx| window.dispatch_keystroke(pressed, cx))
                .unwrap();
            let up = gpui_kit::PlatformInput::KeyUp(gpui_kit::KeyUpEvent { keystroke });
            any.update(cx, |_, window, cx| window.dispatch_event(up, cx)).unwrap();
        };
        let first = held(cx).expect("a pane has the keyboard");
        assert_ne!(first, other);

        let modifiers = |cx: &mut gpui_kit::TestAppContext, modifiers| {
            let event = gpui_kit::PlatformInput::ModifiersChanged(gpui_kit::ModifiersChangedEvent {
                modifiers,
                ..gpui_kit::ModifiersChangedEvent::default()
            });
            any.update(cx, |_, window, cx| window.dispatch_event(event, cx))
                .unwrap();
        };
        modifiers(cx, gpui_kit::Modifiers::control());
        press(cx, "ctrl-tab");
        modifiers(cx, gpui_kit::Modifiers::default());
        assert_eq!(held(cx), Some(other), "the release of Control");

        crate::terminal::run_frame(&mut drawn);
        press(cx, "ctrl-p");
        crate::terminal::run_frame(&mut drawn);
        assert_eq!(held(cx), None, "the palette has the keyboard");
        press(cx, "down");
        press(cx, "enter");
        assert_eq!(held(cx), Some(first), "Return in the palette");

        crate::terminal::run_frame(&mut drawn);
        let button = drawn
            .debug_bounds("add-session")
            .expect("the button is laid out")
            .center();
        drawn.simulate_click(button, gpui_kit::Modifiers::default());
        crate::terminal::run_frame(&mut drawn);
        assert_eq!(held(cx), None, "the menu has the keyboard");
        press(cx, "down");
        press(cx, "enter");
        let fresh = held(cx).expect("Return in the menu");
        assert!(![first, other].contains(&fresh), "New Session");
    }

    #[gpui_kit::test]
    fn the_key_that_closes_a_held_overlay_gives_the_pane_the_keyboard_before_the_next_key(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        input_closes_a_held_overlay(cx, |_, window, cx| {
            window.dispatch_keystroke(gpui_kit::Keystroke::parse("q").unwrap(), cx);
        });
    }

    #[gpui_kit::test]
    fn the_composed_text_that_closes_a_held_overlay_gives_the_pane_the_keyboard_before_the_next_key(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        input_closes_a_held_overlay(cx, |view, window, cx| {
            view.update(cx, |view, cx| {
                gpui_kit::EntityInputHandler::replace_text_in_range(view, None, "q", window, cx);
            });
        });
    }

    /// As [`an_input_that_moves_the_focus_gives_the_keyboard_before_the_next_key`], for `input` on a held exit.
    fn input_closes_a_held_overlay(
        cx: &mut gpui_kit::TestAppContext,
        input: impl FnOnce(&Entity<crate::terminal::TerminalView>, &mut gpui_kit::Window, &mut App),
    ) {
        use ngterm_proto::{Args, Command, command::SessionCmd};

        cx.executor().allow_parking();
        let _end = crate::terminal::QuitAtEnd(cx.clone());
        let dir = tempfile::tempdir().unwrap();
        let launcher: crate::pane::Launcher = Rc::new(|_| {
            let command = crate::pane::tests::idle_command();
            Box::new(move |config| ngterm_term::Pane::spawn(&command, &config))
        });
        let (window, _, shell) = cx.update(|cx| split_app(dir.path(), launcher, cx));
        let any = gpui_kit::AnyWindowHandle::from(window);
        let mut drawn = gpui_kit::VisualTestContext::from_window(any, cx);
        drawn.update(|window, _| window.activate_window());
        crate::terminal::run_frame(&mut drawn);
        let under = pane_with_keyboard(window, cx).map(|(session, pane, _)| (session, pane));
        assert!(under.is_some());

        let open = Request {
            cmd: Command::Session(SessionCmd::OverlayOpen),
            target: None,
            args: Some(Args {
                command: Some("idle".to_owned()),
                ..Args::default()
            }),
        };
        let opened = shell.main_loop.post(Box::new(move |state: &mut AppState| {
            assert!(state.core.dispatch(&open).ok);
            state.settle();
        }));
        assert!(opened.is_ok());
        let program = |cx: &mut gpui_kit::TestAppContext| {
            let find =
                |view: &mut crate::window::WindowView, _: &mut gpui_kit::Window, cx: &mut gpui_kit::Context<_>| {
                    let deck = view.deck().read(cx);
                    let page = deck.page(deck.shown()?)?;
                    let program = page.overlays().program()?;
                    Some((program.terminal().clone(), program.view().clone()))
                };
            window.update(cx, find).unwrap()
        };
        let deadline = Instant::now() + std::time::Duration::from_secs(20);
        let (program, view) = loop {
            crate::terminal::run_frame(&mut drawn);
            let started =
                program(cx).filter(|(program, _)| program.read_with(cx, |program, _| program.shared().is_realized()));
            if let Some(started) = started {
                break started;
            }
            assert!(Instant::now() < deadline, "the program did not start");
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        program.update(cx, |_, cx| {
            cx.emit(crate::terminal::TerminalEvent::Pane(ngterm_term::PaneEvent::Exited(
                ngterm_term::ExitStatus {
                    code: 0,
                    unknown: false,
                    signal: None,
                    held: true,
                },
            )));
        });
        crate::terminal::run_frame(&mut drawn);
        assert_eq!(pane_with_keyboard(window, cx), None, "the overlay has the keyboard");
        any.update(cx, |_, window, cx| input(&view, window, cx)).unwrap();
        assert_eq!(
            pane_with_keyboard(window, cx).map(|(session, pane, _)| (session, pane)),
            under
        );
    }

    /// A field sends each edit in a task, and a task of an earlier edit must not take a later one back.
    #[gpui_kit::test]
    fn quick_edits_of_a_field_all_stay(cx: &mut gpui_kit::TestAppContext) {
        cx.executor().allow_parking();
        let _end = crate::terminal::QuitAtEnd(cx.clone());
        let dir = tempfile::tempdir().unwrap();
        let launcher: crate::pane::Launcher = Rc::new(|_| Box::new(|_| Err(ngterm_term::PaneError::Closed)));
        let (window, ..) = cx.update(|cx| split_app(dir.path(), launcher, cx));
        let mut drawn = gpui_kit::VisualTestContext::from_window(window.into(), cx);
        drawn.update(|window, _| window.activate_window());
        crate::terminal::run_frame(&mut drawn);
        window
            .update(cx, |view, window, cx| {
                let field = view.search_field().clone();
                field.update(cx, |field, cx| field.focus(window, cx));
            })
            .unwrap();
        crate::terminal::run_frame(&mut drawn);
        for key in ["a", "b", "c", "d", "backspace", "backspace", "backspace", "e"] {
            let keystroke = gpui_kit::Keystroke::parse(key).unwrap();
            let pressed = keystroke.clone();
            drawn.update(|window, cx| window.dispatch_keystroke(pressed, cx));
            let up = gpui_kit::PlatformInput::KeyUp(gpui_kit::KeyUpEvent { keystroke });
            drawn.update(|window, cx| window.dispatch_event(up, cx));
        }
        crate::terminal::run_frame(&mut drawn);
        let text = window
            .update(cx, |view, _, cx| view.search_field().read(cx).text(cx))
            .unwrap();
        assert_eq!(text, "ae");
    }

    fn answer(shell: &Shell, label: &str, cx: &mut App) {
        let handle = shell
            .windows
            .borrow()
            .frontmost(&shell.state.read(cx).core)
            .unwrap()
            .handle;
        assert!(
            handle
                .update(cx, |_, window, cx| crate::modal::answer_front_alert(window, label, cx))
                .unwrap()
        );
        drain(shell, cx);
    }

    #[gpui_kit::test]
    fn frontend_prompts_are_landed_over_their_window_and_can_be_cancelled(cx: &mut gpui_kit::TestAppContext) {
        let dir = tempfile::Builder::new()
            .prefix("ngt")
            .tempdir_in(std::env::temp_dir())
            .unwrap();
        let shell = cx.update(|cx| test_shell(dir.path(), cx));
        cx.update(|cx| land(&shell, &shell.state, cx));
        cx.run_until_parked();
        let window = cx.update(|cx| shell.state.read(cx).core.library().active_window_id().unwrap());
        cx.update(|cx| {
            shell.state.update(cx, |state, _| state.close_requested(window));
            land(&shell, &shell.state, cx);
            assert_eq!(alert_heading(&shell, cx).as_deref(), Some("Close “window 1”?"));
            answer(&shell, "Cancel", cx);
            assert!(shell.state.read(cx).core.library().is_open(window));
            shell
                .state
                .update(cx, |state, _| state.ask_quit("Keep the running session?".to_owned()));
            land(&shell, &shell.state, cx);
            assert_eq!(alert_heading(&shell, cx).as_deref(), Some("Quit Ngterm?"));
            answer(&shell, "Cancel", cx);
            assert!(!shell.state.update(cx, |state, _| state.take_frontend_work()).quit);
        });
        cx.update(|cx| {
            shell.state.update(cx, |state, _| {
                state.ask_live_reset(crate::live_runtime::ResetAlert::Refused(
                    ngterm_core::ResetRefusal::NotLive,
                ));
            });
            land(&shell, &shell.state, cx);
            assert_eq!(alert_heading(&shell, cx).as_deref(), Some("Reset Live Sessions"));
            answer(&shell, "OK", cx);
            assert!(!shell.state.read(cx).is_quitting());
            shut_down(&shell, cx);
        });
    }

    #[gpui_kit::test]
    fn the_quit_removes_a_pairing_code_that_is_still_valid(cx: &mut gpui_kit::TestAppContext) {
        let dir = tempfile::Builder::new()
            .prefix("ngt")
            .tempdir_in(std::env::temp_dir())
            .unwrap();
        let shell = cx.update(|cx| test_shell(dir.path(), cx));
        let host = crate::settings::phones::tests::Host::new();
        cx.update(|cx| host.install(cx));
        host.issue();
        assert_eq!(host.codes().len(), 1);
        cx.update(|cx| shut_down(&shell, cx));
        assert!(host.codes().is_empty());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_app_is_in_its_launch_until_the_end_of_it() {
        let status = crate::signals::tests::run_child("app::tests::launch_child");
        assert!(status.success(), "{status:?}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "run by the_app_is_in_its_launch_until_the_end_of_it"]
    fn launch_child() {
        if !crate::signals::tests::is_child("app::tests::launch_child") {
            return;
        }
        assert!(is_launching());
        open_launch_link(None, &crate::state::detached_poster());
        assert!(!is_launching());
    }

    #[cfg(all(feature = "html", target_os = "linux"))]
    #[test]
    fn a_shut_down_past_the_quit_request_marks_the_quit_for_the_web_worker() {
        let status = crate::signals::tests::run_child("app::tests::shut_down_mark_child");
        assert!(status.success(), "{status:?}");
    }

    #[cfg(all(feature = "html", target_os = "linux"))]
    #[gpui_kit::test]
    #[ignore = "run by a_shut_down_past_the_quit_request_marks_the_quit_for_the_web_worker"]
    fn shut_down_mark_child(cx: &mut gpui_kit::TestAppContext) {
        if !crate::signals::tests::is_child("app::tests::shut_down_mark_child") {
            return;
        }
        let dir = tempfile::Builder::new()
            .prefix("ngt")
            .tempdir_in(std::env::temp_dir())
            .unwrap();
        let shell = cx.update(|cx| test_shell(dir.path(), cx));
        assert!(!ngterm_wpe_client::worker::app_is_quitting());
        cx.update(|cx| shut_down(&shell, cx));
        assert!(ngterm_wpe_client::worker::app_is_quitting());
    }

    #[gpui_kit::test]
    fn clearing_flags_confirms_then_changes_the_model_and_settings_land_in_the_window(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let dir = tempfile::Builder::new()
            .prefix("ngt")
            .tempdir_in(std::env::temp_dir())
            .unwrap();
        let shell = cx.update(|cx| test_shell(dir.path(), cx));
        cx.update(|cx| land(&shell, &shell.state, cx));
        cx.run_until_parked();
        cx.update(|cx| {
            let window = shell.state.read(cx).core.library().active_window_id().unwrap();
            shell.state.update(cx, |state, _| {
                let store = state.core.library_mut().store_mut(window).unwrap();
                let session = store.active_session().unwrap().id();
                store.set_flag(true, session);
                state.clear_flags_requested(window);
            });
            land(&shell, &shell.state, cx);
            assert_eq!(alert_heading(&shell, cx).as_deref(), Some("Clear flagged sessions?"));
            assert_eq!(
                shell
                    .state
                    .read(cx)
                    .core
                    .library()
                    .store(window)
                    .unwrap()
                    .flagged_sessions()
                    .len(),
                1
            );
            answer(&shell, "Clear", cx);
            assert!(
                shell
                    .state
                    .read(cx)
                    .core
                    .library()
                    .store(window)
                    .unwrap()
                    .flagged_sessions()
                    .is_empty()
            );
            shell.state.update(cx, |state, _| state.open_settings(window));
            land(&shell, &shell.state, cx);
            assert_eq!(shell.windows.borrow().settings_host(cx), Some(window));
            shut_down(&shell, cx);
            assert!(shell.state.read(cx).is_quitting());
            assert!(shell.main_loop.post(Box::new(|_| {})).is_err());
            shut_down(&shell, cx);
        });
    }

    /// Upstream's `testTheNapActivityIsHeldExactlyWhileTheSocketIsBound` and `testARefusedServerHoldsNoNapActivity`:
    /// the server serves, one another instance refused does not, and on macOS only the serving one keeps App Nap off,
    /// until its quit.
    #[gpui_kit::test]
    fn only_a_bound_control_socket_holds_the_serving_activity(cx: &mut gpui_kit::TestAppContext) {
        let dir = tempfile::Builder::new()
            .prefix("ngt")
            .tempdir_in(std::env::temp_dir())
            .unwrap();
        let shell = cx.update(|cx| test_shell(dir.path(), cx));
        let refused = cx.update(|cx| test_shell(dir.path(), cx));
        cx.update(|cx| {
            assert!(start_serving(&shell));
            assert!(!start_serving(&refused));
            #[cfg(target_os = "macos")]
            {
                assert!(shell.serving.borrow().is_some(), "a bound socket keeps App Nap off");
                assert!(
                    refused.serving.borrow().is_none(),
                    "an instance serving nothing may nap"
                );
            }
            shut_down(&shell, cx);
            #[cfg(target_os = "macos")]
            assert!(shell.serving.borrow().is_none(), "the quit releases it");
            shut_down(&refused, cx);
        });
    }

    #[gpui_kit::test]
    fn prompts_for_gone_windows_are_dropped_and_leave_the_live_window_alone(cx: &mut gpui_kit::TestAppContext) {
        let dir = tempfile::Builder::new()
            .prefix("ngt")
            .tempdir_in(std::env::temp_dir())
            .unwrap();
        let shell = cx.update(|cx| test_shell(dir.path(), cx));
        cx.update(|cx| land(&shell, &shell.state, cx));
        cx.run_until_parked();
        cx.update(|cx| {
            let live = shell.state.read(cx).core.library().active_window_id().unwrap();
            let gone = uuid::Uuid::new_v4();
            let prompts = |id: uuid::Uuid| crate::state::FrontendWork {
                window_closes: vec![crate::state::WindowClose {
                    window: id,
                    name: "gone".to_owned(),
                    sessions: 1,
                    mode: ngterm_core::persist::RestoreMode::None,
                }],
                clear_flags: Some((id, 1)),
                ..crate::state::FrontendWork::default()
            };
            land_window_prompts(&shell, &prompts(gone), cx);
            assert_eq!(alert_heading(&shell, cx), None, "no prompt lands over the live window");
            land_window_prompts(&shell, &prompts(live), cx);
            assert!(alert_heading(&shell, cx).is_some(), "while its own prompts do");
            shut_down(&shell, cx);
        });
    }

    #[gpui_kit::test]
    fn a_followers_poll_lands_no_window_and_a_command_does(cx: &mut gpui_kit::TestAppContext) {
        let dir = tempfile::Builder::new()
            .prefix("ngt")
            .tempdir_in(std::env::temp_dir())
            .unwrap();
        let shell = cx.update(|cx| test_shell(dir.path(), cx));
        cx.update(|cx| {
            for cmd in [
                ngterm_proto::Command::Events(ngterm_proto::command::EventsCmd::Read),
                ngterm_proto::Command::Msg(ngterm_proto::command::MsgCmd::Read),
                ngterm_proto::Command::Tree,
            ] {
                shell.state.update(cx, |state, _| {
                    drop(state.handle_request(&ngterm_proto::Request::new(cmd)));
                });
                land(&shell, &shell.state, cx);
                assert_eq!(shell.windows.borrow().iter().count(), 0, "{cmd:?}");
            }
            shell.state.update(cx, |state, _| {
                let list = ngterm_proto::Command::Window(ngterm_proto::command::WindowCmd::List);
                drop(state.handle_request(&ngterm_proto::Request::new(list)));
            });
            land(&shell, &shell.state, cx);
            assert_eq!(shell.windows.borrow().iter().count(), 1);
            shut_down(&shell, cx);
        });
    }

    #[gpui_kit::test]
    fn a_reset_or_quit_without_a_window_proceeds(cx: &mut gpui_kit::TestAppContext) {
        let dir = tempfile::Builder::new()
            .prefix("ngt")
            .tempdir_in(std::env::temp_dir())
            .unwrap();
        let shell = cx.update(|cx| test_shell(dir.path(), cx));
        cx.update(|cx| {
            land_live_reset(
                &shell,
                &shell.state,
                &crate::live_runtime::ResetAlert::Refused(ngterm_core::ResetRefusal::NotLive),
                cx,
            );
            assert!(cx.windows().is_empty());
            land_quit_prompt(&shell, &shell.state, "Quit?", cx);
            drain(&shell, cx);
            assert!(shell.state.update(cx, |state, _| state.take_frontend_work()).quit);
            shut_down(&shell, cx);
        });
    }

    #[gpui_kit::test]
    fn bus_activations_keep_their_order_and_process_completions_settle_the_model(cx: &mut gpui_kit::TestAppContext) {
        let dir = tempfile::Builder::new()
            .prefix("ngt")
            .tempdir_in(std::env::temp_dir())
            .unwrap();
        let shell = cx.update(|cx| test_shell(dir.path(), cx));
        let (sender, receiver) = async_channel::unbounded();
        let activations: Vec<_> = ["first", "second"]
            .into_iter()
            .map(|token| Activation {
                token: Some(token.to_owned()),
                ..Activation::default()
            })
            .collect();
        for activation in &activations {
            sender.try_send(BusRequest::Activate(activation.clone())).unwrap();
        }
        drop(sender);
        cx.update(|cx| forward_bus_requests(receiver, Arc::downgrade(&shell.posting), cx));
        cx.run_until_parked();
        cx.update(|cx| {
            drain(&shell, cx);
            assert_eq!(
                shell
                    .state
                    .update(cx, |state, _| state.take_frontend_work())
                    .activations,
                activations
            );
            let host = process_host(&Arc::downgrade(&shell.posting), "private.sock".to_owned());
            assert_eq!(host.socket, "private.sock");
            (host.poster)(Box::new(|core| {
                core.update_settings(|settings| settings.welcome_shown = Some(true));
            }));
            drain(&shell, cx);
            assert_eq!(shell.state.read(cx).core.settings().welcome_shown, Some(true));
            shut_down(&shell, cx);
        });
    }

    #[gpui_kit::test]
    fn alerts_and_links_reach_the_frontend_and_a_queued_action_reaches_its_window(cx: &mut gpui_kit::TestAppContext) {
        let dir = tempfile::Builder::new()
            .prefix("ngt")
            .tempdir_in(std::env::temp_dir())
            .unwrap();
        let mut shell = cx.update(|cx| test_shell(dir.path(), cx));
        let (banners, queue) = crate::notifications::Desktop::new();
        shell.banners = banners;
        cx.update(|cx| land(&shell, &shell.state, cx));
        cx.run_until_parked();
        cx.update(|cx| {
            let work = crate::state::FrontendWork {
                welcome: true,
                banners: vec![ngterm_core::NotificationEffect::App {
                    identity: "update".to_owned(),
                    title: "Ready".to_owned(),
                    body: "Downloaded".to_owned(),
                }],
                ..crate::state::FrontendWork::default()
            };
            land_alerts(&shell, &shell.state, &work, cx);
            assert_eq!(
                queue.try_recv().unwrap(),
                crate::notifications::Banner::Send {
                    identity: "update".to_owned(),
                    title: "Ready".to_owned(),
                    body: "Downloaded".to_owned()
                }
            );
            assert_eq!(alert_heading(&shell, cx).as_deref(), Some(FirstRunWelcome::TITLE));
            answer(&shell, "Later", cx);
            let id = shell.state.read(cx).core.library().active_window_id().unwrap();
            shell.state.update(cx, |state, _| {
                state.follow_link(
                    "https://example.com/app",
                    ngterm_core::link_policy::ClickOrigin::Quick,
                    ngterm_core::link_policy::ClickIntent::Browser,
                );
                state.frontend_action(ngterm_core::app_actions::FrontendAction::ToggleFullscreen(id));
                state.activation_requested(Activation::default());
            });
            land(&shell, &shell.state, cx);
            assert!(
                shell
                    .windows
                    .borrow()
                    .get(id)
                    .unwrap()
                    .handle
                    .update(cx, |_, window, _| window.is_fullscreen())
                    .unwrap()
            );
            shut_down(&shell, cx);
        });
        assert_eq!(cx.opened_url().as_deref(), Some("https://example.com/app"));
    }
}
