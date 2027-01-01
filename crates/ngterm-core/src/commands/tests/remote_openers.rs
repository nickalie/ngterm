//! The viewer's side of the `open` rules on another host's files (upstream's `ControlServerRemoteOpenerTests` and the
//! booked cases of `ControlServerRemoteLinkClickTests`, #1051): a click a rule may take travels booked with its
//! selectors, the file its origin offers is copied over a fake page helper, staged and handed to the rule with the
//! origin's host, and every other ending of the click runs nothing and leaves no copy.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ngterm_host::fakes::{FakeProcessLauncher, FakeSurface};
use ngterm_proto::command::KeymapCmd;
use ngterm_proto::{Args, Command, EventKind};
use serde_json::{Value, json};
use uuid::Uuid;

use super::viewer::{Viewer, viewer_built};
use super::wire;
use crate::ProcessHost;
use crate::keymap::SurfaceOwner;
use crate::paths::{ConfigLocator, MapEnv};
use crate::persist::settings::LinkOpenMode;
use crate::remote::hub::{LINK_CLICK_KIND, LINK_SNAPSHOT_KIND};
use crate::remote::link_click::{RemoteLinkClick, RemoteLinkRefusal};
use crate::remote::opener_clicks::{READ_DEADLINE, WINDOW};
use crate::remote::page_channel::{ChannelLink, Permits};
use crate::remote::page_serve::{PageServeFrame, decode, encode};
use crate::remote::peer::RemotePeer;
use crate::remote::replica_page::{HelperKey, PageHelperLauncher};

/// One helper started: its argv, its key and permits, the lines sent to it and whether it was stopped.
struct Helper {
    argv: Vec<String>,
    key: HelperKey,
    permits: Arc<Permits>,
    sent: Rc<RefCell<Vec<Vec<u8>>>>,
    stopped: Rc<RefCell<bool>>,
}

struct HelperLink {
    sent: Rc<RefCell<Vec<Vec<u8>>>>,
    stopped: Rc<RefCell<bool>>,
}

impl ChannelLink for HelperLink {
    fn send(&self, line: Vec<u8>) -> bool {
        self.sent.borrow_mut().push(line);
        true
    }

    fn stop(&self) {
        *self.stopped.borrow_mut() = true;
    }
}

/// Starts no process: records each helper, or refuses every one while `refusing` holds.
#[derive(Default)]
struct Launcher(RefCell<Vec<Helper>>, std::cell::Cell<bool>);

impl PageHelperLauncher for Launcher {
    fn launch(&self, argv: &[String], key: HelperKey, permits: Arc<Permits>) -> Result<Box<dyn ChannelLink>, String> {
        if self.1.get() {
            return Err("ssh: not found".to_owned());
        }
        let (sent, stopped) = (Rc::default(), Rc::default());
        self.0.borrow_mut().push(Helper {
            argv: argv.to_vec(),
            key,
            permits,
            sent: Rc::clone(&sent),
            stopped: Rc::clone(&stopped),
        });
        Ok(Box::new(HelperLink { sent, stopped }))
    }
}

/// A presenting viewer of the origin's split session whose keymap holds `rules`, its origin's hello listing `kinds`,
/// its processes, page helpers and staged copies fakes or temp folders.
struct Openers {
    viewer: Viewer,
    helpers: Rc<Launcher>,
    processes: Arc<FakeProcessLauncher>,
    staging: PathBuf,
    dir: tempfile::TempDir,
}

const BOTH: [&str; 4] = ["status", "hud", LINK_CLICK_KIND, LINK_SNAPSHOT_KIND];

impl Openers {
    fn new(rules: &str) -> Self {
        Self::listing(rules, &BOTH)
    }

    fn listing(rules: &str, kinds: &[&str]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let staging = root.join("open");
        let helpers = Rc::new(Launcher::default());
        let processes = Arc::new(FakeProcessLauncher::new());
        let (installed, launcher, staged) = (Rc::clone(&helpers), Arc::clone(&processes), staging.clone());
        let mut viewer = viewer_built(true, move |fixture| {
            let core = &mut fixture.core;
            core.set_config_locator(ConfigLocator::capture(&MapEnv::new().with("NGTERM_STATE_DIR", &root)));
            core.set_process_host(ProcessHost {
                launcher: launcher as _,
                poster: Arc::new(|_| {}),
                socket: "/tmp/ngterm-test.sock".to_owned(),
                cli_dir: None,
                path: Some("/usr/bin:/bin".to_owned()),
            });
            core.set_page_helper_launcher(installed);
            core.set_hud_body_dir(root.join("huds"));
            core.set_opener_staging_root(staged);
        });
        std::fs::create_dir_all(dir.path().join("config")).unwrap();
        std::fs::write(dir.path().join("config/keymap.conf"), rules).unwrap();
        let reload = viewer
            .fixture
            .send(Command::Keymap(KeymapCmd::Reload), None, Args::default());
        assert!(reload.ok, "{reload:?}");
        let session = viewer.session;
        let found = viewer.fixture.store_mut().unwrap().session_mut(session).unwrap();
        found.surface.replace(Box::new(FakeSurface::new("L")));
        viewer.connect_listing(kinds, &json!({}));
        viewer.frame(json!({"kind": "presenter.granted"}));
        Self {
            viewer,
            helpers,
            processes,
            staging,
            dir,
        }
    }

    fn owner(&self) -> SurfaceOwner {
        SurfaceOwner::Pane {
            session: self.viewer.session,
            token: "L".to_owned(),
        }
    }

    /// Forwards a click on `raw` in the primary pane, from the clicked terminal when `ruled`.
    fn click(&mut self, raw: &str, ruled: bool) {
        let click = RemoteLinkClick {
            raw: raw.to_owned(),
            session: self.viewer.session,
            pane: Some(self.viewer.session().pane_identity),
            mode: LinkOpenMode::Overlay75,
            owner: ruled.then(|| self.owner()),
        };
        self.viewer.fixture.core.forward_remote_link_click(&click, false);
        self.viewer.fixture.core.commit();
    }

    /// Forwards a click a rule may take and returns the id it was booked under.
    fn book(&mut self, raw: &str) -> Uuid {
        self.click(raw, true);
        let sent = self.clicks();
        let id = sent.last().unwrap()["click"].as_str().unwrap().to_owned();
        Uuid::parse_str(&id).unwrap()
    }

    fn clicks(&self) -> Vec<Value> {
        self.viewer
            .sent("link.click")
            .into_iter()
            .map(|frame| frame["link"].clone())
            .collect()
    }

    fn offer(&mut self, click: Uuid, name: &str, size: i64) {
        self.viewer.frame(json!({"kind": "link.snapshot",
            "link": {"click": wire(click), "token": format!("tok-{name}"), "name": name, "size": size}}));
    }

    /// The origin's end of helper `index` serves `body` for the read it was asked, in `chunk`-byte chunks.
    fn serve(&mut self, index: usize, body: &[u8], chunk: usize) {
        let id = self.requested(index).0;
        self.line(
            index,
            &PageServeFrame::Head {
                id,
                mime_type: "application/octet-stream".to_owned(),
            },
        );
        for data in body.chunks(chunk) {
            self.line(
                index,
                &PageServeFrame::Chunk {
                    id,
                    data: data.to_vec(),
                },
            );
        }
        self.line(index, &PageServeFrame::End { id });
    }

    /// The request id and path helper `index` was asked for.
    fn requested(&self, index: usize) -> (i64, String) {
        let helpers = self.helpers.0.borrow();
        let sent = helpers[index].sent.borrow();
        match decode(&sent[0]).unwrap() {
            PageServeFrame::Resource { id, path } => (id, path),
            other => panic!("{other:?}"),
        }
    }

    fn line(&mut self, index: usize, frame: &PageServeFrame) {
        let (key, permits) = {
            let helpers = self.helpers.0.borrow();
            (helpers[index].key, Arc::clone(&helpers[index].permits))
        };
        let mut line = encode(frame).unwrap();
        line.pop();
        // a closed channel's reader delivers nothing more
        if !permits.take() {
            return;
        }
        self.viewer.fixture.core.page_helper_line(key, &line);
        self.viewer.fixture.core.commit();
    }

    fn helper_count(&self) -> usize {
        self.helpers.0.borrow().len()
    }

    fn helper_stopped(&self, index: usize) -> bool {
        *self.helpers.0.borrow()[index].stopped.borrow()
    }

    /// The `$AGT_PATH` of each rule started, in order.
    fn runs(&self) -> Vec<String> {
        self.launched("AGT_PATH")
    }

    /// The variable `key` of each rule started, in order.
    fn launched(&self, key: &str) -> Vec<String> {
        self.processes
            .launches()
            .iter()
            .filter_map(|launch| {
                launch
                    .env
                    .iter()
                    .find(|(name, _)| name == key)
                    .map(|(_, value)| value.clone())
            })
            .collect()
    }

    fn staged(&self) -> Vec<String> {
        std::fs::read_dir(&self.staging)
            .map(|entries| {
                entries
                    .flatten()
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default()
    }

    fn idle(&self) -> bool {
        self.viewer.fixture.core.remote.viewer.openers.is_idle()
    }

    fn hud(&mut self) -> Option<String> {
        self.viewer.node()["hud"]["message"].as_str().map(str::to_owned)
    }

    /// The remote tick's opener step at `at`, which the stream's own staleness would otherwise preempt.
    fn tick(&mut self, at: Instant) {
        self.viewer.fixture.core.tick_opener_clicks(at);
        self.viewer.fixture.core.commit();
    }

    fn opener_events(&mut self) -> Vec<ngterm_proto::ControlEvent> {
        let _ = self.viewer.fixture.core.commit();
        let run = wire(self.viewer.fixture.core.events().ring().run());
        let response = self.viewer.fixture.send(
            Command::Events(ngterm_proto::command::EventsCmd::Read),
            None,
            Args {
                after: Some("0".into()),
                run: Some(run),
                ..Args::default()
            },
        );
        assert!(response.ok, "{response:?}");
        let result: ngterm_proto::ControlResult = serde_json::from_value(response.result.unwrap()).unwrap();
        result
            .events
            .unwrap()
            .items
            .into_iter()
            .filter(|event| event.kind == EventKind::OpenerRun)
            .collect()
    }
}

fn snapshot_failed() -> String {
    RemoteLinkRefusal::SnapshotFailed.message("origin", RemotePeer::Ngterm)
}

/// Upstream's `testAClickARuleTakesTravelsBookedWithItsSelectorsAndOthersTravelAsBefore`.
#[test]
fn a_click_a_rule_takes_travels_booked_with_its_selectors_and_others_travel_as_before() {
    let mut openers = Openers::new("open *.md,*.go mdview\n");
    openers.click("./notes.md:3", true);
    openers.click("./a.py", true);
    openers.click("./b.md", false);
    let sent = openers.clicks();
    assert_eq!(sent.len(), 3);
    assert!(sent[0]["click"].is_string());
    assert_eq!(sent[0]["openers"], json!(["*.md"]));
    assert!(sent[0].get("snapshotOnly").is_none());
    let pane = wire(openers.viewer.origin.0);
    assert_eq!(sent[1], json!({"raw": "./a.py", "pane": pane, "mode": "overlay75"}));
    assert_eq!(sent[2], json!({"raw": "./b.md", "pane": pane, "mode": "overlay75"}));
}

/// Upstream's `testAnOriginWithoutSnapshotsGetsTodaysFrameForAClickARuleTakes`.
#[test]
fn an_origin_without_snapshots_gets_todays_frame_for_a_click_a_rule_takes() {
    let mut openers = Openers::listing("open *.md mdview\n", &["status", "hud", LINK_CLICK_KIND]);
    openers.click("./notes.md", true);
    let pane = wire(openers.viewer.origin.0);
    assert_eq!(
        openers.clicks(),
        [json!({"raw": "./notes.md", "pane": pane, "mode": "overlay75"})]
    );
    assert!(openers.idle());
}

/// Opens a HUD saying `message` over the viewer's row.
fn open_hud(openers: &mut Openers, message: &str) {
    let session = openers.viewer.session;
    let response = openers.viewer.fixture.session(
        ngterm_proto::command::SessionCmd::HudOpen,
        Some(&wire(session)),
        super::args(|a| a.message = Some(message.to_owned())),
    );
    assert!(response.ok, "{response:?}");
}

/// Upstream's `testUnderAHudAClickARuleTakesAsksForTheSnapshotAloneAndAnyOtherIsRefused`.
#[test]
fn under_a_hud_a_click_a_rule_takes_asks_for_the_snapshot_alone_and_any_other_is_refused() {
    let mut openers = Openers::new("open *.md mdview\n");
    open_hud(&mut openers, "agent");
    openers.click("./notes.md", true);
    openers.click("./a.py", true);
    let sent = openers.clicks();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["snapshotOnly"], true);
    assert_eq!(openers.hud().as_deref(), Some("agent"));
    assert_eq!(openers.viewer.fixture.core.take_status_sounds(), ["default"]);
}

/// Upstream's `testAnOfferedFileIsCopiedHereAndItsRuleRunsOnTheCopyWithTheOriginsHost`: the copy arrives in chunks
/// through a helper claiming the offer's token, and `opener.run` names the origin.
#[test]
fn an_offered_file_is_copied_here_and_its_rule_runs_on_the_copy_with_the_origins_host() {
    let mut openers = Openers::new("open *.md mdview\n");
    let body = "# notes\n".repeat(40);
    let click = openers.book("./notes.md:12");
    openers.offer(click, "notes.md", i64::try_from(body.len()).unwrap());
    assert_eq!(openers.helper_count(), 1);
    let argv = openers.helpers.0.borrow()[0].argv.clone();
    assert_eq!(
        argv,
        crate::remote::ssh::page_serve_command("origin", crate::remote::peer::RemotePeer::Ngterm, "tok-notes.md")
            .unwrap()
    );
    assert_eq!(openers.requested(0).1, "notes.md");
    openers.serve(0, body.as_bytes(), 64);
    let runs = openers.runs();
    let [path] = runs.as_slice() else { panic!("{runs:?}") };
    assert_eq!(openers.launched("AGT_LINE"), ["12"]);
    let path = PathBuf::from(path);
    assert!(path.starts_with(&openers.staging), "{path:?}");
    assert_eq!(path.file_name().unwrap(), "notes.md");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), body);
    let events = openers.opener_events();
    let [event] = events.as_slice() else {
        panic!("{events:?}")
    };
    assert_eq!(event.payload.host.as_deref(), Some("origin"));
    assert_eq!(event.payload.selector.as_deref(), Some("*.md"));
    assert_eq!(event.payload.path.as_deref(), path.to_str());
    assert!(openers.helper_stopped(0));
    assert!(openers.idle());
    assert_eq!(openers.hud(), None);
}

/// Upstream's `testALaunchTheRunnerDeclinesLeavesNoCopy`.
#[test]
fn a_launch_that_does_not_start_leaves_no_copy() {
    let mut openers = Openers::new("open *.md mdview\n");
    openers.processes.fail_with(Some(std::io::ErrorKind::NotFound));
    let click = openers.book("./notes.md");
    openers.offer(click, "notes.md", 8);
    openers.serve(0, b"# notes\n", 1024);
    assert!(openers.runs().is_empty());
    assert!(openers.staged().is_empty(), "{:?}", openers.staged());
    assert!(openers.idle());
}

/// Upstream's `testUnderAHudARuleRunsOnTheCopyAndAHiddenRefusalLeavesTheHud`.
#[test]
fn under_a_hud_a_rule_runs_on_the_copy_and_a_hidden_refusal_leaves_the_hud() {
    let mut openers = Openers::new("open *.md mdview\n");
    open_hud(&mut openers, "agent");
    let shown = openers.book("./notes.md");
    let refused = openers.book("./other.md");
    let only: Vec<Value> = openers
        .clicks()
        .iter()
        .map(|click| click["snapshotOnly"].clone())
        .collect();
    assert_eq!(only, [json!(true), json!(true)]);
    openers.offer(shown, "notes.md", 8);
    openers.serve(0, b"# notes\n", 1024);
    openers
        .viewer
        .frame(json!({"kind": "link.refused", "link": {"reason": "hidden", "click": wire(refused)}}));
    assert_eq!(openers.runs().len(), 1);
    assert_eq!(openers.hud().as_deref(), Some("agent"));
    assert!(openers.idle());
}

/// Upstream's `testTwoOutstandingClicksAreAnsweredEachWithItsOwnFile`.
#[test]
fn two_outstanding_clicks_are_answered_each_with_its_own_file() {
    let mut openers = Openers::new("open *.md mdview\n");
    let first = openers.book("./a.md");
    let second = openers.book("./b.md");
    openers.offer(second, "b.md", 6);
    openers.offer(first, "a.md", 4);
    openers.serve(1, b"# a\n", 1024);
    openers.serve(0, b"# bee\n", 1024);
    let mut copies: Vec<String> = openers
        .runs()
        .iter()
        .map(|path| std::fs::read_to_string(path).unwrap())
        .collect();
    copies.sort();
    assert_eq!(copies, ["# a\n", "# bee\n"]);
    assert!(openers.idle());
}

/// Upstream's `testAReadShorterOrLongerThanTheOfferFailsAndRunsNothing`.
#[test]
fn a_read_shorter_or_longer_than_the_offer_fails_and_runs_nothing() {
    for size in [12, 4] {
        let mut openers = Openers::new("open *.md mdview\n");
        let click = openers.book("./notes.md");
        openers.offer(click, "notes.md", size);
        openers.serve(0, b"# notes\n", 2);
        assert_eq!(openers.hud(), Some(snapshot_failed()), "{size}");
        assert!(openers.runs().is_empty(), "{size}");
        assert!(openers.staged().is_empty(), "{size}");
        assert!(openers.idle(), "{size}");
        assert!(openers.helper_stopped(0), "{size}");
    }
}

/// An origin refusing the read fails the click once, as a short read does.
#[test]
fn a_refused_read_fails_the_click_once() {
    let mut openers = Openers::new("open *.md mdview\n");
    let click = openers.book("./notes.md");
    openers.offer(click, "notes.md", 8);
    let id = openers.requested(0).0;
    openers.line(
        0,
        &PageServeFrame::Failure {
            id,
            error: "file changed since it was offered".to_owned(),
        },
    );
    assert_eq!(openers.hud(), Some(snapshot_failed()));
    assert!(openers.runs().is_empty());
    assert!(openers.idle());
}

/// Upstream's `testAnOfferForAnotherClickNameOrPastItsPagesCapOpensNoConnection`.
#[test]
fn an_offer_for_another_click_name_or_past_its_pages_cap_opens_no_connection() {
    let mut openers = Openers::new("open *.md mdview\n");
    let click = openers.book("./notes.md");
    let over = i64::try_from(crate::html::markdown_page::MAX_BYTES).unwrap() + 1;
    openers.offer(Uuid::new_v4(), "notes.md", 8);
    openers.offer(click, "other.md", 8);
    openers.offer(click, "notes.md", over);
    openers.offer(click, "../notes.md", 8);
    assert_eq!(openers.helper_count(), 0);
    assert!(openers.runs().is_empty());
    assert!(!openers.idle(), "the click still waits for its own offer");
}

/// Upstream's `testAStreamEndingMidTransferRunsNothingLeavesNoCopyAndReportsNothing`.
#[test]
fn a_stream_ending_mid_transfer_runs_nothing_leaves_no_copy_and_reports_nothing() {
    let mut openers = Openers::new("open *.md mdview\n");
    let click = openers.book("./notes.md");
    openers.offer(click, "notes.md", 8);
    let session = openers.viewer.session;
    openers.viewer.fixture.core.stop_remote_presentation(session);
    openers.viewer.fixture.core.commit();
    assert!(openers.runs().is_empty());
    assert!(openers.staged().is_empty());
    assert!(openers.idle());
    assert!(openers.helper_stopped(0));
    assert_eq!(openers.hud(), None);
}

/// Upstream's `stopRemotePresentations` ends each opener connection: a quit mid-transfer stops the read and runs nothing.
#[test]
fn a_quit_mid_transfer_stops_the_read_and_runs_nothing() {
    let mut openers = Openers::new("open *.md mdview\n");
    let click = openers.book("./notes.md");
    openers.offer(click, "notes.md", 8);
    openers.viewer.fixture.core.shutdown_remote_presentations();
    openers.viewer.fixture.core.commit();
    assert!(openers.helper_stopped(0));
    assert!(openers.idle());
    assert!(openers.runs().is_empty());
    assert!(openers.staged().is_empty());
    assert_eq!(openers.hud(), None);
}

/// Upstream's `testAStreamFailingMidTransferReportsTheCopyOnceAndRunsNothing`: a click still waiting for its offer is
/// dropped silently, and a later stream's offer for either matches nothing.
#[test]
fn a_stream_failing_mid_transfer_reports_the_copy_once_and_runs_nothing() {
    let mut openers = Openers::new("open *.md mdview\n");
    let click = openers.book("./notes.md");
    let waiting = openers.book("./other.md");
    openers.offer(click, "notes.md", 8);
    let key = openers.viewer.link().0.borrow().key.unwrap();
    openers.viewer.fixture.core.viewer_closed(key, "ssh: lost");
    openers.viewer.fixture.core.commit();
    assert_eq!(openers.hud(), Some(snapshot_failed()));
    assert!(openers.runs().is_empty());
    assert!(openers.staged().is_empty());
    assert!(openers.idle());
    assert!(openers.helper_stopped(0));
    openers.offer(waiting, "other.md", 8);
    assert_eq!(openers.helper_count(), 1, "the old stream's click is gone");
}

/// Upstream's `testATransferPastTheReadDeadlineFailsOnceAndRunsNothing`.
#[test]
fn a_transfer_past_the_read_deadline_fails_once_and_runs_nothing() {
    let mut openers = Openers::new("open *.md mdview\n");
    let click = openers.book("./notes.md");
    let start = Instant::now();
    openers.offer(click, "notes.md", 8);
    openers.tick(start);
    assert_eq!(openers.hud(), None);
    openers.tick(start + READ_DEADLINE + Duration::from_secs(1));
    assert_eq!(openers.hud(), Some(snapshot_failed()));
    assert!(openers.runs().is_empty());
    assert!(openers.idle());
    assert!(openers.helper_stopped(0));
    assert!(!openers.viewer.link().0.borrow().stopped, "the stream stays up");
}

/// Upstream's `testClicksNoSnapshotAnsweredExpireWithoutLeavingState`, on the remote tick.
#[test]
fn clicks_no_snapshot_answered_expire_without_leaving_state() {
    let mut openers = Openers::new("open *.md mdview\n");
    openers.book("./a.md");
    openers.book("./b.md");
    assert!(!openers.idle());
    openers
        .viewer
        .fixture
        .core
        .remote_tick(Instant::now() + WINDOW + Duration::from_secs(1));
    openers.viewer.fixture.core.commit();
    assert!(openers.idle());
    assert_eq!(openers.hud(), None);
}

/// Upstream's `testARefusalNamingABookedClickRetiresItAndShowsOnePanel`.
#[test]
fn a_refusal_naming_a_booked_click_retires_it_and_shows_one_panel() {
    let mut openers = Openers::new("open *.md mdview\n");
    let click = openers.book("./notes.md");
    openers
        .viewer
        .frame(json!({"kind": "link.refused", "link": {"reason": "notFound", "click": wire(click)}}));
    assert!(openers.idle());
    assert_eq!(
        openers.hud(),
        Some(RemoteLinkRefusal::NotFound.message("origin", RemotePeer::Ngterm))
    );
}

/// The rules of click time run, whatever the keymap says by the time the file arrives.
#[test]
fn a_keymap_reload_during_the_transfer_keeps_the_click_time_rule() {
    let mut openers = Openers::new("open *.md mdview\n");
    let click = openers.book("./notes.md");
    std::fs::write(openers.dir.path().join("config/keymap.conf"), "open *.md other\n").unwrap();
    let reload = openers
        .viewer
        .fixture
        .send(Command::Keymap(KeymapCmd::Reload), None, Args::default());
    assert!(reload.ok);
    openers.offer(click, "notes.md", 8);
    openers.serve(0, b"# notes\n", 1024);
    let launches = openers.processes.launches();
    let expected = ngterm_host::ShellCommand::new("mdview");
    assert_eq!(launches.len(), 1);
    assert_eq!(launches[0].program, expected.program);
    assert_eq!(launches[0].args, expected.args);
}

/// A helper that ends before the whole file arrived, one that never starts, and a copy that cannot be staged each fail
/// the click once and run nothing.
#[test]
fn a_helper_that_ends_early_or_never_starts_or_a_copy_that_cannot_be_staged_fails_the_click() {
    let mut openers = Openers::new("open *.md mdview\n");
    let click = openers.book("./notes.md");
    openers.offer(click, "notes.md", 8);
    let key = openers.helpers.0.borrow()[0].key;
    openers.viewer.fixture.core.page_helper_closed(key, "ssh: exit 255");
    openers.viewer.fixture.core.commit();
    assert_eq!(openers.hud(), Some(snapshot_failed()));
    assert!(openers.idle());

    let mut openers = Openers::new("open *.md mdview\n");
    openers.helpers.1.set(true);
    let click = openers.book("./notes.md");
    openers.offer(click, "notes.md", 8);
    assert_eq!(openers.hud(), Some(snapshot_failed()));
    assert!(openers.idle());

    let mut openers = Openers::new("open *.md mdview\n");
    let blocked = openers.dir.path().join("blocked");
    std::fs::write(&blocked, "").unwrap();
    openers.viewer.fixture.core.set_opener_staging_root(blocked);
    let click = openers.book("./notes.md");
    openers.offer(click, "notes.md", 8);
    openers.serve(0, b"# notes\n", 1024);
    assert_eq!(openers.hud(), Some(snapshot_failed()));
    assert!(openers.runs().is_empty());
    assert!(openers.idle());
}

/// A refusal naming a click nobody booked here still shows its panel.
#[test]
fn a_refusal_naming_an_unbooked_click_shows_its_panel() {
    let mut openers = Openers::new("open *.md mdview\n");
    openers
        .viewer
        .frame(json!({"kind": "link.refused", "link": {"reason": "notAPage", "click": wire(Uuid::new_v4())}}));
    assert_eq!(
        openers.hud(),
        Some(RemoteLinkRefusal::NotAPage.message("origin", RemotePeer::Ngterm))
    );
    assert!(openers.idle());
}
