//! What a pane runs (ported from the GTK build's `deck.rs` spec tests) and what its terminal's events report.

use std::path::PathBuf;

use ngterm_core::model::{NewSession, WindowLibrary};
use ngterm_term::{ExitStatus, PaneEvent};

use super::*;

/// A pane program that prints nothing of its own and runs until its input ends, the terminal echoing what is typed:
/// `cat` (`/bin/sh -c 'exec cat'`), and on Windows `findstr`, which reads its input line by line in the console's
/// line mode and repeats every line.
pub(crate) fn idle_program() -> ngterm_term::PaneCommand {
    if cfg!(windows) {
        ngterm_term::PaneCommand::new("findstr.exe").args(["/R", "^"])
    } else {
        ngterm_term::PaneCommand::new("/bin/sh").arg("-c").arg("exec cat")
    }
}

/// What ends [`idle_program`]'s input when typed: Ctrl+D, and on Windows Ctrl+Z and Enter.
pub(crate) const IDLE_EOF: &[u8] = if cfg!(windows) { b"\x1a\r" } else { b"\x04" };

/// [`idle_program`] with the inherited `NGTERM_*`/`AGTERM_*` variables removed.
pub(crate) fn idle_command() -> ngterm_term::PaneCommand {
    let mut command = idle_program();
    for (key, _) in std::env::vars_os() {
        let name = key.to_string_lossy();
        if name.starts_with("NGTERM_") || name.starts_with("AGTERM_") {
            command = command.env_remove(key);
        }
    }
    command
}

fn context() -> PaneContext {
    PaneContext {
        socket: "/tmp/a.sock".to_owned(),
        program_version: "1.2.3".to_owned(),
    }
}

#[test]
fn remote_clipboard_destination_follows_both_session_panes() {
    let mut session = Session::new(ngterm_core::model::SessionSeed {
        initial_cwd: "/srv".to_owned(),
        remote_host: Some("user@remote".to_owned()),
        split_pane_identity: Some(Uuid::new_v4()),
        ..ngterm_core::model::SessionSeed::default()
    });
    let (window, workspace) = (Uuid::new_v4(), Uuid::new_v4());
    for spec in [
        PaneSpec::left(window, workspace, &session),
        PaneSpec::split(window, workspace, &session).unwrap(),
    ] {
        assert_eq!(spec.terminal_spec().remote_host.as_deref(), Some("user@remote"));
        assert_eq!(
            spec.env(&context())
                .get(ngterm_core::attach_bridge::VARIABLE)
                .map(String::as_str),
            None
        );
    }
    // Scratch panes run a local shell even when the session was attached from another machine.
    assert_eq!(
        PaneSpec::scratch(window, workspace, &mut session, "/local/home", None, None)
            .terminal_spec()
            .remote_host,
        None
    );
}

#[test]
fn a_remote_windows_server_scratch_takes_no_local_start_directory() {
    let mut session = Session::new(ngterm_core::model::SessionSeed {
        initial_cwd: "/srv".to_owned(),
        remote_host: Some("box".to_owned()),
        ..ngterm_core::model::SessionSeed::default()
    });
    session.catalog_scratch = Some(ngterm_core::model::CatalogScratchMark {
        identity: Uuid::new_v4(),
        shown: true,
    });
    let _ = PaneSpec::scratch(Uuid::new_v4(), Uuid::new_v4(), &mut session, "/local/home", None, None);
    assert_eq!(session.scratch_cwd, None);
}

#[test]
fn only_a_scratch_on_the_origin_pastes_to_the_origin() {
    let mut session = Session::new(ngterm_core::model::SessionSeed {
        initial_cwd: "/srv".to_owned(),
        remote_host: Some("box".to_owned()),
        ..ngterm_core::model::SessionSeed::default()
    });
    let (window, workspace) = (Uuid::new_v4(), Uuid::new_v4());
    let local = PaneSpec::scratch(window, workspace, &mut session, "/home/u", Some("top".to_owned()), None);
    assert_eq!(local.terminal_spec().remote_host, None);
    session.catalog_scratch = Some(ngterm_core::model::CatalogScratchMark {
        identity: Uuid::new_v4(),
        shown: true,
    });
    let origin = PaneSpec::scratch(window, workspace, &mut session, "/home/u", Some("top".to_owned()), None);
    assert_eq!(origin.terminal_spec().remote_host.as_deref(), Some("box"));
    assert!(
        !origin.launch(&context()).remote,
        "a scratch's command is no remote attach"
    );
}

/// A window of one workspace holding three sessions, the first selected.
pub(crate) fn three_sessions() -> (WindowLibrary, Uuid, Vec<Uuid>) {
    let mut library = WindowLibrary::seeded("/home/u");
    let window = library.active_window_id().unwrap();
    let store = library.store_mut(window).unwrap();
    let workspace = store.workspaces()[0].id();
    let first = store.sessions().next().unwrap().id();
    let second = store.add_session(workspace, NewSession::at_cwd("/srv")).unwrap();
    let third = store
        .add_session(
            workspace,
            NewSession {
                command: Some("htop".to_owned()),
                wait: true,
                select: false,
                ..NewSession::at_cwd("/var")
            },
        )
        .unwrap();
    store.select_session(Some(first));
    (library, window, vec![first, second, third])
}

#[test]
fn the_page_env_names_the_session_its_window_workspace_and_pane() {
    let (library, window, ids) = three_sessions();
    let store = library.store(window).unwrap();
    let workspace = store.workspaces()[0].id();
    for id in ids {
        let spec = PaneSpec::primary(window, store, id).unwrap();
        let session = store.session(id).unwrap();
        let env = spec.env(&context());
        assert_eq!(env["NGTERM_SESSION_ID"], pane_env::uuid_string(id));
        assert_eq!(env["NGTERM_WINDOW_ID"], pane_env::uuid_string(window));
        assert_eq!(env["NGTERM_WORKSPACE_ID"], pane_env::uuid_string(workspace));
        assert_eq!(env["NGTERM_PANE"], "left");
        assert_eq!(env["NGTERM_PANE_ID"], pane_env::uuid_string(session.pane_identity));
        assert_eq!(spec.token, env["NGTERM_PANE_ID"]);
        assert_eq!(env["NGTERM_SOCKET"], "/tmp/a.sock");
        assert_eq!(env["TERM_PROGRAM"], "ngterm");
        assert_eq!(env["TERM_PROGRAM_VERSION"], "1.2.3");
    }
}

#[test]
fn a_session_pane_launches_its_own_command_in_its_cwd_once_seeded() {
    let (library, window, ids) = three_sessions();
    let store = library.store(window).unwrap();
    for id in ids {
        let spec = PaneSpec::primary(window, store, id).unwrap();
        let session = store.session(id).unwrap();
        let launch = spec.launch(&context());
        assert_eq!(launch.working_directory, Some(PathBuf::from(session.effective_cwd())));
        assert_eq!(launch.command, session.launch.command);
        assert_eq!(launch.wait_after_command, session.launch.wait);
        assert!(
            launch
                .env
                .iter()
                .any(|(key, value)| key == "NGTERM_PANE_ID" && *value == spec.token)
        );
        assert!(spec.gated(), "a session pane waits for its seed");
    }
}

#[test]
fn a_session_outside_the_tree_has_no_page_spec() {
    let (library, window, _) = three_sessions();
    assert_eq!(
        PaneSpec::primary(window, library.store(window).unwrap(), Uuid::new_v4()),
        None
    );
}

#[test]
fn the_split_pane_runs_in_its_own_cwd_with_its_identity_and_command() {
    let (mut library, window, ids) = three_sessions();
    let store = library.store_mut(window).unwrap();
    let workspace = store.workspaces()[0].id();
    assert_eq!(
        PaneSpec::split(window, workspace, store.session(ids[0]).unwrap()),
        None,
        "no split yet"
    );
    store.set_split_visibility(ids[0], true, None);
    let session = store.session_mut(ids[0]).unwrap();
    session.split_cwd = Some("/srv/right".to_owned());
    session.split_launch.command = Some("htop".to_owned());
    session.split_launch.wait = true;
    let session = store.session(ids[0]).unwrap();
    let spec = PaneSpec::split(window, workspace, session).unwrap();
    let env = spec.env(&context());
    assert_eq!(env["NGTERM_PANE"], "right");
    let identity = pane_env::uuid_string(session.split_pane_identity.unwrap());
    assert_eq!(env["NGTERM_PANE_ID"], identity);
    assert_eq!(spec.token, identity);
    let launch = spec.launch(&context());
    assert_eq!(launch.working_directory, Some(PathBuf::from("/srv/right")));
    assert_eq!(launch.command.as_deref(), Some("htop"));
    assert!(launch.wait_after_command);
    assert_eq!(
        PaneSpec::of_token(window, store, ids[0], &identity),
        None,
        "no terminal carries the token yet"
    );
    store
        .session_mut(ids[0])
        .unwrap()
        .split_surface
        .replace(Box::new(ngterm_host::fakes::FakeSurface::new(identity.clone())));
    assert_eq!(
        PaneSpec::of_token(window, store, ids[0], &identity),
        Some(spec),
        "a replacement inherits the pane's own spec"
    );
}

#[test]
fn remote_pane_launches_start_in_the_origins_directory_only_when_it_exists_here() {
    let here = tempfile::tempdir().unwrap();
    let missing = here.path().join("only-on-remote");
    let home = ngterm_core::paths::home_dir(&ngterm_core::paths::ProcessEnv).unwrap();
    let (window, workspace) = (Uuid::new_v4(), Uuid::new_v4());
    for (origin, expected) in [(here.path(), here.path()), (&missing, home.as_path())] {
        let mut session = Session::new(ngterm_core::model::SessionSeed {
            initial_cwd: origin.to_string_lossy().into_owned(),
            remote_host: Some("buildbox".to_owned()),
            split_pane_identity: Some(Uuid::new_v4()),
            ..ngterm_core::model::SessionSeed::default()
        });
        session.report_pwd(false, "/only/on/remote/left");
        session.report_pwd(true, "/only/on/remote/right");
        for spec in [
            PaneSpec::left(window, workspace, &session),
            PaneSpec::split(window, workspace, &session).unwrap(),
        ] {
            assert_eq!(spec.launch(&context()).working_directory.as_deref(), Some(expected));
        }
    }
}

#[test]
fn each_scratch_terminal_gets_a_fresh_token_unless_it_runs_live() {
    let (mut library, window, ids) = three_sessions();
    let store = library.store_mut(window).unwrap();
    let workspace = store.workspaces()[0].id();
    let session = store.session_mut(ids[1]).unwrap();
    let first = PaneSpec::scratch(
        window,
        workspace,
        session,
        "/local/home",
        Some("lazygit".to_owned()),
        None,
    );
    assert_eq!(first.command.as_deref(), Some("lazygit"));
    let env = first.env(&context());
    assert_eq!(env["NGTERM_PANE"], "scratch");
    assert_eq!(env["NGTERM_PANE_ID"], first.token);
    assert_eq!(first.cwd, "/srv");
    assert_eq!(session.scratch_cwd.as_deref(), Some("/srv"));
    assert!(!first.wait && !first.gated(), "the scratch starts from its spec");
    let second = PaneSpec::scratch(window, workspace, session, "/local/home", None, None);
    assert_ne!(second.token, first.token);
    let identity = Uuid::new_v4();
    let live = PaneSpec::scratch(window, workspace, session, "/local/home", None, Some(identity));
    assert_eq!(
        live.token,
        ngterm_core::pane_env::uuid_string(identity),
        "a Live scratch carries its live session"
    );
    assert_eq!(live.env(&context())["NGTERM_PANE_ID"], live.token);
}

#[test]
fn a_replacement_of_the_scratch_keeps_its_token_and_directory_and_runs_no_command() {
    let (mut library, window, ids) = three_sessions();
    let store = library.store_mut(window).unwrap();
    let token = ngterm_core::pane_env::uuid_string(Uuid::new_v4());
    let session = store.session_mut(ids[1]).unwrap();
    session
        .scratch_surface
        .replace(Box::new(ngterm_host::fakes::FakeSurface::new(&token)));
    session.scratch_cwd = Some("/scratch".to_owned());
    let spec = PaneSpec::of_token(window, store, ids[1], &token).expect("the scratch's spec");
    assert_eq!(spec.pane, StatusPane::Scratch);
    assert_eq!(spec.token, token);
    assert_eq!(spec.cwd, "/scratch");
    assert_eq!(spec.command, None);
    assert_eq!(spec.remote_host, None);

    let workspace = store.workspaces()[0].id();
    let remote = store
        .add_session(
            workspace,
            NewSession {
                remote_host: Some("box".to_owned()),
                ..NewSession::at_cwd("/srv")
            },
        )
        .unwrap();
    store
        .session_mut(remote)
        .unwrap()
        .scratch_surface
        .replace(Box::new(ngterm_host::fakes::FakeSurface::new(&token)));
    let local = PaneSpec::of_token(window, store, remote, &token).expect("the scratch's spec");
    assert_eq!(local.remote_host, None, "a remote row's own scratch runs here");
    store.session_mut(remote).unwrap().catalog_scratch = Some(ngterm_core::model::CatalogScratchMark {
        identity: Uuid::new_v4(),
        shown: true,
    });
    let origin = PaneSpec::of_token(window, store, remote, &token).expect("the scratch's spec");
    assert_eq!(
        origin.remote_host.as_deref(),
        Some("box"),
        "an origin scratch attached again"
    );
}

#[test]
fn a_scratch_records_its_local_start_directory_before_any_pwd_report() {
    let home = tempfile::tempdir().unwrap();
    let local = home.path().to_string_lossy().into_owned();
    let missing = home.path().join("only-on-remote").to_string_lossy().into_owned();
    let (window, workspace) = (Uuid::new_v4(), Uuid::new_v4());
    for remote in [None, Some("box".to_owned())] {
        let mut session = Session::new(ngterm_core::model::SessionSeed {
            initial_cwd: "/start".to_owned(),
            remote_host: remote.clone(),
            ..ngterm_core::model::SessionSeed::default()
        });
        for reported in [&local, &missing] {
            session.set_current_cwd(reported);
            let spec = PaneSpec::scratch(window, workspace, &mut session, &local, None, None);
            let expected = if remote.is_some() { &local } else { reported };
            assert_eq!(&spec.cwd, expected);
            assert_eq!(session.scratch_cwd.as_ref(), Some(expected));
            assert_eq!(spec.launch(&context()).working_directory, Some(PathBuf::from(expected)));
            assert_eq!(session.effective_cwd(), reported);
        }
    }
}

#[test]
fn a_seed_runs_over_the_panes_own_environment() {
    let (library, window, ids) = three_sessions();
    let spec = PaneSpec::primary(window, library.store(window).unwrap(), ids[0]).unwrap();
    let seed = LaunchSeed {
        shell_profile: None,
        command: Some("ngterm-session attach x".to_owned()),
        initial_input: Some(ngterm_core::command_restore::PaneInput::Line("ls".to_owned())),
        wait_after_command: false,
        env: vec![
            ("NGTERM_LIVE_DIR".to_owned(), "/tmp/z".to_owned()),
            ("NGTERM_PANE".to_owned(), "over".to_owned()),
        ],
        live: true,
        runs_command: false,
        attach: None,
        remote: false,
        legacy_keys: false,
        mirror: false,
    };
    let launch = spec.seeded(&seed, &context());
    assert_eq!(launch.command.as_deref(), Some("ngterm-session attach x"));
    assert_eq!(
        launch.initial_input,
        Some(ngterm_core::command_restore::PaneInput::Line("ls".to_owned()))
    );
    let value = |key: &str| {
        launch
            .env
            .iter()
            .find(|(known, _)| known == key)
            .map(|(_, value)| value.as_str())
    };
    assert_eq!(value("NGTERM_LIVE_DIR"), Some("/tmp/z"));
    assert_eq!(value("NGTERM_PANE"), Some("over"), "the seed's variables win");
    assert_eq!(value("NGTERM_SESSION_ID").map(str::len), Some(36));
}

fn exited(held: bool) -> TerminalEvent {
    TerminalEvent::Pane(PaneEvent::Exited(ExitStatus {
        code: 0,
        unknown: false,
        signal: None,
        held,
    }))
}

#[test]
fn a_progress_event_reports_its_state_and_a_removal_ends_it() {
    let progress = |progress| {
        let event = TerminalEvent::Pane(PaneEvent::Progress(progress));
        report(&event, Ran::default(), "box", 12.0, false)
    };
    assert_eq!(
        progress(ngterm_term::Progress::Set(42)),
        [Report::Progress(Some(PaneProgress {
            state: ngterm_core::model::progress::ProgressState::Set,
            percent: Some(42),
        }))]
    );
    assert_eq!(progress(ngterm_term::Progress::Remove), [Report::Progress(None)]);
}

#[test]
fn a_command_mark_reports_to_its_pane() {
    let mark = ngterm_core::model::CommandMark::Ended(Some(143));
    let event = TerminalEvent::Pane(PaneEvent::Command(mark));
    assert_eq!(
        report(&event, Ran::default(), "box", 12.0, false),
        [Report::Pane(PaneReport::Command(mark))]
    );
}

#[test]
fn a_pane_events_report_what_the_gtk_build_routed() {
    let shell = Ran::default();
    let command = Ran { command: true };
    let title = TerminalEvent::Pane(PaneEvent::Title("vim".to_owned()));
    assert_eq!(
        report(&title, shell, "box", 12.0, false),
        [Report::Pane(PaneReport::Title("vim".to_owned()))]
    );
    let pwd = TerminalEvent::Pane(PaneEvent::Pwd("file://box/srv/a%20b".to_owned()));
    assert_eq!(
        report(&pwd, shell, "box", 12.0, false),
        [Report::Pane(PaneReport::Pwd("/srv/a b".to_owned()))]
    );
    let foreign = TerminalEvent::Pane(PaneEvent::Pwd("file://elsewhere/srv".to_owned()));
    assert!(
        report(&foreign, shell, "box", 12.0, false).is_empty(),
        "a foreign host is ignored"
    );
    assert_eq!(
        report(&exited(false), shell, "box", 12.0, false),
        [Report::Exited(ProgramEnd::Exited(0))]
    );
    assert_eq!(
        report(&exited(true), shell, "box", 12.0, false),
        [Report::ShellHeld],
        "a held login shell waits for a key, its progress over"
    );
    assert_eq!(
        report(&exited(true), command, "box", 12.0, false),
        [Report::Held],
        "a held command is reported held, whether its launch or the config's wait-after-command held it"
    );
    assert_eq!(
        report(&exited(false), command, "box", 12.0, false),
        [Report::Exited(ProgramEnd::Exited(0))]
    );
    assert_eq!(
        report(&TerminalEvent::FontSize, shell, "box", 13.5, false),
        [Report::FontSize(13.5)]
    );
    assert_eq!(
        report(&TerminalEvent::StartSearch(String::new()), shell, "box", 12.0, false),
        [Report::Search(SearchReport::Started(None))]
    );
    assert_eq!(
        report(&TerminalEvent::StartSearch("x".to_owned()), shell, "box", 12.0, false),
        [Report::Search(SearchReport::Started(Some("x".to_owned())))]
    );
    assert_eq!(
        report(
            &TerminalEvent::Pane(PaneEvent::SearchTotal(Some(3))),
            shell,
            "box",
            12.0,
            false
        ),
        [Report::Search(SearchReport::Total(Some(3)))]
    );
    assert_eq!(
        report(
            &TerminalEvent::OpenUrl {
                url: "https://x.dev".to_owned(),
                intent: ngterm_core::link_policy::ClickIntent::Browser,
                kind: LinkKind::Osc8
            },
            shell,
            "box",
            12.0,
            false
        ),
        [Report::OpenUrl {
            url: "https://x.dev".to_owned(),
            intent: ngterm_core::link_policy::ClickIntent::Browser,
            kind: LinkKind::Osc8
        }]
    );
    assert!(report(&TerminalEvent::Pane(PaneEvent::Bell), shell, "box", 12.0, false).is_empty());
}

#[test]
fn only_a_hovered_session_link_asks_the_model_to_name_its_session() {
    let shell = Ran::default();
    let id = "00000000-0000-0000-0000-000000000007";
    for (url, asks) in [
        (Some(format!("ngterm://session/{id}")), true),
        (Some(format!("agterm://session/{id}")), true),
        (Some(format!("ngterm://session/{id}x")), false),
        (Some("https://example.com/".to_owned()), false),
        (None, false),
    ] {
        let reports = report(&TerminalEvent::LinkHover(url.clone()), shell, "box", 12.0, false);
        let expected = if asks { vec![Report::LinkHover] } else { Vec::new() };
        assert_eq!(reports, expected, "{url:?}");
    }
}

#[test]
fn an_exit_tells_the_model_whether_a_shutdown_can_have_ended_the_program() {
    let end = |signal: Option<&str>| {
        let event = TerminalEvent::Pane(PaneEvent::Exited(ExitStatus {
            code: 1,
            unknown: false,
            signal: signal.map(str::to_owned),
            held: false,
        }));
        report(&event, Ran::default(), "box", 12.0, false).remove(0)
    };
    assert_eq!(end(Some("Hangup")), Report::Exited(ProgramEnd::Stopped));
    assert_eq!(end(None), Report::Exited(ProgramEnd::Exited(1)));
    assert_eq!(end(None).of_lost_session(), Report::Exited(ProgramEnd::Stopped));
    assert_eq!(Report::Held.of_lost_session(), Report::Held);
}

#[test]
fn a_key_on_a_lead_covered_pane_is_not_a_keystroke() {
    let shell = Ran::default();
    let key = TerminalEvent::Keystroke(StatusKeystroke::Interrupt);
    assert_eq!(
        report(&key, shell, "box", 12.0, false),
        [Report::Keystroke(StatusKeystroke::Interrupt)]
    );
    assert!(
        report(&key, shell, "box", 12.0, true).is_empty(),
        "the takeover key is neither user activity nor a status clear"
    );
    // a cover hides only the takeover key: the pane's other events still report
    assert_eq!(
        report(&exited(false), shell, "box", 12.0, true),
        [Report::Exited(ProgramEnd::Exited(0))]
    );
}

use ngterm_core::{Core, CoreConfig, CoreState};
use ngterm_host::{MainLoop, MainLoopClosed, MainTask};
use std::sync::Mutex;
use std::time::Duration;

#[derive(Default)]
struct Posted(Mutex<Vec<MainTask<AppState>>>);

impl MainLoop<AppState> for Posted {
    fn post(&self, task: MainTask<AppState>) -> Result<(), MainLoopClosed> {
        self.0.lock().unwrap().push(task);
        Ok(())
    }
    fn post_after(&self, _: Duration, task: MainTask<AppState>) -> Result<(), MainLoopClosed> {
        self.post(task)
    }
}

#[test]
fn search_selection_and_notifications_keep_their_report_payloads() {
    let event = TerminalEvent::Pane(PaneEvent::SearchSelected(Some(2)));
    assert_eq!(
        report(&event, Ran::default(), "host", 12., false),
        [Report::Search(SearchReport::Selected(Some(2)))]
    );
    let event = TerminalEvent::Pane(PaneEvent::Notification {
        title: "Title".into(),
        body: "Body".into(),
    });
    assert_eq!(
        report(&event, Ran::default(), "host", 12., false),
        [Report::Notification {
            title: "Title".into(),
            body: "Body".into()
        }]
    );
}

#[test]
fn queued_font_and_search_reports_update_the_addressed_pane() {
    let (mut library, window, ids) = three_sessions();
    let id = ids[0];
    let token = "font-report-pane";
    library
        .store_mut(window)
        .unwrap()
        .session_mut(id)
        .unwrap()
        .surface
        .replace(Box::new(ngterm_host::fakes::FakeSurface::new(token)));
    let mut state = AppState::new(Core::new(
        CoreConfig {
            app: ngterm_proto::AppIdentity::from_recorded("1.2.3", None),
            capabilities: Vec::new(),
        },
        CoreState {
            library,
            ..CoreState::default()
        },
    ));
    let queue = Arc::new(Posted::default());
    let main_loop: Arc<dyn MainLoop<AppState>> = queue.clone();
    let poster = Arc::downgrade(&main_loop);
    for report in [
        Report::FontSize(17.5),
        Report::Search(SearchReport::Started(Some("needle".into()))),
        Report::Search(SearchReport::Total(Some(4))),
        Report::Search(SearchReport::Selected(Some(2))),
    ] {
        post_report(
            &poster,
            id,
            token,
            report,
            crate::state::NotifyFocus::default(),
            &ExitClaim::default(),
        );
    }
    for task in std::mem::take(&mut *queue.0.lock().unwrap()) {
        task(&mut state);
    }
    let session = state.core.library().store(window).unwrap().session(id).unwrap();
    assert_eq!(session.font_size, Some(17.5));
    assert!(session.search.active);
    assert_eq!(session.search.total, Some(4));
    assert_eq!(session.search.selected, Some(2));
}

/// A copy that ended after its terminal went away still reaches its row: a progress panel opened over it closes.
#[test]
fn a_paste_sink_ends_the_copy_over_its_row() {
    let (library, window, ids) = three_sessions();
    let id = ids[0];
    let mut state = AppState::new(Core::new(
        CoreConfig {
            app: ngterm_proto::AppIdentity::from_recorded("1.2.3", None),
            capabilities: Vec::new(),
        },
        CoreState {
            library,
            ..CoreState::default()
        },
    ));
    let bodies = tempfile::tempdir().unwrap();
    state.core.set_hud_body_dir(bodies.path().to_path_buf());
    let copying = ngterm_core::paste_transfer::PasteNotice::Copying {
        host: "me@box".to_owned(),
    };
    assert!(state.core.paste_notice(id, 9, &copying));
    let hud = |state: &AppState| {
        let store = state.core.library().store(window).unwrap();
        store.session(id).unwrap().overlay.hud_active()
    };
    assert!(hud(&state));

    let queue = Arc::new(Posted::default());
    let main_loop: Arc<dyn MainLoop<AppState>> = queue.clone();
    let sink = paste_sink(&Arc::downgrade(&main_loop), id);
    sink(9, ngterm_core::paste_transfer::PasteNotice::Done);
    for task in std::mem::take(&mut *queue.0.lock().unwrap()) {
        task(&mut state);
    }
    assert!(!hud(&state));
}
