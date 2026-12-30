use ngterm_term::ExitStatus;

use super::*;

fn exit(held: bool) -> PaneEvent {
    PaneEvent::Exited(ExitStatus {
        code: 0,
        unknown: false,
        signal: None,
        held,
    })
}

const SHELL: Ran = Ran {
    command: false,
    wait: false,
};
const HELD_COMMAND: Ran = Ran {
    command: true,
    wait: true,
};

#[test]
fn titles_directories_and_notifications_reach_the_model() {
    assert_eq!(
        report(&PaneEvent::Title("vim".to_owned()), SHELL, false, "box"),
        Some(Report::Pane(PaneReport::Title("vim".to_owned())))
    );
    assert_eq!(
        report(&PaneEvent::Pwd("file://box/srv/app".to_owned()), SHELL, false, "box"),
        Some(Report::Pane(PaneReport::Pwd("/srv/app".to_owned())))
    );
    assert_eq!(
        report(&PaneEvent::Pwd("file://elsewhere/srv".to_owned()), SHELL, false, "box"),
        None,
        "another host's directory is not this pane's"
    );
    assert_eq!(
        report(
            &PaneEvent::Notification {
                title: "done".to_owned(),
                body: "build".to_owned()
            },
            SHELL,
            false,
            "box"
        ),
        Some(Report::Notification {
            title: "done".to_owned(),
            body: "build".to_owned()
        })
    );
    assert_eq!(report(&PaneEvent::Bell, SHELL, false, "box"), None);
}

#[test]
fn an_exit_closes_the_pane_unless_a_held_command_ended() {
    assert_eq!(
        report(&exit(false), SHELL, false, "box"),
        Some(Report::Exited(ProgramEnd::Exited(0)))
    );
    // no key will ever close a held exit here
    assert_eq!(
        report(&exit(true), SHELL, false, "box"),
        Some(Report::Exited(ProgramEnd::Exited(0)))
    );
    assert_eq!(report(&exit(true), HELD_COMMAND, false, "box"), Some(Report::Held));
    assert_eq!(
        report(&exit(false), HELD_COMMAND, false, "box"),
        Some(Report::Exited(ProgramEnd::Exited(0)))
    );
}

#[test]
fn an_exit_tells_the_model_whether_a_signal_ended_the_program() {
    let end = PaneEvent::Exited(ExitStatus {
        code: 1,
        unknown: false,
        signal: Some("Terminated".to_owned()),
        held: false,
    });
    assert_eq!(
        report(&end, SHELL, false, "box"),
        Some(Report::Exited(ProgramEnd::Stopped))
    );
}

#[test]
fn an_exit_after_the_live_session_was_lost_reports_the_loss() {
    assert_eq!(report(&exit(false), SHELL, true, "box"), Some(Report::Lost));
    assert_eq!(report(&exit(true), HELD_COMMAND, true, "box"), Some(Report::Lost));
}

#[test]
fn a_lost_pane_beside_a_live_one_closes_alone_and_the_last_one_ends_the_session() {
    let (mut core, session, primary, split) = split_core();
    assert!(core.pane_lost(session, &primary));
    let window = core.library().active_window_id().unwrap();
    let found = core.library().store(window).unwrap().session(session).unwrap();
    assert!(!found.ended);
    assert_eq!(
        role(&core, session, &split),
        Some(StatusPane::Left),
        "the split survivor is the primary"
    );
    assert!(core.pane_lost(session, &split));
    let found = core.library().store(window).unwrap().session(session).unwrap();
    assert!(found.ended, "the session stays, ended");
    assert!(!found.surface.is_present(), "its terminals are gone");
    assert!(layout(&core).is_empty(), "an ended session lays out no pane");
    assert!(
        !core.pane_lost(session, &split),
        "a pane of an ended session is gone already"
    );
}

#[test]
fn a_parent_whose_last_pane_is_lost_ends_rather_than_respawning() {
    let (mut core, session, primary, split) = split_core();
    let window = core.library().active_window_id().unwrap();
    let store = core.library_mut().store_mut(window).unwrap();
    store
        .add_companion(session, ngterm_core::model::CompanionOptions::default(), "/home/u")
        .unwrap();
    store.close_split_pane(session);
    assert_eq!(role(&core, session, &split), None);
    assert!(core.pane_lost(session, &primary));
    let found = core.library().store(window).unwrap().session(session).unwrap();
    assert!(found.ended);
    assert_eq!(found.primary_respawns(), 0);
}

#[test]
fn a_model_without_windows_lays_out_no_pane() {
    let core = Core::new(
        ngterm_core::CoreConfig {
            app: crate::identity(),
            capabilities: Vec::new(),
        },
        ngterm_core::CoreState::default(),
    );
    assert!(layout(&core).is_empty());
}

/// A core over one window whose first session has a split, each pane holding a fake terminal; the session's id and
/// its primary's and split's tokens.
fn split_core() -> (Core, Uuid, String, String) {
    use ngterm_core::model::WindowLibrary;
    use ngterm_host::fakes::FakeSurface;

    let mut library = WindowLibrary::seeded("/home/u");
    let window = library.active_window_id().unwrap();
    let store = library.store_mut(window).unwrap();
    let session = store.sessions().next().unwrap().id();
    store.toggle_split(session, None);
    let found = store.session_mut(session).unwrap();
    let primary = pane_env::uuid_string(found.pane_identity);
    let split = pane_env::uuid_string(found.split_pane_identity.unwrap());
    drop(
        found
            .pane_slot_mut(StatusPane::Left)
            .replace(Box::new(FakeSurface::new(primary.clone()))),
    );
    drop(
        found
            .pane_slot_mut(StatusPane::Right)
            .replace(Box::new(FakeSurface::new(split.clone()))),
    );
    let core = Core::new(
        ngterm_core::CoreConfig {
            app: crate::identity(),
            capabilities: Vec::new(),
        },
        ngterm_core::CoreState {
            library,
            ..ngterm_core::CoreState::default()
        },
    );
    (core, session, primary, split)
}

/// What the panes start under, with the stock config and no login shell, resources or binaries.
fn environment() -> PaneEnvironment {
    let config = GhosttyConfig::default();
    PaneEnvironment {
        socket: "/tmp/a.sock".to_owned(),
        program_version: "1.2.3".to_owned(),
        host: Host::new(&config, None, None, None),
        config,
        grid: DEFAULT_GRID,
        hostname: || Some("box".to_owned()),
    }
}

fn role(core: &Core, session: Uuid, token: &str) -> Option<StatusPane> {
    PaneSpec::of_token(core, session, token).map(|spec| spec.pane)
}

#[test]
fn a_token_keeps_its_role_until_the_model_moves_it() {
    let (core, session, primary, split) = split_core();
    assert_eq!(role(&core, session, &primary), Some(StatusPane::Left));
    assert_eq!(role(&core, session, &split), Some(StatusPane::Right));
    assert_eq!(role(&core, session, "no-such-token"), None);
    assert_eq!(role(&core, Uuid::new_v4(), &primary), None);
}

#[test]
fn a_swap_moves_each_token_to_the_other_role() {
    let (mut core, session, primary, split) = split_core();
    let window = core.library().active_window_id().unwrap();
    core.library_mut()
        .store_mut(window)
        .unwrap()
        .swap_panes(session)
        .unwrap();
    assert_eq!(role(&core, session, &split), Some(StatusPane::Left));
    assert_eq!(role(&core, session, &primary), Some(StatusPane::Right));
}

#[test]
fn a_promoted_split_survivor_is_the_primary() {
    let (mut core, session, primary, split) = split_core();
    let window = core.library().active_window_id().unwrap();
    core.library_mut()
        .store_mut(window)
        .unwrap()
        .close_primary_pane(session);
    let spec = PaneSpec::of_token(&core, session, &split).unwrap();
    assert_eq!(spec.pane, StatusPane::Left);
    assert!(
        spec.env(&environment())
            .contains(&("NGTERM_PANE".to_owned(), "left".to_owned())),
        "the survivor's shell is told its new role"
    );
    assert_eq!(role(&core, session, &primary), None);
}

#[test]
fn a_respawned_primary_keeps_its_token_but_needs_a_fresh_terminal() {
    let (mut core, session, primary, split) = split_core();
    let window = core.library().active_window_id().unwrap();
    let store = core.library_mut().store_mut(window).unwrap();
    store
        .add_companion(session, ngterm_core::model::CompanionOptions::default(), "/home/u")
        .unwrap();
    store.close_split_pane(session);
    let spec = PaneSpec::of_token(&core, session, &primary).unwrap();
    assert!(carries(&core, &spec), "the terminal still runs");
    let store = core.library_mut().store_mut(window).unwrap();
    assert_eq!(
        store.close_primary_pane(session),
        ngterm_core::model::PrimaryPaneExit::Respawned
    );
    let spec = PaneSpec::of_token(&core, session, &primary).expect("the pane is still laid out");
    assert_eq!(spec.pane, StatusPane::Left);
    assert!(!carries(&core, &spec), "the respawn tore its terminal down");
    assert_eq!(role(&core, session, &split), None);
}

// the core refuses `session.paste` and `session.paste.text` on a headless origin, so no surface of it ever starts one
fn assert_runs_no_paste(surface: &mut HeadlessSurface) {
    assert_eq!(surface.paste_clipboard(), None);
    assert_eq!(
        surface.paste_outcome(0),
        PasteOutcome::Refused("session not realized".to_owned())
    );
    assert_eq!(surface.paste_text("x"), Err("session not realized".to_owned()));
}

#[test]
fn an_unstarted_surface_refuses_io_and_reports_no_terminal_geometry() {
    let panes = Panes::new(environment(), Arc::new(|_, _| {}));
    let cell = panes.cell("waiting");
    let mut surface = HeadlessSurface(cell);
    assert_eq!(surface.pane_token(), "waiting");
    assert!(!surface.is_realized());
    assert!(!surface.is_live_session());
    assert!(!surface.live_session_answered());
    assert!(!surface.type_text("hello\n"));
    assert!(!surface.binding_action("text:hello"));
    assert_eq!(surface.read_text(TextScope::Screen), None);
    assert_eq!(surface.read_text(TextScope::All), None);
    assert_eq!(surface.read_selection(), None);
    assert_eq!(surface.cursor_column(), None);
    assert_eq!(surface.foreground_pid(), None);
    assert_eq!(surface.command_line(), CommandLine::default());
    assert_eq!(surface.font_size(), None);
    assert_eq!(surface.cell_size(), None);
    assert_runs_no_paste(&mut surface);
    surface.promote_to_primary();
    Box::new(surface).teardown();
}

#[cfg(unix)]
fn shell_environment() -> PaneEnvironment {
    let mut env = environment();
    env.host = Host::new(&env.config, Some("/bin/sh".into()), None, None);
    env
}

/// The inherited names a test's shell must not see: this checkout's tests may run inside a live ngterm's pane.
#[cfg(unix)]
fn isolation() -> Vec<String> {
    std::env::vars_os()
        .map(|(name, _)| name.to_string_lossy().into_owned())
        .filter(|name| {
            let name = name.to_ascii_uppercase();
            name.starts_with("NGTERM_") || name.starts_with("AGTERM_")
        })
        .collect()
}

#[cfg(unix)]
fn wait_surface(surface: &HeadlessSurface, contains: &str, wake: &std::sync::mpsc::Receiver<()>) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !surface.read_text(TextScope::All).unwrap_or_default().contains(contains) {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "no {contains:?}: {:?}",
            surface.read_text(TextScope::All)
        );
        match wake.recv_timeout(remaining.min(std::time::Duration::from_millis(20))) {
            Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(error) => panic!("terminal wake channel closed: {error}"),
        }
    }
}

#[cfg(unix)]
#[test]
fn a_real_terminal_accepts_keys_bindings_and_reads_the_programs_output() {
    let (sender, wake) = std::sync::mpsc::channel();
    let panes = Panes::new(
        shell_environment(),
        Arc::new(move |_, _| {
            let _ = sender.send(());
        }),
    );
    let cell = panes.cell("input");
    let config = panes.pane_config(Uuid::new_v4(), &cell);
    // Each wake must be available to the waiter; drain normally clears the coalescing flag.
    let queued = Arc::clone(&cell.drain_queued);
    let wake_sender = config.wake.clone().unwrap();
    let mut config = config;
    config.wake = Some(Arc::new(move || {
        queued.store(false, Ordering::Release);
        wake_sender();
    }));
    let launch = Launch {
        command: Some(
            "stty -echo; printf 'READY\\n'; while IFS= read -r line; do printf 'GOT:%s\\n' \"$line\"; done".into(),
        ),
        env_remove: isolation(),
        ..Launch::default()
    };
    *cell.pane.borrow_mut() = Some(Rc::new(
        Pane::launch(&launch, &panes.environment.host, &config).unwrap(),
    ));
    let mut surface = HeadlessSurface(Rc::clone(&cell));
    wait_surface(&surface, "READY", &wake);
    assert!(surface.is_realized());
    assert!(!surface.is_live_session());
    cell.live.set(true);
    assert!(surface.is_live_session());
    assert_eq!(surface.font_size(), Some(f64::from(panes.environment.config.font.size)));
    assert_eq!(surface.cell_size(), Some((8.0, 16.0)));
    assert!(surface.cursor_column().is_some());
    assert!(surface.foreground_pid().is_some());
    assert_eq!(surface.read_selection(), None);
    assert!(surface.type_text("alpha\nbeta\n"));
    wait_surface(&surface, "GOT:alpha", &wake);
    wait_surface(&surface, "GOT:beta", &wake);
    assert!(surface.binding_action(r"text:gamma\r"));
    wait_surface(&surface, "GOT:gamma", &wake);
    assert!(surface.binding_action("copy_to_clipboard"));
    assert!(surface.binding_action("invalid-coverage-action"));
    assert_runs_no_paste(&mut surface);
    assert!(surface.read_text(TextScope::Screen).unwrap().contains("GOT:gamma"));
    Box::new(surface).teardown();
    assert!(cell.pane.borrow().is_none());
}

#[cfg(unix)]
#[test]
fn a_directory_report_follows_a_new_name_of_the_machine() {
    thread_local!(static NAME: std::cell::Cell<&'static str> = const { std::cell::Cell::new("old") });
    let (mut core, session, primary, _) = split_core();
    let (sender, wake) = std::sync::mpsc::channel();
    let mut env = shell_environment();
    env.hostname = || Some(NAME.get().to_owned());
    let mut panes = Panes::new(
        env,
        Arc::new(move |_, _| {
            let _ = sender.send(());
        }),
    );
    let spec = PaneSpec::of_token(&core, session, &primary).unwrap();
    panes.mount(&mut core, &spec);
    let command = r"printf '\033]7;file://old/a\007'; read -r _; printf '\033]7;file://old/b\007\033]7;file://new/c\007'; read -r _";
    let replacement = PaneReplacement {
        session,
        token: primary.clone(),
        command: command.into(),
        attach: None,
        env: Vec::new(),
        cwd: Some("/".into()),
        remote: false,
        legacy_keys: false,
    };
    assert!(panes.replace_one(&mut core, &replacement));
    let mut surface = HeadlessSurface(panes.cells.values().next().unwrap().clone());
    let next_directory = || {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let reports = panes.drain(session, &primary);
            if let Some(path) = reports.into_iter().find_map(|report| match report {
                Report::Pane(PaneReport::Pwd(path)) => Some(path),
                _ => None,
            }) {
                return path;
            }
            wake.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
                .unwrap();
        }
    };
    assert_eq!(next_directory(), "/a");
    NAME.set("new");
    assert!(surface.type_text("\n"));
    assert_eq!(next_directory(), "/c", "the old name is a different machine now");
}

#[test]
fn retaining_a_pending_close_keeps_its_surface_until_the_close_is_final() {
    let (mut core, session, primary, _) = split_core();
    let mut panes = Panes::new(environment(), Arc::new(|_, _| {}));
    let spec = PaneSpec::of_token(&core, session, &primary).unwrap();
    panes.mount(&mut core, &spec);
    assert_eq!(panes.len(), 1);
    assert!(panes.drain(session, &primary).is_empty());
    assert!(panes.drain(session, "missing").is_empty());
    panes.retain(&[], &std::collections::HashSet::from([session]));
    assert_eq!(panes.len(), 1);
    panes.retain(&[], &std::collections::HashSet::new());
    assert!(panes.is_empty());
    panes.launch_seeded(&session, &primary, &LaunchSeed::default());
    panes.teardown_all();
    assert!(panes.is_empty());
}

#[test]
fn a_remote_replacement_launches_with_its_legacy_keys() {
    let (core, session, primary, _) = split_core();
    let spec = PaneSpec::of_token(&core, session, &primary).unwrap();
    for legacy_keys in [true, false] {
        let replacement = PaneReplacement {
            session,
            token: primary.clone(),
            command: "ssh -tt origin attach".into(),
            attach: None,
            env: vec![("EXTRA".into(), "kept".into())],
            cwd: None,
            remote: true,
            legacy_keys,
        };
        let launch = replacement_launch(&replacement, &spec, vec![("EXTRA".into(), "pane".into())]);
        assert_eq!(launch.command.as_deref(), Some("ssh -tt origin attach"));
        assert!(launch.remote);
        assert!(launch.wait_after_command);
        assert_eq!(launch.legacy_keys, legacy_keys);
        assert_eq!(launch.env, vec![("EXTRA".to_owned(), "kept".to_owned())]);
        assert_eq!(launch.working_directory, Some(PathBuf::from(&spec.cwd)));
    }
}

#[cfg(unix)]
#[test]
fn a_replacement_uses_the_current_role_cwd_and_environment_and_reports_exit() {
    let (mut core, session, primary, _) = split_core();
    let (sender, wake) = std::sync::mpsc::channel();
    let mut panes = Panes::new(
        shell_environment(),
        Arc::new(move |_, _| {
            let _ = sender.send(());
        }),
    );
    let spec = PaneSpec::of_token(&core, session, &primary).unwrap();
    panes.mount(&mut core, &spec);
    let dir = tempfile::tempdir().unwrap();
    let replacement = PaneReplacement {
        session,
        token: primary.clone(),
        command: "printf '\\033]2;replaced\\007'; printf '%s:%s\\n' \"$NGTERM_PANE\" \"$EXTRA\"; pwd".into(),
        attach: None,
        env: vec![
            ("NGTERM_PANE".into(), "overridden".into()),
            ("EXTRA".into(), "kept".into()),
        ],
        cwd: Some(dir.path().to_string_lossy().into_owned()),
        remote: true,
        legacy_keys: false,
    };
    assert!(panes.replace_one(&mut core, &replacement));
    let cell = panes.cells.values().next().unwrap().clone();
    let surface = HeadlessSurface(cell);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut reports = Vec::new();
    loop {
        reports.extend(panes.drain(session, &primary));
        if reports.contains(&Report::Held) {
            break;
        }
        wake.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
            .unwrap();
    }
    assert!(reports.contains(&Report::Pane(PaneReport::Title("replaced".into()))));
    let output = surface.read_text(TextScope::All).unwrap();
    assert!(output.contains("overridden:kept"), "{output}");
    assert!(output.contains(dir.path().to_str().unwrap()), "{output}");
    assert!(!panes.replace_one(
        &mut core,
        &PaneReplacement {
            token: "missing".into(),
            ..replacement
        }
    ));
    panes.teardown_all();
    assert!(!surface.is_realized());
}

#[cfg(unix)]
#[test]
fn sync_mounts_all_split_panes_once_and_follows_the_models_roles_and_closes() {
    let (mut core, session, primary, split) = split_core();
    let window = core.library().active_window_id().unwrap();
    let dir = tempfile::tempdir().unwrap();
    {
        let found = core
            .library_mut()
            .store_mut(window)
            .unwrap()
            .session_mut(session)
            .unwrap();
        found.current_cwd = Some(dir.path().to_string_lossy().into_owned());
        found.split_cwd = found.current_cwd.clone();
        found.launch.command = Some("printf 'PRIMARY\\n'".into());
        found.launch.wait = true;
        found.split_launch.command = Some("printf 'SPLIT\\n'".into());
        found.split_launch.wait = true;
    }
    let (sender, wake) = std::sync::mpsc::channel();
    let mut panes = Panes::new(
        shell_environment(),
        Arc::new(move |_, _| {
            let _ = sender.send(());
        }),
    );
    assert!(panes.sync(&mut core), "the mounts changed the model");
    assert_eq!(panes.len(), 2);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut reports = Vec::new();
    loop {
        reports.extend(panes.drain(session, &primary));
        reports.extend(panes.drain(session, &split));
        if reports.iter().filter(|report| **report == Report::Held).count() == 2 {
            break;
        }
        wake.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
            .unwrap();
    }
    assert!(!panes.sync(&mut core));
    core.library_mut()
        .store_mut(window)
        .unwrap()
        .swap_panes(session)
        .unwrap();
    assert!(!panes.sync(&mut core));
    let spec = panes.specs.values().find(|spec| spec.token == primary).unwrap();
    assert_eq!(spec.pane, StatusPane::Right);
    let surfaces: Vec<_> = panes.cells.values().map(|cell| HeadlessSurface(cell.clone())).collect();
    core.library_mut().store_mut(window).unwrap().close_session(session);
    assert!(!panes.sync(&mut core));
    assert!(panes.is_empty());
    assert!(surfaces.iter().all(|surface| !surface.is_realized()));
}

#[cfg(unix)]
#[test]
fn a_programs_clipboard_read_is_denied_so_its_output_keeps_flowing() {
    clipboard_unblocks(r"\033]52;c;?\007");
}

#[cfg(unix)]
#[test]
fn a_programs_clipboard_write_is_unsupported_so_its_output_keeps_flowing() {
    clipboard_unblocks(r"\033]5522;type=write\007\033]5522;type=wdata\007");
}

#[cfg(unix)]
fn clipboard_unblocks(sequence: &str) {
    let (mut core, session, primary, _) = split_core();
    let (sender, wake) = std::sync::mpsc::channel();
    let mut panes = Panes::new(
        shell_environment(),
        Arc::new(move |_, _| {
            let _ = sender.send(());
        }),
    );
    let mut spec = PaneSpec::of_token(&core, session, &primary).unwrap();
    spec.cwd = "/".into();
    panes.mount(&mut core, &spec);
    // the program stays until told to go: its exit would deny the read by itself
    panes.launch_seeded(
        &session,
        &primary,
        &LaunchSeed {
            command: Some(format!("stty -echo; printf '{sequence}after-clipboard\\n'; read -r _")),
            wait_after_command: true,
            ..LaunchSeed::default()
        },
    );
    let mut surface = HeadlessSurface(panes.cells.values().next().unwrap().clone());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut reports = Vec::new();
    while !surface
        .read_text(TextScope::All)
        .unwrap_or_default()
        .contains("after-clipboard")
    {
        reports.extend(panes.drain(session, &primary));
        wake.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
            .expect("the output after the clipboard read never came");
    }
    assert!(
        !reports.contains(&Report::Held),
        "the program ended before its read was answered"
    );
    assert!(surface.type_text("\n"));
    loop {
        reports.extend(panes.drain(session, &primary));
        if reports.contains(&Report::Held) {
            break;
        }
        wake.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
            .unwrap();
    }
    panes.teardown_all();
}

/// A server's core over one window, its session laid out by nobody yet: a served catalog over a fake session host
/// whose wrap cannot build, so a scratch runs as an ordinary terminal. The session's id and the host.
#[cfg(unix)]
fn scratch_core() -> (Core, Uuid, Arc<ngterm_host::fakes::FakeSessionHost>) {
    scratch_core_with(ngterm_core::live::support::Inputs::default())
}

/// [`scratch_core`] over the wrap `wrap`.
#[cfg(unix)]
fn scratch_core_with(
    wrap: ngterm_core::live::support::Inputs,
) -> (Core, Uuid, Arc<ngterm_host::fakes::FakeSessionHost>) {
    let library = ngterm_core::model::WindowLibrary::seeded("/home/u");
    let mut core = Core::new(
        ngterm_core::CoreConfig {
            app: crate::identity(),
            capabilities: Vec::new(),
        },
        ngterm_core::CoreState {
            library,
            ..ngterm_core::CoreState::default()
        },
    );
    let host = Arc::new(ngterm_host::fakes::FakeSessionHost::new());
    core.install_live_sessions(ngterm_core::LiveInstall {
        host: Arc::clone(&host) as Arc<dyn ngterm_host::SessionHost>,
        endpoint: ngterm_proto::ControlLiveEndpoint {
            peer: None,
            attach_bridge: None,
            executable: String::new(),
            socket_directory: String::new(),
        },
        wrap,
        state_dir: PathBuf::new(),
        outdated_before: None,
    });
    core.serve_catalog(Uuid::new_v4(), None);
    let session = core.library().all_open_sessions()[0].id();
    (core, session, host)
}

#[cfg(unix)]
fn session_mut(core: &mut Core, session: Uuid) -> &mut Session {
    core.library_mut()
        .store_for_session_mut(session)
        .and_then(|store| store.session_mut(session))
        .unwrap()
}

/// Shows `session`'s scratch with `command`, as `session scratch on --command` leaves the model.
#[cfg(unix)]
fn show_scratch(core: &mut Core, session: Uuid, command: &str) {
    let found = session_mut(core, session);
    found.scratch_command = Some(command.to_owned());
    found.scratch_active = true;
    found.scratch_identity = Some(Uuid::new_v4());
}

#[cfg(unix)]
fn scratch_token(core: &Core, session: Uuid) -> Option<String> {
    core.library()
        .store_for_session(session)?
        .session(session)?
        .scratch_surface
        .get()
        .map(|surface| surface.pane_token().to_owned())
}

#[cfg(unix)]
fn scratch_surface(panes: &Panes, session: Uuid, token: &str) -> HeadlessSurface {
    let key = Key {
        session,
        token: token.to_owned(),
    };
    HeadlessSurface(Rc::clone(&panes.scratches[&key]))
}

/// After upstream's `theScratchStartsInTheSessionCwdAsTheScratchPane` and `onOffOnShowsTheSameDaemon`, on an ended
/// session, which keeps its scratch: one terminal in the session's directory as the scratch pane, which a hide keeps
/// and a quit leaves running.
#[cfg(unix)]
#[test]
fn an_ended_sessions_scratch_starts_once_in_its_directory_and_a_hide_keeps_it() {
    let (mut core, session, host) = scratch_core();
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().canonicalize().unwrap().to_string_lossy().into_owned();
    session_mut(&mut core, session).current_cwd = Some(cwd.clone());
    assert!(
        core.library_mut()
            .store_for_session_mut(session)
            .unwrap()
            .mark_session_ended(session)
    );
    show_scratch(
        &mut core,
        session,
        "printf 'PANE=%s ID=%s\\n' \"$NGTERM_PANE\" \"$NGTERM_PANE_ID\"; pwd; exec cat",
    );
    let (sender, wake) = std::sync::mpsc::channel();
    let mut panes = Panes::new(
        shell_environment(),
        Arc::new(move |_, _| {
            let _ = sender.send(());
        }),
    );

    panes.sync(&mut core);

    assert_eq!(panes.len(), 1);
    let token = scratch_token(&core, session).unwrap();
    let found = session_mut(&mut core, session);
    assert_eq!(found.scratch_cwd.as_deref(), Some(cwd.as_str()));
    assert_eq!(found.scratch_command, None);
    assert_eq!(found.scratch_identity, None, "no wrap: an ordinary terminal");
    let surface = scratch_surface(&panes, session, &token);
    wait_surface(&surface, &format!("PANE=scratch ID={token}"), &wake);
    wait_surface(&surface, &cwd, &wake);
    session_mut(&mut core, session).scratch_active = false;
    panes.sync(&mut core);
    assert_eq!(panes.len(), 1);
    assert_eq!(scratch_token(&core, session), Some(token));
    assert!(surface.is_realized());
    panes.teardown_all();
    assert!(panes.is_empty());
    core.finish_pane_ends();
    assert!(host.kills().is_empty());
}

/// An attached row whose origin directory is not on this machine: its ssh and its local scratch start in the local home.
#[cfg(unix)]
#[test]
fn an_attached_rows_programs_start_in_the_local_home_when_the_origins_directory_is_missing_here() {
    let (mut core, session, _host) = scratch_core();
    let store = core.library_mut().store_for_session_mut(session).unwrap();
    let workspace = store.current_workspace_id().unwrap();
    let attached = ngterm_core::model::NewSession {
        remote_host: Some("box".to_owned()),
        ..ngterm_core::model::NewSession::at_cwd("/only/on/the/origin")
    };
    let row = store.add_session(workspace, attached).unwrap();
    let token = pane_env::uuid_string(store.session(row).unwrap().pane_identity);
    assert_eq!(PaneSpec::of_token(&core, row, &token).unwrap().cwd, "/home/u");

    show_scratch(&mut core, row, "exec cat");
    let mut panes = Panes::new(shell_environment(), Arc::new(|_, _| {}));
    let slot = scratch_slots(&core).remove(0);
    panes.mount_scratch(&mut core, &slot);
    assert_eq!(session_mut(&mut core, row).scratch_cwd.as_deref(), Some("/home/u"));
    panes.teardown_all();
}

/// A shown scratch that the model tears down for a new command (`session scratch --command` on a shown scratch)
/// swaps its terminal in one sync: the count stays, and the mount still changes the model.
#[cfg(unix)]
#[test]
fn a_catalog_sync_that_swaps_a_terminal_leaves_the_model_unsettled() {
    let (mut core, session, _host) = scratch_core();
    session_mut(&mut core, session).ended = true;
    show_scratch(&mut core, session, "exec cat");
    let mut panes = Panes::new(shell_environment(), Arc::new(|_, _| {}));
    assert!(panes.sync(&mut core));
    let first = scratch_token(&core, session).unwrap();
    let found = session_mut(&mut core, session);
    found.scratch_surface.teardown();
    found.scratch_command = Some("exec cat".to_owned());

    panes.prepare_catalog(&mut core);

    assert_eq!(panes.len(), 1);
    assert_ne!(scratch_token(&core, session).unwrap(), first);
    assert!(
        panes.take_unsettled(),
        "the swap changed the model, which the caller settles"
    );
    panes.teardown_all();
}

/// After upstream's `closingTheSessionEndsItsScratch` and `onWithACommandReplacesTheScratch`: what drops a live
/// scratch ends its live session by the scratch name.
#[cfg(unix)]
#[test]
fn a_dropped_live_scratch_ends_its_live_session() {
    let (mut core, session, host) = scratch_core();
    session_mut(&mut core, session).ended = true;
    let mut panes = Panes::new(shell_environment(), Arc::new(|_, _| {}));
    show_scratch(&mut core, session, "exec cat");
    panes.sync(&mut core);
    let first = scratch_token(&core, session).unwrap();
    scratch_surface(&panes, session, &first).0.live.set(true);

    // the replacement: the close, then the show with the new command
    let store = core.library_mut().store_for_session_mut(session).unwrap();
    assert!(store.close_scratch(session, true));
    show_scratch(&mut core, session, "exec cat");
    panes.sync(&mut core);
    let second = scratch_token(&core, session).unwrap();
    assert_ne!(second, first);
    scratch_surface(&panes, session, &second).0.live.set(true);
    let name = |token: &str| ngterm_core::live::scratch_daemon_name(Uuid::parse_str(token).unwrap());
    core.finish_pane_ends();
    assert_eq!(host.kills(), [(name(&first), true)]);

    core.library_mut()
        .store_for_session_mut(session)
        .unwrap()
        .close_session(session);
    panes.sync(&mut core);
    assert!(panes.is_empty());
    core.finish_pane_ends();
    assert_eq!(host.kills(), [(name(&first), true), (name(&second), true)]);
}

#[cfg(unix)]
#[test]
fn the_answer_of_a_replaced_live_scratch_waits_for_its_end() {
    let (mut core, session, host) = scratch_core();
    session_mut(&mut core, session).ended = true;
    let mut panes = Panes::new(shell_environment(), Arc::new(|_, _| {}));
    show_scratch(&mut core, session, "exec cat");
    panes.sync(&mut core);
    let first = scratch_token(&core, session).unwrap();
    scratch_surface(&panes, session, &first).0.live.set(true);
    let closed = std::sync::Weak::<crate::main_loop::ThreadMainLoop<crate::state::HeadlessState>>::new();
    let mut state = crate::state::HeadlessState::new(core, closed, panes);
    let request = ngterm_proto::Request {
        cmd: ngterm_proto::Command::Session(ngterm_proto::command::SessionCmd::Scratch),
        target: Some(session.to_string()),
        args: Some(ngterm_proto::Args {
            mode: Some("on".to_owned()),
            command: Some("exec cat".to_owned()),
            ..ngterm_proto::Args::default()
        }),
    };
    host.hold_kills(true);
    let reply = state.handle_request(&request);
    let (sender, answered) = std::sync::mpsc::channel();
    let client = std::thread::spawn(move || sender.send(reply.settled().response).unwrap());
    let patience = std::time::Duration::from_millis(100);
    assert!(
        answered.recv_timeout(patience).is_err(),
        "the answer came before the end"
    );
    host.hold_kills(false);
    assert!(answered.recv_timeout(patience * 50).unwrap().ok);
    client.join().unwrap();
    let name = ngterm_core::live::scratch_daemon_name(Uuid::parse_str(&first).unwrap());
    assert_eq!(host.kills(), [(name, true)]);
    state.teardown();
}

/// A scratch whose program exited closes, and its live session, gone with it, is not ended again.
#[cfg(unix)]
#[test]
fn an_exited_scratch_closes_without_a_kill() {
    let (mut core, session, host) = scratch_core();
    session_mut(&mut core, session).ended = true;
    let (sender, wake) = std::sync::mpsc::channel();
    let mut panes = Panes::new(
        shell_environment(),
        Arc::new(move |_, _| {
            let _ = sender.send(());
        }),
    );
    show_scratch(&mut core, session, "exit 0");
    panes.sync(&mut core);
    let token = scratch_token(&core, session).unwrap();
    scratch_surface(&panes, session, &token).0.live.set(true);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut reports = Vec::new();
    while !reports.contains(&Report::Exited(ProgramEnd::Exited(0))) {
        wake.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
            .unwrap();
        reports.extend(panes.drain(session, &token));
    }

    assert!(core.pane_exited(session, &token));
    panes.sync(&mut core);

    assert!(panes.is_empty());
    assert!(!session_mut(&mut core, session).scratch_active);
    core.finish_pane_ends();
    assert!(host.kills().is_empty());
}

/// A session that a pending close holds keeps its live scratch: an undo gives it back. The final close ends it.
#[cfg(unix)]
#[test]
fn a_pending_close_keeps_the_live_scratch_until_the_close_is_final() {
    let (mut core, session, host) = scratch_core();
    session_mut(&mut core, session).ended = true;
    let mut panes = Panes::new(shell_environment(), Arc::new(|_, _| {}));
    show_scratch(&mut core, session, "exec cat");
    panes.sync(&mut core);
    let token = scratch_token(&core, session).unwrap();
    scratch_surface(&panes, session, &token).0.live.set(true);
    let window = core.library().window_id_for_session(session).unwrap();
    let store = core.library_mut().store_mut(window).unwrap();
    assert!(store.soft_close_session(session));
    assert!(store.pending_held_session_ids().contains(&session));

    panes.sync(&mut core);

    assert_eq!(panes.len(), 1);
    core.finish_pane_ends();
    assert!(host.kills().is_empty());
    let store = core.library_mut().store_mut(window).unwrap();
    assert!(store.finalize_pending_close_of_session(session));
    panes.sync(&mut core);
    assert!(panes.is_empty());
    let name = ngterm_core::live::scratch_daemon_name(Uuid::parse_str(&token).unwrap());
    core.finish_pane_ends();
    assert_eq!(host.kills(), [(name, true)]);
}

/// A live scratch that does not start closes, and its live session, which never started, is not ended.
#[cfg(unix)]
#[test]
fn a_live_scratch_that_does_not_start_closes_without_a_kill() {
    let resources = tempfile::tempdir().unwrap();
    let integration = resources.path().join("shell-integration/zsh");
    std::fs::create_dir_all(&integration).unwrap();
    std::fs::write(integration.join(".zshenv"), "").unwrap();
    let (mut core, session, host) = scratch_core_with(ngterm_core::live::support::Inputs {
        executable: PathBuf::from("/bin/sh"),
        login_shell: Some("/bin/zsh".to_owned()),
        resources_dir: Some(resources.path().to_path_buf()),
        state_dir: resources.path().join("state"),
        ..ngterm_core::live::support::Inputs::default()
    });
    session_mut(&mut core, session).ended = true;
    let mut environment = environment();
    // a terminal of no size cannot be made, so the start fails before any attach
    environment.grid = (0, 0);
    let mut panes = Panes::new(environment, Arc::new(|_, _| {}));
    show_scratch(&mut core, session, "exec cat");
    let identity = session_mut(&mut core, session).scratch_identity.unwrap();
    assert!(core.scratch_seed(identity, None, false).is_some_and(|seed| seed.live));

    panes.sync(&mut core);

    assert!(panes.is_empty());
    let found = session_mut(&mut core, session);
    assert!(!found.scratch_active);
    assert!(!found.scratch_surface.is_present());
    core.finish_pane_ends();
    assert!(host.kills().is_empty());
}

/// A scratch command sent with the attach intent (`session scratch on --command … --attach-pending`) starts a live
/// session whose program waits for a viewer; the mark goes with that one start, and an unmarked scratch runs at once.
#[cfg(unix)]
#[test]
fn a_scratch_the_attach_intent_marked_holds_its_program_once() {
    let resources = tempfile::tempdir().unwrap();
    let integration = resources.path().join("shell-integration/zsh");
    std::fs::create_dir_all(&integration).unwrap();
    std::fs::write(integration.join(".zshenv"), "").unwrap();
    let (mut core, session, _host) = scratch_core_with(ngterm_core::live::support::Inputs {
        executable: PathBuf::from("/bin/sh"),
        login_shell: Some("/bin/zsh".to_owned()),
        resources_dir: Some(resources.path().to_path_buf()),
        state_dir: resources.path().join("state"),
        ..ngterm_core::live::support::Inputs::default()
    });
    let slot = ScratchSlot {
        window: core.library().window_id_for_session(session).unwrap(),
        workspace: Uuid::nil(),
        session,
        token: None,
    };
    let held = |core: &mut Core| {
        let (_, command, seed) = super::scratch_start(core, &slot).unwrap();
        assert_eq!(command.as_deref(), Some("codex"));
        seed.and_then(|seed| seed.attach).expect("a live attach").hold
    };
    show_scratch(&mut core, session, "codex");
    session_mut(&mut core, session).scratch_attach_hold = true;
    assert!(held(&mut core));
    assert!(!session_mut(&mut core, session).scratch_attach_hold);
    show_scratch(&mut core, session, "codex");
    assert!(!held(&mut core));
}

/// The sync before a catalog refresh returns once each live terminal it started had its first attach answered
/// (module docs): here the session executable cannot serve, so the answer is the attach's failure.
#[cfg(unix)]
#[test]
fn a_catalog_sync_returns_once_its_live_terminals_first_attach_is_answered() {
    let resources = tempfile::tempdir().unwrap();
    let integration = resources.path().join("shell-integration/zsh");
    std::fs::create_dir_all(&integration).unwrap();
    std::fs::write(integration.join(".zshenv"), "").unwrap();
    let (mut core, session, _host) = scratch_core_with(ngterm_core::live::support::Inputs {
        executable: PathBuf::from("/bin/sh"),
        login_shell: Some("/bin/zsh".to_owned()),
        resources_dir: Some(resources.path().to_path_buf()),
        state_dir: resources.path().join("state"),
        ..ngterm_core::live::support::Inputs::default()
    });
    session_mut(&mut core, session).ended = true;
    let mut panes = Panes::new(environment(), Arc::new(|_, _| {}));
    show_scratch(&mut core, session, "exec cat");

    panes.prepare_catalog(&mut core);

    let token = scratch_token(&core, session).unwrap();
    let surface = scratch_surface(&panes, session, &token);
    let pane = surface.0.pane.borrow().clone().expect("the live terminal started");
    assert!(pane.wait_first_attach(std::time::Duration::ZERO));
    assert!(surface.live_session_answered());
    assert!(
        panes.take_unsettled(),
        "the mount changed the model, which the caller settles"
    );
    assert!(!panes.take_unsettled());
    panes.teardown_all();
}

/// The sync before a catalog refresh waits for the live terminals' first attaches no longer than its bound: here a
/// session server accepts the attach and never answers it.
#[cfg(unix)]
#[test]
fn a_catalog_sync_gives_up_on_a_daemon_that_never_answers() {
    let resources = tempfile::tempdir().unwrap();
    let integration = resources.path().join("shell-integration/zsh");
    std::fs::create_dir_all(&integration).unwrap();
    std::fs::write(integration.join(".zshenv"), "").unwrap();
    let state_dir = resources.path().join("state");
    let silent = ngterm_session::endpoint::Endpoint::new(ngterm_core::live::socket_directory(&state_dir))
        .bind()
        .unwrap();
    let (mut core, session, _host) = scratch_core_with(ngterm_core::live::support::Inputs {
        executable: PathBuf::from("/bin/sh"),
        login_shell: Some("/bin/zsh".to_owned()),
        resources_dir: Some(resources.path().to_path_buf()),
        state_dir,
        ..ngterm_core::live::support::Inputs::default()
    });
    session_mut(&mut core, session).ended = true;
    let mut panes = Panes::new(environment(), Arc::new(|_, _| {}));
    panes.daemon_wait = std::time::Duration::from_millis(200);
    show_scratch(&mut core, session, "exec cat");

    let started = Instant::now();
    panes.prepare_catalog(&mut core);

    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    let token = scratch_token(&core, session).unwrap();
    let surface = scratch_surface(&panes, session, &token);
    let pane = surface.0.pane.borrow().clone().expect("the live terminal started");
    assert!(
        !pane.wait_first_attach(std::time::Duration::ZERO),
        "the silent server answered"
    );
    assert!(surface.is_live_session());
    assert!(!surface.live_session_answered());
    panes.teardown_all();
    drop(silent);
}
