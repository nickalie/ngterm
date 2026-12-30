//! A remote window's page rows (upstream's `ControlServerCatalogPageTests` and the page cases of
//! `ControlServerRemoteActionsTests`): each row claims a view of its server's page and keeps it while the catalog lists
//! the row, and a page made from the window lives on the server.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::sync::Condvar;
use std::sync::atomic::AtomicUsize;

use ngterm_proto::RemotePeer;

use super::*;
use crate::html::{HtmlHost, HtmlNavigation, HtmlSource};
use crate::remote::catalog::page::CLAIM_PAUSE;
use crate::remote::page_channel::{ChannelLink, Permits};
use crate::remote::replica_page::{HelperKey, PageHelperLauncher};

const W: Uuid = Uuid::from_u128(0x2222_0000_0000_4000_8000_0000_0000_0001);
const ROW: Uuid = Uuid::from_u128(0x2222_0000_0000_4000_8000_0000_0000_0002);
const PAGE: Uuid = Uuid::from_u128(0x2222_0000_0000_4000_8000_0000_0000_0003);

/// The page id the fake server gives a page it makes.
pub(super) fn created_page() -> Uuid {
    PAGE
}

/// The `page-attach` calls the fake server answered and what it answers next; a held call waits for its release.
#[derive(Default)]
pub(super) struct Attaches {
    replies: Mutex<VecDeque<String>>,
    count: AtomicUsize,
    held: Mutex<bool>,
    released: Condvar,
    results: AtomicUsize,
}

impl Attaches {
    /// The answer to `line` when it attaches a page or reads a page's outcome.
    pub(super) fn answer(&self, line: &str) -> Option<RemoteCommandResult> {
        if line.contains("session overlay result --page") {
            self.results.fetch_add(1, Ordering::SeqCst);
            return Some(super::answer(&json!({"ok": true, "result": {
                "id": wire(PAGE), "pageOutcome": {"pageID": wire(PAGE), "outcome": "submitted", "value": "42"}
            }})));
        }
        if !line.contains("session overlay page-attach") {
            return None;
        }
        // each call takes its reply in the order it came, however the held calls are released
        let reply = self.replies.lock().unwrap().pop_front().unwrap_or_default();
        self.count.fetch_add(1, Ordering::SeqCst);
        let mut held = self.held.lock().unwrap();
        while *held {
            held = self.released.wait(held).unwrap();
        }
        drop(held);
        Some(RemoteCommandResult {
            status: 0,
            stdout: reply,
            stderr: String::new(),
        })
    }

    fn script(&self, replies: &[String]) {
        self.replies.lock().unwrap().extend(replies.iter().cloned());
    }

    fn hold(&self) {
        *self.held.lock().unwrap() = true;
    }

    fn release(&self) {
        *self.held.lock().unwrap() = false;
        self.released.notify_all();
    }

    fn count(&self) -> usize {
        self.count.load(Ordering::SeqCst)
    }
}

/// This machine's web views; `store_failure` is why the saved browser store cannot be used, and `asked` counts the
/// times the store was checked (a real host makes the store's profile on disk when it checks).
#[derive(Default)]
struct Host {
    store_failure: Option<String>,
    asked: Rc<Cell<usize>>,
}

impl HtmlHost for Host {
    fn persistent_store_failure(&self) -> Option<String> {
        self.asked.set(self.asked.get() + 1);
        self.store_failure.clone()
    }

    fn navigate(&self, _page: Uuid, _navigation: HtmlNavigation) -> Result<(), String> {
        Ok(())
    }
}

struct Helper;

impl ChannelLink for Helper {
    fn send(&self, _line: Vec<u8>) -> bool {
        true
    }

    fn stop(&self) {}
}

/// Starts the page channels' helpers, the next one failing when asked.
#[derive(Default)]
struct Launcher {
    launches: RefCell<Vec<(Vec<String>, HelperKey)>>,
    fail_next: Cell<bool>,
}

impl PageHelperLauncher for Launcher {
    fn launch(&self, argv: &[String], key: HelperKey, _permits: Arc<Permits>) -> Result<Box<dyn ChannelLink>, String> {
        if self.fail_next.replace(false) {
            return Err("ssh did not start".to_owned());
        }
        self.launches.borrow_mut().push((argv.to_vec(), key));
        Ok(Box::new(Helper))
    }
}

/// A remote window on a machine with web views and page helpers.
struct Pages {
    remote: Remote,
    launcher: Rc<Launcher>,
    clock: Rc<Cell<Instant>>,
}

impl Pages {
    fn new() -> Self {
        Self::built(|_| {})
    }

    /// [`Pages::new`], with `setup` run on the viewer before the window opens.
    fn built(setup: impl FnOnce(&mut Remote)) -> Self {
        Self::onto("box", setup)
    }

    fn onto(host: &str, setup: impl FnOnce(&mut Remote)) -> Self {
        let mut remote = Remote::new(&server_version());
        let clock = Rc::new(Cell::new(Instant::now()));
        let reading = Rc::clone(&clock);
        remote.fixture.core.remote.clock = Box::new(move || reading.get());
        remote.fixture.core.set_html_host(Box::new(Host::default()));
        setup(&mut remote);
        let launcher = Rc::new(Launcher::default());
        remote.fixture.core.set_page_helper_launcher(launcher.clone());
        remote.window = answered_id(&remote.open(host)).unwrap();
        remote.settle();
        Self {
            remote,
            launcher,
            clock,
        }
    }

    fn attaches(&self) -> &Attaches {
        &self.remote.runner.page_attaches
    }

    /// Shows the catalog at `rev`, its one workspace holding `sessions`.
    fn feed(&mut self, rev: i64, sessions: Vec<frames::CatalogSession>) {
        let mut catalog = snapshot(vec![workspace(W, "main", sessions)]);
        catalog.rev = rev;
        self.remote.snapshot(catalog);
    }

    /// Ticks the core more than one claim pause after the last tick, so each pause is over by the next tick. A
    /// connected window's server pings on each tick, so the jumps do not make its link go silent.
    fn tick(&mut self) {
        let now = self.clock.get() + CLAIM_PAUSE + Duration::from_secs(1);
        self.clock.set(now);
        let window = self.remote.window;
        if self.remote.fixture.core.remote_window_state(window) == Some(&CatalogState::Connected) {
            self.remote.frame(&CatalogFrame::Ping);
        }
        self.remote.fixture.core.remote_tick(now);
        self.remote.fixture.core.commit();
    }

    /// Ticks until `done` holds.
    fn until(&mut self, what: &str, mut done: impl FnMut(&mut Self) -> bool) {
        for _ in 0..400 {
            self.tick();
            if done(self) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("{what} never happened");
    }

    fn row(&self) -> Option<&Session> {
        self.remote
            .fixture
            .core
            .library()
            .store(self.remote.window)?
            .session(ROW)
    }

    fn page(&self) -> Option<&crate::html::HtmlOverlay> {
        self.row()?.overlay.page()
    }

    /// The reason the row shows in place of its page.
    fn failure(&self) -> Option<String> {
        match &self.page()?.source {
            HtmlSource::Unreadable { reason } => Some(reason.clone()),
            _ => None,
        }
    }

    fn shows_view(&self) -> bool {
        self.page().is_some_and(|page| page.replica_of.is_some())
    }

    /// Whether the row shows a view and `launches` channels started, no claim running.
    fn viewing(&self, launches: usize) -> bool {
        self.shows_view() && self.launches().len() == launches && !self.remote.fixture.core.catalog_wake().0
    }

    fn launches(&self) -> Vec<String> {
        self.launcher
            .launches
            .borrow()
            .iter()
            .map(|(argv, _)| argv.join(" "))
            .collect()
    }

    fn leases(&self) -> usize {
        self.remote
            .fixture
            .core
            .remote
            .viewer
            .catalogs
            .get(&self.remote.window)
            .and_then(|run| run.pool.as_ref())
            .map_or(0, |pool| pool.load().iter().sum())
    }

    fn close_channels(&mut self) {
        let keys: Vec<HelperKey> = self.launcher.launches.borrow().iter().map(|(_, key)| *key).collect();
        for key in keys {
            self.remote.fixture.core.page_helper_closed(key, "ssh ended");
        }
        self.remote.fixture.core.commit();
    }

    fn command(&mut self, cmd: Command, target: Option<&str>, edit: impl FnOnce(&mut Args)) -> Response {
        let response = self.remote.fixture.send(cmd, target, args(edit));
        self.remote.fixture.core.commit();
        response
    }
}

impl Drop for Pages {
    fn drop(&mut self) {
        self.attaches().release();
    }
}

fn page_row() -> frames::CatalogSession {
    let mut row = catalog::page_row();
    row.fields.id = ROW;
    row.fields.primary = ROW;
    row
}

fn handed(token: &str) -> String {
    json!({"ok": true, "result": {"id": wire(ROW), "companionPage": {
        "page": wire(Uuid::new_v4()), "token": token, "source": {"url": {"_0": "https://example.invalid/"}},
        "identity": "https://example.invalid", "chromeless": false, "javascript": false, "navigation": false,
        "browse": false, "persistent": false, "follow": false
    }}})
    .to_string()
}

/// Upstream's `testAPageRowShowsTheViewItClaimedFromItsServer`.
#[test]
fn a_page_row_shows_the_view_it_claimed_from_its_server() {
    let mut pages = Pages::new();
    let hello = pages.remote.link().0.borrow().sent[0].clone();
    assert_eq!(hello["hello"]["pageRows"], json!(true), "{hello}");
    pages.attaches().script(&[handed("t1")]);

    pages.feed(0, vec![page_row()]);
    pages.until("the view", |pages| pages.viewing(1));

    assert_eq!(pages.row().unwrap().content(), crate::model::SessionContent::Page);
    assert_eq!(pages.attaches().count(), 1);
    assert!(pages.launches()[0].contains("t1"), "{:?}", pages.launches());
    assert!(pages.launches()[0].contains("page-serve"));
}

#[test]
fn the_page_commands_of_a_window_onto_agterm_run_agtermctl() {
    let mut pages = Pages::onto("agterm:studio", |_| {});
    pages.attaches().script(&[handed("t1")]);
    pages.feed(0, vec![page_row()]);
    pages.until("the view", |pages| pages.viewing(1));
    let made = pages.command(Command::Session(SessionCmd::Page), Some(&wire(ROW)), |a| {
        a.url = Some("https://example.com/".to_owned());
    });
    assert!(made.ok, "{made:?}");
    let outcome = pages.command(Command::Session(SessionCmd::OverlayResult), None, |a| {
        a.page = Some(wire(PAGE));
    });
    assert!(outcome.ok, "{outcome:?}");

    let mut lines = pages.remote.runner.lines();
    lines.extend(pages.launches().iter().map(|line| line.replace(['\'', '\\'], "")));
    lines.retain(|line| line.contains("session overlay "));
    for words in ["page-attach", "page-serve", "open --page", "result --page"] {
        assert!(
            lines.iter().any(|line| line.contains(&format!("overlay {words}"))),
            "no {words}: {lines:#?}"
        );
    }
    lines.retain(|line| !line.contains("agtermctl session overlay "));
    assert!(lines.is_empty(), "{lines:#?}");
}

#[test]
fn a_page_of_a_remote_window_has_the_names_of_the_app_the_window_is_pinned_to() {
    for (host, app) in [("box", RemotePeer::Ngterm), ("agterm:studio", RemotePeer::Agterm)] {
        let mut pages = Pages::onto(host, |_| {});
        pages.attaches().script(&[handed("t1")]);
        pages.feed(0, vec![page_row()]);
        pages.until("the view", |pages| pages.viewing(1));
        assert_eq!(pages.page().unwrap().app, app, "{host}");
    }
}

#[test]
fn a_viewer_without_web_views_asks_for_no_page_rows() {
    let remote = Remote::opened(&server_version());
    let hello = remote.link().0.borrow().sent[0].clone();
    assert_eq!(hello["kind"], json!("hello"));
    assert!(hello["hello"].get("pageRows").is_none(), "{hello}");
}

/// Upstream's `testARefusedClaimIsTheRowsFailedPageAndIsNotTriedAgain`.
#[test]
fn a_refused_claim_is_the_rows_failed_page_and_is_not_tried_again() {
    let mut pages = Pages::new();
    let refused = json!({"ok": false, "error": "no such page"}).to_string();
    pages.attaches().script(&[refused]);

    pages.feed(0, vec![page_row()]);
    pages.until("the refusal", |pages| {
        pages.failure().is_some() && !pages.remote.fixture.core.catalog_wake().0
    });
    for _ in 0..5 {
        pages.tick();
        std::thread::sleep(Duration::from_millis(5));
    }

    assert_eq!(pages.failure().as_deref(), Some("no such page"));
    assert_eq!(pages.attaches().count(), 1);
    assert!(pages.launches().is_empty());
}

/// Upstream's `testAnUnreachableServerIsShownWhileTheClaimIsTriedAgain`.
#[test]
fn an_unreachable_server_is_shown_while_the_claim_is_tried_again() {
    let mut pages = Pages::new();
    pages.attaches().script(&[String::new(), handed("t2")]);

    pages.feed(0, vec![page_row()]);
    let mut shown_while_waiting = None;
    pages.until("the view", |pages| {
        if pages.attaches().count() == 1 && shown_while_waiting.is_none() {
            shown_while_waiting = pages.failure();
        }
        pages.viewing(1)
    });

    assert_eq!(shown_while_waiting.as_deref(), Some("box cannot be reached, retrying"));
    assert_eq!(pages.attaches().count(), 2);
}

/// Upstream's `testARowRemovedDuringItsClaimIsNeverShown`.
#[test]
fn a_row_removed_during_its_claim_is_never_shown() {
    let mut pages = Pages::new();
    pages.attaches().hold();
    pages.attaches().script(&[handed("t3")]);
    pages.feed(0, vec![page_row()]);
    pages.until("the claim", |pages| pages.attaches().count() == 1);

    pages.feed(1, Vec::new());
    pages.attaches().release();
    pages.until("the claim's end", |pages| !pages.remote.fixture.core.catalog_wake().0);

    assert!(pages.row().is_none());
    assert!(pages.launches().is_empty());
}

/// Upstream's `testARowReplacedDuringItsClaimIsClaimedAgainForTheNewRow`.
#[test]
fn a_row_replaced_during_its_claim_is_claimed_again_for_the_new_row() {
    let mut pages = Pages::new();
    pages.attaches().hold();
    pages.attaches().script(&[handed("stale"), handed("t4")]);
    pages.feed(0, vec![page_row()]);
    pages.until("the claim", |pages| pages.attaches().count() == 1);

    pages.feed(1, Vec::new());
    pages.feed(2, vec![page_row()]);
    pages.attaches().release();
    pages.until("the view", |pages| pages.viewing(1));

    assert_eq!(pages.attaches().count(), 2);
    assert!(pages.launches()[0].contains("t4"), "{:?}", pages.launches());
}

/// Upstream's `testClosingTheWindowStopsAClaimThatIsBeingRetried`.
#[test]
fn closing_the_window_stops_a_claim_that_is_being_retried() {
    let mut pages = Pages::new();
    pages.feed(0, vec![page_row()]);
    pages.until("the retry", |pages| pages.failure().is_some());
    assert_eq!(pages.attaches().count(), 1);

    let window = wire(pages.remote.window);
    let closed = pages.command(Command::Window(WindowCmd::Close), Some(&window), |_| {});
    assert!(closed.ok, "{closed:?}");
    for _ in 0..5 {
        pages.tick();
        std::thread::sleep(Duration::from_millis(5));
    }

    assert_eq!(pages.attaches().count(), 1);
    assert!(pages.launches().is_empty());
}

/// Upstream's `testADetachedPageRowEndsItsViewAndClaimsAnotherWhenReattached`.
#[test]
fn a_detached_page_row_ends_its_view_and_claims_another_when_reattached() {
    let mut pages = Pages::new();
    pages.attaches().script(&[handed("t7"), handed("t8")]);
    let baseline = pages.leases();
    pages.feed(0, vec![page_row()]);
    pages.until("the view", |pages| pages.viewing(1));
    let target = wire(ROW);

    let detached = pages.command(Command::Session(SessionCmd::Detach), Some(&target), |_| {});

    assert!(detached.ok, "{detached:?}");
    assert!(pages.row().is_none());
    assert_eq!(pages.leases(), baseline, "the view's channel was given back");
    let reattached = pages.command(Command::Session(SessionCmd::Reattach), Some(&target), |_| {});
    assert!(reattached.ok, "{reattached:?}");
    pages.until("the second view", |pages| pages.viewing(2));
    assert_eq!(pages.attaches().count(), 2);
    assert!(pages.launches()[1].contains("t8"), "{:?}", pages.launches());
    pages.command(Command::Session(SessionCmd::Detach), Some(&target), |_| {});
    assert_eq!(pages.leases(), baseline);
}

/// Upstream's `testNoClaimRunsBeforeItsSshConnectionIsUp`.
#[cfg(unix)]
#[test]
fn no_claim_runs_before_its_ssh_connection_is_up() {
    let mut pages = Pages::new();
    if pages.remote.fixture.core.remote.viewer.ssh_pool_root.is_none() {
        return;
    }
    pages.remote.runner.masters_down.store(true, Ordering::SeqCst);
    pages.attaches().script(&[handed("t10")]);

    pages.feed(0, vec![page_row()]);
    pages.until("the wait", |pages| pages.failure().is_some());

    assert_eq!(pages.attaches().count(), 0);
    assert_eq!(pages.failure().as_deref(), Some("box cannot be reached, retrying"));
    pages.remote.runner.masters_down.store(false, Ordering::SeqCst);
    pages.until("the view", |pages| pages.viewing(1));
    assert_eq!(pages.attaches().count(), 1);
}

/// Upstream's `testAPageChannelThatFailsToStartIsClaimedAgain`.
#[test]
fn a_page_channel_that_fails_to_start_is_claimed_again() {
    let mut pages = Pages::new();
    pages.launcher.fail_next.set(true);
    pages.attaches().script(&[handed("t11"), handed("t12")]);

    pages.feed(0, vec![page_row()]);
    pages.until("the view", |pages| pages.viewing(1));

    assert_eq!(pages.attaches().count(), 2);
    assert!(pages.launches()[0].contains("t12"), "{:?}", pages.launches());
    assert!(pages.row().is_some());
}

/// Upstream's `testALostChannelShowsTheRowReconnectingAndClaimsAViewAgain`.
#[test]
fn a_lost_channel_shows_the_row_reconnecting_and_claims_a_view_again() {
    let mut pages = Pages::new();
    pages.attaches().script(&[handed("t5"), handed("t6")]);
    pages.feed(0, vec![page_row()]);
    pages.until("the view", |pages| pages.viewing(1));
    let first = pages.page().unwrap().id;

    pages.attaches().hold();
    pages.close_channels();
    pages.until("the second claim", |pages| pages.attaches().count() == 2);

    assert_eq!(
        pages.failure().as_deref(),
        Some("the page's connection to box ended, reconnecting")
    );
    assert_eq!(pages.row().unwrap().content(), crate::model::SessionContent::Page);
    pages.attaches().release();
    pages.until("the second view", |pages| pages.viewing(2));
    assert_ne!(pages.page().unwrap().id, first);
}

#[test]
fn a_page_on_the_servers_loopback_is_shown_as_refused_however_it_comes() {
    for source in [r#"{"url":"#, r#"{"forwarded":"#] {
        let mut pages = Pages::new();
        let loopback = handed("t20")
            .replace("https://example.invalid/", "http://127.0.0.1:8080/")
            .replace(r#"{"url":"#, source);
        pages.attaches().script(&[loopback]);

        pages.feed(0, vec![page_row()]);
        pages.until("the refusal", |pages| pages.failure().is_some());

        assert_eq!(
            pages.failure().as_deref(),
            Some("a page on box's loopback cannot be shown on this machine"),
            "{source}"
        );
        assert!(pages.launches().is_empty(), "{source}");
    }
}

// MARK: - pages made from the window

/// A remote window showing one terminal row.
fn with_terminal() -> (Pages, Uuid) {
    let mut pages = Pages::new();
    let shell = session("shell");
    let id = shell.id();
    pages.feed(0, vec![shell]);
    (pages, id)
}

#[test]
fn a_page_session_made_from_the_window_is_made_on_the_server_under_an_operation_id() {
    let (mut pages, anchor) = with_terminal();
    *pages.remote.runner.created.lock().unwrap() = Some(ROW);
    let target = wire(anchor);

    let made = pages.command(Command::Session(SessionCmd::Page), Some(&target), |a| {
        a.url = Some("https://example.com/docs".to_owned());
        a.javascript = Some(true);
    });

    assert!(made.ok, "{made:?}");
    assert_eq!(made.result.as_ref().unwrap()["pageID"], json!(wire(PAGE)));
    let operations = pages.remote.runner.operations();
    assert_eq!(operations.len(), 1, "{operations:?}");
    let line = &operations[0];
    assert!(
        line.contains(&format!("session overlay open --page --target {target}")),
        "{line}"
    );
    assert!(line.contains("--url=https://example.com/docs"), "{line}");
    assert!(line.contains("--js"), "{line}");
}

#[test]
fn a_page_companion_made_from_the_window_names_its_file_on_the_server() {
    let (mut pages, anchor) = with_terminal();
    let target = wire(anchor);

    let made = pages.command(Command::Session(SessionCmd::CompanionPage), Some(&target), |a| {
        a.html = Some("/srv/report.html".to_owned());
    });

    assert!(made.ok, "{made:?}");
    let operations = pages.remote.runner.operations();
    assert!(
        operations[0].contains(&format!(
            "session overlay open --companion --target {target} --html=/srv/report.html"
        )),
        "{operations:?}"
    );
}

#[test]
fn a_markdown_page_made_from_the_window_names_its_file_on_the_server() {
    for (cmd, flag) in [(SessionCmd::CompanionPage, "--companion"), (SessionCmd::Page, "--page")] {
        let (mut pages, anchor) = with_terminal();
        let target = wire(anchor);

        let made = pages.command(Command::Session(cmd), Some(&target), |a| {
            (a.markdown_file, a.navigation) = (Some("/srv/notes.md".to_owned()), Some(true));
        });

        assert!(made.ok, "{made:?}");
        let words = format!("session overlay open {flag} --target {target} --markdown=/srv/notes.md --navigation");
        let operations = pages.remote.runner.operations();
        assert!(operations[0].contains(&words), "{operations:?}");
    }
}

#[test]
fn a_page_row_from_the_window_takes_the_page_rows_own_checks_first() {
    let (mut pages, anchor) = with_terminal();
    let target = wire(anchor);

    let program = pages.command(Command::Session(SessionCmd::Page), Some(&target), |a| {
        a.command = Some("top".to_owned());
    });
    let sized = pages.command(Command::Session(SessionCmd::CompanionPage), Some(&target), |a| {
        a.url = Some("https://example.com/".to_owned());
        a.size_percent = Some(50);
    });

    assert_eq!(
        program.error.as_deref(),
        Some("a page session needs --html, --url or --markdown")
    );
    assert_eq!(
        sized.error.as_deref(),
        Some("a page companion is full size: it takes no --pane, --size-percent, --width or --height")
    );
    assert!(pages.remote.runner.operations().is_empty());
}

#[test]
fn the_outcome_of_a_page_made_from_the_window_is_read_on_its_server() {
    let (mut pages, anchor) = with_terminal();
    let target = wire(anchor);
    let made = pages.command(Command::Session(SessionCmd::Page), Some(&target), |a| {
        a.url = Some("https://example.com/".to_owned());
    });
    assert!(made.ok, "{made:?}");

    let page = wire(PAGE);
    let outcome = pages.command(Command::Session(SessionCmd::OverlayResult), None, |a| {
        a.page = Some(page.clone());
    });

    assert!(outcome.ok, "{outcome:?}");
    assert_eq!(
        outcome.result.as_ref().unwrap()["pageOutcome"]["outcome"],
        json!("submitted")
    );
    assert_eq!(pages.attaches().results.load(Ordering::SeqCst), 1);
    let unknown = pages.command(Command::Session(SessionCmd::OverlayResult), None, |a| {
        a.page = Some(wire(Uuid::new_v4()));
    });
    assert!(!unknown.ok, "a page no window made stays this machine's to answer");
    assert_eq!(pages.attaches().results.load(Ordering::SeqCst), 1);
}

#[test]
fn closing_a_server_page_rows_page_closes_the_row_on_its_server() {
    let mut pages = Pages::new();
    pages.attaches().script(&[handed("t30")]);
    pages.feed(0, vec![page_row()]);
    pages.until("the view", |pages| pages.viewing(1));
    let target = wire(ROW);

    let closed = pages.command(Command::Session(SessionCmd::OverlayClose), Some(&target), |_| {});

    assert!(closed.ok, "{closed:?}");
    let operations = pages.remote.runner.operations();
    assert_eq!(operations.len(), 1, "{operations:?}");
    assert!(
        operations[0].contains(&format!("session close --target {target}")),
        "{operations:?}"
    );
    assert!(pages.row().is_some(), "only the catalog removes the row");
}

#[test]
fn a_terminal_command_on_a_server_page_row_is_refused_here() {
    let mut pages = Pages::new();
    pages.attaches().script(&[handed("t31")]);
    pages.feed(0, vec![page_row()]);
    pages.until("the view", |pages| pages.viewing(1));
    let target = wire(ROW);

    let split = pages.command(Command::Session(SessionCmd::Split), Some(&target), |a| {
        a.mode = Some("on".to_owned());
    });

    assert_eq!(
        split.error.as_deref(),
        Some("session.split: not available on a page session")
    );
    assert!(pages.remote.runner.operations().is_empty());
}

#[test]
fn a_claim_waits_while_the_window_is_not_connected() {
    let mut pages = Pages::new();
    pages.attaches().script(&[String::new()]);
    pages.feed(0, vec![page_row()]);
    pages.until("the first retry", |pages| pages.failure().is_some());
    let link = pages.remote.link();

    pages.remote.close(&link, "connection reset");
    pages.until("the wait", |pages| {
        pages.failure().as_deref() == Some("waiting for box")
    });

    assert_eq!(
        pages.attaches().count(),
        1,
        "nothing is asked of a server not connected"
    );
    assert!(pages.row().is_some());
}

#[test]
fn a_persistent_page_needs_this_machines_saved_store() {
    let mut pages = Pages::built(|remote| {
        let failure = Some("the saved browser store is locked".to_owned());
        remote.fixture.core.set_html_host(Box::new(Host {
            store_failure: failure,
            ..Host::default()
        }));
    });
    let persistent = handed("t40").replace("\"persistent\":false", "\"persistent\":true");
    pages.attaches().script(&[persistent]);

    pages.feed(0, vec![page_row()]);
    pages.until("the refusal", |pages| pages.failure().is_some());

    assert_eq!(pages.failure().as_deref(), Some("the saved browser store is locked"));
    assert!(pages.launches().is_empty());
}

#[test]
fn a_page_that_is_not_persistent_does_not_check_the_saved_store() {
    let asked = Rc::new(Cell::new(0));
    let host = Host {
        store_failure: Some("the saved browser store is locked".to_owned()),
        asked: Rc::clone(&asked),
    };
    let mut pages = Pages::built(|remote| remote.fixture.core.set_html_host(Box::new(host)));
    pages.attaches().script(&[handed("t40")]);

    pages.feed(0, vec![page_row()]);
    pages.until("the view", |pages| pages.viewing(1));

    assert_eq!(asked.get(), 0);
}

#[test]
fn a_window_without_shared_connections_runs_the_views_channel_on_its_own() {
    let mut pages = Pages::built(|remote| remote.fixture.core.remote.viewer.ssh_pool_root = None);
    pages.attaches().script(&[handed("t41")]);

    pages.feed(0, vec![page_row()]);
    pages.until("the view", |pages| pages.viewing(1));

    let launch = &pages.launches()[0];
    assert!(launch.contains("t41") && !launch.contains("ControlPath"), "{launch}");
}

#[test]
fn a_viewed_page_row_keeps_its_one_view_and_stream_over_many_ticks() {
    let mut pages = Pages::new();
    pages.attaches().script(&[handed("t40")]);
    pages.feed(0, vec![page_row()]);
    pages.until("the view", |pages| pages.viewing(1));

    for _ in 0..30 {
        pages.tick();
    }

    assert!(pages.viewing(1));
    assert_eq!(pages.attaches().count(), 1);
    assert_eq!(pages.remote.streams().len(), 1);
}
