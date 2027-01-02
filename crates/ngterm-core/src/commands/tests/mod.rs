//! The command handlers driven through [`Core::dispatch`] over a seeded window library; no surfaces needed. Error
//! strings are asserted in full, dynamic parts included.

mod accept_files;
mod actions;
mod agent;
mod ask;
mod ask_form;
mod attach_intent;
mod attach_remote;
mod attached_forward;
mod attached_forward_rows;
mod attached_leads;
mod attached_recent;
mod attention_nav;
mod auto_follow;
mod background;
mod browser_open;
mod catalog_origin;
mod catalog_receipts;
mod catalog_served;
mod catalog_windows;
mod checked_close;
mod clicked_documents;
mod clicked_page;
mod companion_convert;
mod companion_duplicate;
mod companion_lists;
mod companion_move;
mod companion_pages;
mod companion_promote;
mod companions;
mod config_browser;
mod content_pages;
mod dashboard;
mod document_pages;
mod escape_viewer;
mod events;
mod font;
mod foreground_autosave;
mod forwarded_clicks;
mod headless;
mod held_interactions;
mod hidden_splits;
mod hooks;
mod hud;
mod keymap;
mod keymap_opener;
mod lead_saves;
mod link_forwards;
mod live;
mod live_capture;
mod live_listing;
mod live_scratch;
mod live_scratch_desktop;
mod markdown_links;
mod markdown_rows;
mod messages;
mod metadata;
mod moves;
mod open_work;
mod origin_rename;
mod origin_split_attach;
mod overlay;
mod overlay_log;
mod overlay_page;
mod overlay_points;
mod overlay_visibility;
mod page_restore;
mod page_serve;
mod page_serve_log;
mod page_sessions;
mod palette;
mod palette_editors;
mod pane_ends;
mod pane_focus;
mod panes;
mod paste_hud;
mod pdf_pages;
mod pending_journal;
mod phone_alerts;
mod phone_leads;
mod phone_pages;
mod pick;
mod progress;
mod progress_write;
mod question;
mod quick;
mod recent;
mod remote;
mod remote_agent;
mod remote_ask_form;
mod remote_companions;
mod remote_follow_companions;
mod remote_group;
mod remote_leads;
mod remote_mail;
mod remote_markdown_links;
mod remote_openers;
mod remote_page;
mod remote_page_routing;
mod remote_roles;
mod remote_session_new;
mod remote_text_pages;
mod remote_window;
mod replica_page;
mod respawn;
mod restart;
mod restart_follow;
mod restore;
mod restored_rows;
mod root;
mod session;
mod session_info;
mod session_picks;
mod shared_panes;
mod shutdown_rows;
mod sidebar;
mod snapshot_offers;
mod ssh_calls;
mod status_clears;
mod surface;
mod text_changes;
mod text_expand;
mod text_files;
mod text_pages;
mod text_search;
mod text_wrap;
mod theme;
mod tint;
mod unshown_panes;
mod update;
mod viewer;
mod viewer_input;
mod visits;
mod window;
mod workspace;

use ngterm_proto::command::SessionCmd;
use ngterm_proto::{AppIdentity, Args, Command, Request, Response};
use uuid::Uuid;

use crate::dispatch::Dispatched;
use crate::model::{AppStore, NewSession, WindowLibrary};
use crate::pane_env::uuid_string;
use crate::persist::AppSettings;
use crate::polls::Polls;
use crate::{Core, CoreConfig, CoreState};

/// A target no upper-case UUID can start with.
const UNKNOWN: &str = "zzz";

/// A fresh state directory with a short path: under `/tmp` on Unix (macOS' per-user temporary directory is long), in
/// the temporary directory on Windows, which has no `/tmp`.
fn short_tempdir() -> tempfile::TempDir {
    let mut builder = tempfile::Builder::new();
    builder.prefix("agt");
    #[cfg(unix)]
    let dir = builder.tempdir_in("/tmp");
    #[cfg(windows)]
    let dir = builder.tempdir();
    dir.unwrap()
}

/// Stops the clock of the exit capture of `core`, so a stall of the host cannot use up its budget.
fn stop_exit_clock(core: &mut Core) {
    let now = std::time::Instant::now();
    core.restore.exit_clock = crate::commands::relaunch::ExitClock(std::rc::Rc::new(move || now));
}

/// A core over `library` with `settings`, kept in memory.
fn core_over(library: WindowLibrary, settings: AppSettings) -> Core {
    Core::new(
        CoreConfig {
            app: AppIdentity::from_recorded("0.1.0", None),
            capabilities: Vec::new(),
        },
        CoreState {
            library,
            settings,
            persistence: None,
        },
    )
}

/// One open window whose first workspace holds its seeded session plus `extra` more, the last of them selected.
struct Fixture {
    core: Core,
    window: Uuid,
    workspace: Uuid,
    /// The first workspace's sessions in order.
    sessions: Vec<Uuid>,
    /// What [`Fixture::store`] reads once the window is closed.
    empty: AppStore,
}

impl Fixture {
    fn new(extra: usize) -> Self {
        Self::with_settings(extra, AppSettings::default())
    }

    fn with_settings(extra: usize, settings: AppSettings) -> Self {
        let mut library = WindowLibrary::new("/home/u");
        let window = library.new_window(None);
        let mut fixture = Self {
            core: core_over(library, settings),
            window,
            workspace: Uuid::nil(),
            sessions: Vec::new(),
            empty: AppStore::new(),
        };
        fixture.workspace = fixture
            .store()
            .workspaces()
            .first()
            .map_or(Uuid::nil(), crate::model::Workspace::id);
        for _ in 0..extra {
            fixture.add_session(fixture.workspace);
        }
        fixture.sessions = fixture.order(fixture.workspace);
        fixture
    }

    /// The window's store; an empty one once the window is closed.
    fn store(&self) -> &AppStore {
        self.core.library().store(self.window).unwrap_or(&self.empty)
    }

    fn store_mut(&mut self) -> Option<&mut AppStore> {
        self.core.library_mut().store_mut(self.window)
    }

    /// Appends a session at `/tmp` to `workspace`; nil when the workspace is gone.
    fn add_session(&mut self, workspace: Uuid) -> Uuid {
        self.store_mut()
            .and_then(|store| store.add_session(workspace, NewSession::at_cwd("/tmp")))
            .unwrap_or_else(Uuid::nil)
    }

    /// A new workspace with `sessions` sessions.
    fn add_workspace(&mut self, name: &str, sessions: usize) -> (Uuid, Vec<Uuid>) {
        let workspace = self
            .store_mut()
            .map_or_else(Uuid::nil, |store| store.add_workspace(name));
        let ids = (0..sessions).map(|_| self.add_session(workspace)).collect();
        (workspace, ids)
    }

    /// A workspace's session ids in order; empty when it is gone.
    fn order(&self, workspace: Uuid) -> Vec<Uuid> {
        self.store()
            .workspace(workspace)
            .map(|workspace| workspace.sessions.iter().map(crate::model::Session::id).collect())
            .unwrap_or_default()
    }

    fn selected(&self) -> Option<Uuid> {
        self.store().selected_session_id()
    }

    fn send(&mut self, cmd: Command, target: Option<&str>, args: Args) -> Response {
        send(&mut self.core, cmd, target, args)
    }

    fn session(&mut self, cmd: SessionCmd, target: Option<&str>, args: Args) -> Response {
        self.send(Command::Session(cmd), target, args)
    }
}

/// [`Core::dispatch`] with a limit on the polls of a command that waits.
fn send(core: &mut Core, cmd: Command, target: Option<&str>, args: Args) -> Response {
    let mut dispatched = core.begin(&Request {
        cmd,
        target: target.map(str::to_owned),
        args: Some(args),
    });
    let _in_place = core.live.listings.in_place();
    let mut polls = Polls::new("the command never settled");
    loop {
        match dispatched {
            Dispatched::Done(response) => return response,
            Dispatched::Pending { resume, .. } => {
                polls.again();
                dispatched = resume(core);
            }
        }
    }
}

/// What a table of commands does to its arguments, for [`args`].
type EditArgs = fn(&mut Args);

/// Args with `edit` applied.
fn args(edit: impl FnOnce(&mut Args)) -> Args {
    let mut args = Args::default();
    edit(&mut args);
    args
}

fn wire(id: Uuid) -> String {
    uuid_string(id)
}

/// The `id` a successful response names, parsed back; `None` for anything else.
fn answered_id(response: &Response) -> Option<Uuid> {
    let id = response.result.as_ref()?.get("id")?.as_str()?;
    response.ok.then(|| Uuid::parse_str(id).ok()).flatten()
}

/// The `affected` count of a successful response.
fn answered_affected(response: &Response) -> Option<i64> {
    response
        .ok
        .then(|| response.result.as_ref()?.get("affected")?.as_i64())
        .flatten()
}

/// The INFO and higher lines that `log_events` logs on this thread, without times, colors or targets.
fn logged(log_events: impl FnOnce()) -> String {
    // with one dispatcher alive, tracing turns off for good an event that a thread without it reaches first
    static SECOND: std::sync::LazyLock<tracing::Dispatch> =
        std::sync::LazyLock::new(|| tracing::Dispatch::new(tracing::subscriber::NoSubscriber::new()));
    std::sync::LazyLock::force(&SECOND);
    let log = tempfile::NamedTempFile::new().unwrap();
    let subscriber = tracing_subscriber::fmt()
        .without_time()
        .with_ansi(false)
        .with_target(false)
        .with_max_level(tracing::Level::INFO)
        .with_writer(std::sync::Mutex::new(log.reopen().unwrap()))
        .finish();
    tracing::subscriber::with_default(subscriber, log_events);
    std::fs::read_to_string(log.path()).unwrap()
}

fn failure(error: &str) -> Response {
    Response::failure(error)
}

#[test]
fn pane_parsers_preserve_their_distinct_wire_errors() {
    use crate::model::StatusPane;
    for (raw, expected) in [
        ("left", StatusPane::Left),
        ("right", StatusPane::Right),
        ("scratch", StatusPane::Scratch),
    ] {
        assert_eq!(super::parse_pane(Some(raw)), Ok(Some(expected)));
        assert_eq!(super::parse_surface_pane(Some(raw)), Ok(Some(expected)));
    }
    assert_eq!(super::parse_pane(None), Ok(None));
    assert_eq!(super::parse_surface_pane(None), Ok(None));
    assert_eq!(
        super::parse_pane(Some("bogus")).unwrap_err().to_string(),
        "--pane must be left, right, or scratch"
    );
    assert_eq!(
        super::parse_surface_pane(Some("bogus")).unwrap_err().to_string(),
        "invalid pane: bogus"
    );
}
