//! `ngterm-headless`: ngterm with no window, for a machine without a display (a server reached over ssh). It runs
//! what the GPUI frontend runs minus the drawing: the core over the state directory, its control socket (so
//! `ngtermctl` and the agents' hooks work as against the app), the live-session server, and a terminal per session
//! pane that nobody draws ([`panes`]). Another machine's ngterm attaches its sessions through File ▸ Attach Remote,
//! exactly as it attaches a desktop instance's: `ngtermctl live tree` over ssh lists them, each pane an ssh into its
//! live session, the presentation (status, layout, HUD, notifications) streamed over `ngtermctl live present`, and
//! asks, program overlays and pages shown on the viewer.
//! Pages and asks always use the presenter, including a new split whose terminal still leads on this headless origin,
//! and a page companion is created without web views and handed to the machine presenting its parent. A page waits,
//! parked, while no viewer presents its session and goes to the next one that attaches, and the pages open here persist
//! like the app's, so a restart of this server keeps them too (an extension beyond upstream, whose pages end with their
//! viewer).
//!
//! - Live sessions always: every launch runs in restore mode `live` whatever the settings hold, which keep the user's
//!   own mode for an app on the same state dir ([`Core::force_restore_mode`]), and refuses to start when the live
//!   probe rejects this host (no `ngterm-session` beside the binary, an unsupported login shell), since without
//!   daemons there is nothing to attach.
//! - Every session's panes run, not only a shown one's (there is none): a session is attachable once every pane of it
//!   has a running daemon.
//! - The agent skill and status hooks are installed, or updated to this build's bundle, at each start of a staged build
//!   (a relaunch included, which may be an upgraded binary) before this library runs (the binary's `set_up_agents`),
//!   since a server has no Help menu to run them from.
//! - It answers as upstream's agterm-server: `version` and `live tree` report `headless`, and a command that drives a
//!   window, a `--wait`, and a GUI ask or a pick with no session to bind it to are refused by name.
//! - It serves its catalog to remote windows ([`ngterm_core::catalog`]): `catalog.subscribe` streams it, and a
//!   structural command sent with an operation id answers a receipt. The catalog's id is the state directory's, and a
//!   start refuses an id file that holds no UUID.
//! - One instance per state directory, as the app: the state lock refuses a second one, and an app instance on the
//!   same state directory too.
//! - It can view as well: `ngtermctl live attach` on it attaches another machine's session as a row of its own, its
//!   presentation bridged as the GPUI frontend bridges it (no presenter draws an ask or an overlay here, though).
//! - The quit (SIGTERM, SIGINT, SIGHUP; the console's Ctrl events on Windows) saves the state and detaches every
//!   terminal; the sessions live on with the session server, and the next start attaches them again. A confirmed
//!   Live sessions reset quits and starts again ([`relaunch`]), the new instance resetting before it attaches.
//!
//! Module map: [`main_loop`] (the loop of a process with no toolkit), [`state`] (the requests, the viewers' streams,
//! the timers), [`panes`] (the terminals), [`signals`], [`relaunch`].

pub mod main_loop;
pub mod panes;
pub mod relaunch;
pub mod signals;
pub mod state;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use ngterm_core::ghostty_config::{self, GhosttyConfig};
use ngterm_core::live::build_record::{launch_cutoff, record_handoff};
use ngterm_core::live::support::Inputs;
use ngterm_core::paths::{self, Env, ProcessEnv};
use ngterm_core::persist::{LibraryPersistence, RestoreMode, SettingsStore};
use ngterm_core::restore::autosave::{UI_TEST_SECONDS, autosave_interval};
use ngterm_core::restore::mode::RestoreLaunchDecision;
use ngterm_core::{Core, CoreConfig, CoreState, LiveInstall};
use ngterm_host::MainLoop;
use ngterm_proto::{AppIdentity, ControlLiveEndpoint};
use ngterm_server::ControlServer;
use ngterm_session::client::Client;
use ngterm_session::host::ServerHost;
use ngterm_session::launch::Runtime;
use ngterm_session::server::spawn::{HandoffAttempt, StartOptions};
use ngterm_term::Host;

use crate::main_loop::ThreadMainLoop;
use crate::panes::{DrainPoster, PaneEnvironment, Panes};
use crate::state::{HeadlessState, Poster, post};

/// What a start is given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    /// The grid the terminals start at, columns and rows.
    pub grid: (u16, u16),
    /// `--skip-agent-setup`: the start leaves the agent skill and hooks as they are.
    pub skip_agent_setup: bool,
    /// `--opencode-version`: the `OpenCode` version the agent setup installs for when detection fails.
    pub opencode_version: Option<ngterm_app::integrations::opencode::Version>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            grid: panes::DEFAULT_GRID,
            skip_agent_setup: false,
            opencode_version: None,
        }
    }
}

/// The serving build, projected into `version`, `tree.app` and every shell's `TERM_PROGRAM_VERSION`.
#[must_use]
pub fn identity() -> AppIdentity {
    AppIdentity::from_recorded(env!("CARGO_PKG_VERSION"), option_env!("NGTERM_BUILD_COMMIT"))
}

/// Why a start was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused(pub String);

/// The restore decision of a headless launch over its capture `runtime` (which the wrap reads too, the shell ghostty
/// `command` names among it): `live`, refused with the probe's reason when this host cannot run it.
///
/// # Errors
///
/// The live probe's reason.
pub fn live_decision(runtime: &Runtime, env: &dyn Env) -> Result<RestoreLaunchDecision, Refused> {
    let probe = runtime.live_probe(env);
    let decision = RestoreLaunchDecision::new(RestoreMode::Live, probe.unavailable_reason());
    match decision.live_unavailable_reason.clone() {
        Some(reason) if decision.active != RestoreMode::Live => {
            Err(Refused(format!("live sessions are unavailable here: {reason}")))
        }
        _ => Ok(decision),
    }
}

/// The model as the last run left it. The settings stay as saved: the core runs live by its forced mode and decision
/// ([`launch_core`]), and a settings write (a theme, a font) saves the user's restore mode, not this host's.
fn load_state(env: &dyn Env) -> CoreState {
    let state_dir = paths::state_dir(env);
    let home = paths::home_dir(env).map_or_else(|| "/".to_owned(), |home| home.to_string_lossy().into_owned());
    let settings = SettingsStore::new(&state_dir).load();
    if settings.effective_restore_mode() != RestoreMode::Live {
        tracing::info!(
            configured = settings.effective_restore_mode().wire_name(),
            "this launch runs live: a headless instance serves live sessions"
        );
    }
    let mut persistence = LibraryPersistence::new(&state_dir);
    let library = persistence.bootstrap_with_flagged_layout(&home, settings.effective_flagged_view_layout());
    CoreState {
        library,
        settings,
        persistence: Some(persistence),
    }
}

/// libghostty's resources (themes, shell integration, terminfo) of the staged layout.
fn resources() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok();
    ngterm_term::resolve_resources(&ngterm_term::resource_candidates(exe.as_deref()), Path::exists)
}

/// The directory of this binary, where `ngtermctl` and `ngterm-session` sit.
fn bin_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
}

/// The ghostty config the terminals start with, on the light side (no desktop has an appearance here).
fn terminal_config(env: &dyn Env, resources: Option<&Path>) -> GhosttyConfig {
    let loaded = ghostty_config::load_app_config(env, resources.is_some(), None);
    let themes = resources.map(|dir| dir.join("themes"));
    let finalized = loaded.finalize(false, &ghostty_config::theme_dirs(env, themes.as_deref()));
    for diagnostic in &finalized.diagnostics {
        tracing::warn!(%diagnostic, "ghostty config");
    }
    finalized.config
}

/// The live-session host (the GPUI frontend's `session_host::install`): a server of an older build hands its sessions
/// over to this one first, then the core takes the host, the launch reap runs, and a previous run's scratches end.
fn install_live(core: &mut Core, runtime: &Runtime) {
    let directory = ngterm_core::live::socket_directory(&runtime.state_dir);
    let endpoint = ControlLiveEndpoint {
        peer: None,
        attach_bridge: Some(ngterm_core::attach_bridge::VERSION),
        executable: runtime.executable.to_string_lossy().into_owned(),
        socket_directory: directory.clone(),
    };
    let options = StartOptions::new(&runtime.executable);
    let bundled = options.build.clone();
    if let Some(bundled) = bundled.as_deref()
        && ngterm_core::live::support::is_executable_file(&runtime.executable)
    {
        match Client::new(&directory).update(&options) {
            Ok(None) => {}
            Ok(Some(HandoffAttempt::Committed { from })) => {
                tracing::info!(%from, to = bundled, "live sessions handed over to this build");
                record_handoff(Some(bundled), &runtime.state_dir, SystemTime::now());
            }
            Ok(Some(HandoffAttempt::Failed { from, reason })) => {
                tracing::warn!(%from, to = bundled, %reason, "the live sessions stay with the older build");
            }
            Err(error) => tracing::warn!(%error, "the live session server could not be updated"),
        }
    }
    let outdated_before = launch_cutoff(bundled.as_deref(), &runtime.state_dir, SystemTime::now());
    start_live(
        core,
        LiveInstall {
            host: Arc::new(ServerHost::new(runtime.executable.clone(), directory)),
            endpoint,
            wrap: Inputs {
                executable: runtime.executable.clone(),
                login_shell: runtime.login_shell.clone(),
                command_shell: runtime.command_shell.clone(),
                resources_dir: runtime.resources_dir.clone(),
                own_resources_dir: runtime.own_resources_dir.clone(),
                state_dir: runtime.state_dir.clone(),
                inherited: runtime.inherited.clone(),
                ..Inputs::default()
            },
            state_dir: runtime.state_dir.clone(),
            outdated_before,
        },
    );
}

/// The core takes the live-session host, the launch reap runs, and a previous run's scratches end.
fn start_live(core: &mut Core, install: LiveInstall) {
    core.install_live_sessions(install);
    core.run_live_launch();
    // a scratch never outlives the server that started it: what a previous run left ends here
    let ended = core.end_previous_scratches();
    if !ended.is_empty() {
        tracing::info!(count = ended.len(), "ended the scratches of a previous run");
    }
}

/// The process seam of the hooks and custom commands: each exit comes back as a main-loop task that settles.
fn process_host(poster: &Poster, socket: String) -> ngterm_core::ProcessHost {
    let posting = poster.clone();
    ngterm_core::ProcessHost {
        launcher: Arc::new(ngterm_app::hook_runner::SystemLauncher),
        poster: Arc::new(move |task: ngterm_core::CoreTask| {
            post(&posting, move |state: &mut HeadlessState| {
                task(&mut state.core);
                state.settle();
            });
        }),
        socket,
        cli_dir: bin_dir(),
        path: std::env::var("PATH").ok(),
    }
}

/// How a headless origin reads a page's file before handing the page to the presenting machine: it renders none
/// itself, but a missing, oversized or binary file is refused before anything is reserved there, and a picture travels
/// with its probed size (the GPUI frontend's web views read them the same way).
struct PageFiles;

impl ngterm_core::html::PageProbe for PageFiles {
    fn probe_image(&self, path: &str) -> Result<ngterm_core::html::image_page::ImageData, String> {
        ngterm_core::html::documents::probe_image(Path::new(path))
    }

    fn check_markdown(&self, path: &str) -> Result<(), String> {
        ngterm_core::html::documents::check_markdown(Path::new(path))
    }

    fn check_text(&self, path: &str) -> Result<(), String> {
        ngterm_core::html::documents::check_text(Path::new(path))
    }

    fn check_log(&self, path: &str, tail: usize) -> Result<(), String> {
        ngterm_core::html::documents::check_log(Path::new(path), tail)
    }
}

/// What a launch has found out before the core starts.
struct Launch {
    /// The control socket's advertised path.
    socket: String,
    /// The state directory's catalog id ([`ngterm_core::catalog::root`]).
    catalog_id: uuid::Uuid,
}

/// The core over the state the last run left, with what it reaches the host through (the GPUI frontend's
/// `launch_core` and `install_launch_hosts`, less the window's hosts).
fn launch_core(
    decision: RestoreLaunchDecision,
    runtime: &Runtime,
    resources: Option<&Path>,
    poster: &Poster,
    launch: Launch,
) -> Result<Core, Refused> {
    let env = &ProcessEnv;
    let mut core = Core::new(
        CoreConfig {
            app: identity(),
            capabilities: Vec::new(),
        },
        load_state(env),
    );
    core.set_presenter_only();
    core.serve_catalog(launch.catalog_id, Some(&paths::state_dir(env)));
    ngterm_app::held_questions::install(&mut core, env);
    let host_name = ngterm_core::update_host_name(ngterm_term::pwd::local_hostname());
    ngterm_app::push_relay::install(&mut core, env, &host_name);
    core.set_page_probe(Box::new(PageFiles));
    core.set_theme_paths(
        resources.map(|dir| dir.join("themes")),
        Some(paths::ghostty_settings_config_path(env)),
    );
    core.write_settings_config();
    core.set_installed_source(
        std::env::current_exe()
            .ok()
            .and_then(|executable| ngterm_core::identity::InstalledSource::of_executable(&executable)),
    );
    core.set_config_locator(paths::ConfigLocator::capture(env));
    // every launch here is live: the quit capture, the reset and `restore.mode` read live as the next launch's mode
    core.force_restore_mode(RestoreMode::Live);
    core.set_restore_launch(decision);
    core.load_restore_denylist_at_launch();
    core.set_process_table(
        Box::new(ngterm_app::process_table::ProcTable::new()),
        ngterm_app::restore_launch::shell_basename(env),
    );
    core.set_process_host(process_host(poster, launch.socket));
    // `session.hud.open` writes its body here; nothing paints it, an attached viewer shows it
    core.set_hud_body_dir(paths::hud_body_dir(env));
    install_live(&mut core, runtime);
    // a start that cannot finish the closes a previous run left pending would bring those sessions back
    core.keep_pending_close_journal(&paths::state_dir(env))
        .map_err(|reason| {
            Refused(format!(
                "the closes a previous run left pending were not finished: {reason}"
            ))
        })?;
    core.load_keymap_at_launch();
    core.load_hooks_at_launch();
    core.load_remotes_at_launch();
    core.reattach_saved_remotes();
    Ok(core)
}

impl Refused {
    /// Logs and prints why the start was refused; the exit status.
    fn exit(self) -> i32 {
        let Self(reason) = self;
        tracing::error!("{reason}");
        eprintln!("ngterm-headless: {reason}");
        1
    }
}

/// Runs until the system asks it to end; the exit status.
#[must_use]
pub fn run(options: &Options) -> i32 {
    #[cfg(target_os = "macos")]
    ngterm_session::limits::raise_open_files();
    let env = &ProcessEnv;
    // captured once: the decision and the wrap read the same shell, which no config reload replaces
    let runtime = Runtime::capture(env);
    let decision = live_decision(&runtime, env);
    // a new id would make every remote window bound to this server see another catalog
    let catalog_id =
        ngterm_core::catalog::root::load(&paths::state_dir(env)).map_err(|error| Refused(error.to_string()));
    let (decision, catalog_id) = match decision.and_then(|decision| Ok((decision, catalog_id?))) {
        Ok(started) => started,
        Err(refused) => return refused.exit(),
    };
    let main_loop = Arc::new(ThreadMainLoop::<HeadlessState>::default());
    let posting: Arc<dyn MainLoop<HeadlessState>> = Arc::clone(&main_loop) as _;
    let poster: Poster = Arc::downgrade(&posting);
    if let Err(error) = signals::quit_on_termination(poster.clone()) {
        tracing::error!(%error, "the system's quit is not handled: it ends the process without the quit save");
    }
    let mut server = ControlServer::new(paths::app_socket_path(env));
    let socket = server.advertised_path().to_string_lossy().into_owned();
    let resources = resources();
    let launch = Launch {
        socket: socket.clone(),
        catalog_id,
    };
    let mut core = match launch_core(decision, &runtime, resources.as_deref(), &poster, launch) {
        Ok(core) => core,
        Err(refused) => return refused.exit(),
    };
    let config = terminal_config(env, resources.as_deref());
    core.set_progress_style(config.progress_style);
    let opener = ngterm_term::opener::installed(&runtime.state_dir, bin_dir().as_deref());
    let host = Host::new(&config, runtime.login_shell.clone(), resources, bin_dir()).with_opener(opener);
    let environment = PaneEnvironment {
        socket,
        program_version: identity().version,
        host,
        config,
        grid: options.grid,
        hostname: ngterm_term::pwd::local_hostname,
    };
    let draining = poster.clone();
    let drain: DrainPoster = Arc::new(move |session, token: String| {
        post(&draining, move |state| state.drain_pane(session, &token));
    });
    let mut state = HeadlessState::new(core, poster.clone(), Panes::new(environment, drain));
    state.watch_remotes();
    state.arm_foreground_autosave(autosave_interval(std::env::var(UI_TEST_SECONDS).ok().as_deref()));
    state.settle();
    state.land();
    let started = server.start(Arc::clone(&posting), |state: &mut HeadlessState, request| {
        state.handle_request(&request)
    });
    match &started {
        Ok(()) => tracing::info!(socket = %server.socket_path().display(), "serving"),
        Err(error) => tracing::error!(%error, "the control server is not serving"),
    }
    let ready = started.is_ok();
    post(&poster, move |state| {
        state.core.emit_app_launched(ready);
        state.settle();
    });
    let closing = Arc::clone(&main_loop);
    main_loop.run(&mut state, |state| {
        state.land();
        if state.quit_requested() {
            state.save_on_quit();
            tracing::info!("quit: the state is saved");
            closing.close();
        }
    });
    // a confirmed live sessions reset is armed for the next launch, which this process then starts itself; without
    // that start nothing would consume it at the moment the reset was asked for, so it is not armed
    let reset = state.core.arm_live_reset_on_quit();
    server.stop();
    state.teardown();
    if reset {
        restart_for_reset(&state, options);
    }
    tracing::info!("quit: done");
    i32::from(!ready)
}

/// Starts this binary again for the armed live sessions reset ([`relaunch`]); on Unix it returns only when that
/// failed. A failed start disarms the reset.
fn restart_for_reset(state: &HeadlessState, options: &Options) {
    tracing::info!("quit: starting again for the live sessions reset");
    #[cfg(unix)]
    let failed = Some(relaunch::relaunch(options));
    #[cfg(windows)]
    let failed = relaunch::relaunch(options).err();
    if let Some(error) = failed {
        tracing::error!(%error, "could not start again for the live sessions reset");
        state.core.disarm_live_reset();
    }
}

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
