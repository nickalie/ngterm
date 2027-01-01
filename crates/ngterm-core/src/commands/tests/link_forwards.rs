//! Loopback links clicked in a program on another host (upstream's `ControlServerLinkForwardTests.swift`, #999): each
//! opens at the local end of a forward to that host once the forward answers, over a fake helper launcher.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use uuid::Uuid;

use super::viewer::{Viewer, viewer_built};
use crate::remote::link_click::RemoteLinkRefusal;
use crate::remote::link_forward::LinkUse;
use crate::remote::page_channel::{ChannelLink, Permits};
use crate::remote::page_tunnel::READY_LINE;
use crate::remote::peer::RemotePeer;
use crate::remote::replica_page::{HelperKey, PageHelperLauncher};

#[derive(Clone, Default)]
pub(super) struct Helper(Rc<RefCell<bool>>);

impl Helper {
    pub(super) fn stopped(&self) -> bool {
        *self.0.borrow()
    }
}

impl ChannelLink for Helper {
    fn send(&self, _line: Vec<u8>) -> bool {
        true
    }

    fn stop(&self) {
        *self.0.borrow_mut() = true;
    }
}

pub(super) struct Launch {
    pub(super) argv: Vec<String>,
    pub(super) key: HelperKey,
    pub(super) permits: Arc<Permits>,
    pub(super) stopped: Helper,
}

/// Starts no process: records each helper it was asked for.
#[derive(Default)]
pub(super) struct Launcher {
    pub(super) launches: RefCell<Vec<Launch>>,
    refuse: RefCell<bool>,
}

impl PageHelperLauncher for Launcher {
    fn launch(&self, argv: &[String], key: HelperKey, permits: Arc<Permits>) -> Result<Box<dyn ChannelLink>, String> {
        if *self.refuse.borrow() {
            return Err("ssh: not found".to_owned());
        }
        let helper = Helper::default();
        self.launches.borrow_mut().push(Launch {
            argv: argv.to_vec(),
            key,
            permits,
            stopped: helper.clone(),
        });
        Ok(Box::new(helper))
    }
}

/// A row attached from `origin`, its frontend's helper launcher a fake.
struct Forwards {
    viewer: Viewer,
    launcher: Rc<Launcher>,
}

impl Forwards {
    fn new() -> Self {
        let launcher = Rc::new(Launcher::default());
        let installed = Rc::clone(&launcher);
        let bodies = tempfile::tempdir().unwrap().keep().join("bodies");
        let mut viewer = viewer_built(false, move |fixture| {
            fixture.core.set_page_helper_launcher(installed);
            fixture.core.set_hud_body_dir(bodies);
        });
        viewer.connect(&serde_json::json!({}));
        viewer.frame(serde_json::json!({"kind": "presenter.granted"}));
        Self { viewer, launcher }
    }

    fn row(&self) -> Uuid {
        self.viewer.session
    }

    /// Another row of the same host.
    fn another_row(&mut self) -> Uuid {
        let store = self.viewer.fixture.store_mut().unwrap();
        let workspace = store.current_workspace_id().unwrap();
        let row = store
            .add_session(
                workspace,
                crate::model::NewSession {
                    remote_host: Some("origin".to_owned()),
                    ..crate::model::NewSession::at_cwd("/tmp")
                },
            )
            .unwrap();
        self.viewer.fixture.core.commit();
        row
    }

    fn click(&mut self, row: Uuid, address: &str) -> bool {
        let forwarded = self
            .viewer
            .fixture
            .core
            .forward_loopback_link(row, address, LinkUse::Browser);
        self.viewer.fixture.core.commit();
        forwarded
    }

    fn launches(&self) -> usize {
        self.launcher.launches.borrow().len()
    }

    fn stopped(&self, index: usize) -> bool {
        self.launcher.launches.borrow()[index].stopped.stopped()
    }

    /// The port forward `index` listens on here, read off its `-L`.
    fn local_port(&self, index: usize) -> u16 {
        let launches = self.launcher.launches.borrow();
        let argv = &launches[index].argv;
        let forward = &argv[argv.iter().position(|word| word == "-L").unwrap() + 1];
        forward.split(':').nth(1).unwrap().parse().unwrap()
    }

    fn target(&self, index: usize) -> String {
        let launches = self.launcher.launches.borrow();
        let argv = &launches[index].argv;
        let forward = &argv[argv.iter().position(|word| word == "-L").unwrap() + 1];
        forward.splitn(3, ':').nth(2).unwrap().to_owned()
    }

    fn line(&mut self, index: usize, line: &str) {
        let (key, permits) = {
            let launch = &self.launcher.launches.borrow()[index];
            (launch.key, Arc::clone(&launch.permits))
        };
        assert!(permits.try_take());
        self.viewer.fixture.core.page_helper_line(key, line.as_bytes());
        self.viewer.fixture.core.commit();
    }

    fn closed(&mut self, index: usize, reason: &str) {
        let key = self.launcher.launches.borrow()[index].key;
        self.viewer.fixture.core.page_helper_closed(key, reason);
        self.viewer.fixture.core.commit();
    }

    fn urls(&mut self) -> Vec<String> {
        self.viewer.fixture.core.take_link_urls()
    }

    fn hud_message(&mut self) -> Option<String> {
        self.viewer.node()["hud"]["message"].as_str().map(str::to_owned)
    }

    fn close_row(&mut self, row: Uuid) {
        assert!(self.viewer.fixture.store_mut().unwrap().soft_close_session(row));
        self.viewer.fixture.core.commit();
    }
}

/// Upstream's `testEachClickOnOnePortOpensItsOwnAddressThroughOneForward`.
#[test]
fn each_click_on_one_port_opens_its_own_address_through_one_forward() {
    let mut forwards = Forwards::new();
    let row = forwards.row();
    assert!(forwards.click(row, "http://localhost:3000/a"));
    assert!(forwards.click(row, "http://localhost:3000/b?q=2#part"));
    assert!(forwards.urls().is_empty(), "nothing opens before the forward answers");
    assert_eq!(forwards.launches(), 1);
    assert_eq!(forwards.target(0), "localhost:3000");
    assert!(
        forwards.launcher.launches.borrow()[0]
            .argv
            .iter()
            .any(|word| word == "origin")
    );

    forwards.line(0, "Welcome\n");
    assert!(forwards.urls().is_empty(), "only the ready line opens the clicks");
    forwards.line(0, READY_LINE);

    let port = forwards.local_port(0);
    assert_eq!(
        forwards.urls(),
        [
            format!("http://127.0.0.1:{port}/a"),
            format!("http://127.0.0.1:{port}/b?q=2#part")
        ]
    );
    forwards.click(row, "http://localhost:3000/c");
    assert_eq!(forwards.urls(), [format!("http://127.0.0.1:{port}/c")]);
    forwards.click(row, "http://localhost:4000/");
    assert_eq!(forwards.launches(), 2, "another port gets a forward of its own");
    assert_eq!(forwards.target(1), "localhost:4000");
}

/// Names under `localhost` share one forward to the host's `localhost` and stay in the addresses that open.
#[test]
fn a_localhost_name_stays_in_the_forwarded_address() {
    let mut forwards = Forwards::new();
    let row = forwards.row();
    assert!(forwards.click(row, "http://app.localhost:3000/a?x=1"));
    assert!(forwards.click(row, "http://api.localhost:3000/b"));
    assert_eq!(forwards.launches(), 1);
    assert_eq!(forwards.target(0), "localhost:3000");
    forwards.line(0, READY_LINE);
    let port = forwards.local_port(0);
    assert_eq!(
        forwards.urls(),
        [
            format!("http://app.localhost:{port}/a?x=1"),
            format!("http://api.localhost:{port}/b")
        ]
    );
    forwards.click(row, "http://localhost:3000/c");
    assert_eq!(forwards.launches(), 2, "a page at 127.0.0.1 has a forward of its own");
}

/// A web overlay this machine cannot show over the row leaves the forwarded address to the browser.
#[test]
fn an_overlay_click_the_row_cannot_show_goes_to_the_browser() {
    let mut forwards = Forwards::new();
    let row = forwards.row();
    let then = LinkUse::Overlay {
        session: row,
        size_percent: Some(75),
    };
    assert!(
        forwards
            .viewer
            .fixture
            .core
            .forward_loopback_link(row, "http://127.0.0.1:8080/app", then)
    );
    forwards.line(0, READY_LINE);
    let port = forwards.local_port(0);
    assert!(forwards.viewer.session().overlay.page().is_none());
    assert_eq!(forwards.urls(), [format!("http://127.0.0.1:{port}/app")]);
}

/// An address that names no loopback server is the caller's to open as typed.
#[test]
fn a_link_off_the_loopback_is_not_forwarded() {
    let mut forwards = Forwards::new();
    let row = forwards.row();
    for address in ["https://example.com/", "http://127.0.0.2:3000/", "file:///tmp/a.html"] {
        assert!(!forwards.click(row, address), "{address}");
    }
    assert_eq!(forwards.launches(), 0);
}

/// Upstream's `testARowThatGoesAwayGetsNoAddressWhileAnotherStillWaitsAndTheLastOneEndsTheForward`.
#[test]
fn a_row_that_goes_away_gets_no_address_and_the_last_row_ends_the_forward() {
    let mut forwards = Forwards::new();
    let (first, second) = (forwards.row(), forwards.another_row());
    assert_ne!(first, second);
    forwards.click(first, "http://localhost:3000/a");
    forwards.click(second, "http://localhost:3000/b");
    assert_eq!(forwards.launches(), 1, "both rows share the host's forward");

    forwards.close_row(first);
    forwards.line(0, READY_LINE);

    let port = forwards.local_port(0);
    assert_eq!(forwards.urls(), [format!("http://127.0.0.1:{port}/b")]);
    assert!(!forwards.stopped(0));
    forwards.close_row(second);
    assert!(forwards.stopped(0));
}

/// Upstream's `testAFailedForwardAnswersNothingAndTheNextClickStartsAnother`: the row shows why.
#[test]
fn a_failed_forward_is_refused_on_the_row_and_the_next_click_starts_another() {
    let mut forwards = Forwards::new();
    let row = forwards.row();
    forwards.click(row, "http://localhost:3000/a");

    forwards.closed(0, "channel 2: open failed: connect failed: Connection refused");

    assert!(forwards.urls().is_empty());
    assert!(forwards.stopped(0));
    assert_eq!(
        forwards.hud_message(),
        Some(RemoteLinkRefusal::ForwardFailed.message("origin", RemotePeer::Ngterm))
    );
    forwards.click(row, "http://localhost:3000/a");
    assert_eq!(forwards.launches(), 2);
    forwards.line(1, READY_LINE);
    assert_eq!(forwards.urls().len(), 1);
}

/// An address that a program on the origin handed over is in the refusal of its failed forward, as no pane shows it;
/// one that cannot start is refused the same way.
#[test]
fn a_failed_forward_of_a_handed_address_names_the_address() {
    let mut forwards = Forwards::new();
    let row = forwards.row();
    forwards
        .viewer
        .fixture
        .core
        .open_presented_url(row, "http://localhost:3000/a");
    forwards.viewer.fixture.core.commit();
    forwards.closed(0, "channel 2: open failed: connect failed: Connection refused");
    let named = format!(
        "{}: http://localhost:3000/a",
        RemoteLinkRefusal::ForwardFailed.message("origin", RemotePeer::Ngterm)
    );
    assert!(forwards.urls().is_empty());
    assert_eq!(forwards.hud_message(), Some(named));

    *forwards.launcher.refuse.borrow_mut() = true;
    forwards
        .viewer
        .fixture
        .core
        .open_presented_url(row, "http://localhost:4000/b");
    forwards.viewer.fixture.core.commit();
    assert_eq!(
        forwards.hud_message(),
        Some(format!(
            "{}: http://localhost:4000/b",
            RemoteLinkRefusal::ForwardFailed.message("origin", RemotePeer::Ngterm)
        ))
    );
}

/// A forward that cannot start is refused on the row at once.
#[test]
fn a_forward_that_cannot_start_is_refused_on_the_row() {
    let mut forwards = Forwards::new();
    let row = forwards.row();
    *forwards.launcher.refuse.borrow_mut() = true;
    assert!(forwards.click(row, "http://localhost:3000/a"));
    assert_eq!(
        forwards.hud_message(),
        Some(RemoteLinkRefusal::ForwardFailed.message("origin", RemotePeer::Ngterm))
    );
    *forwards.launcher.refuse.borrow_mut() = false;
    forwards.click(row, "http://localhost:3000/a");
    assert_eq!(forwards.launches(), 1, "the next click starts one");
}

/// A row that runs nothing on another host has no host to forward to: the click is refused on it.
#[test]
fn a_row_with_no_host_refuses_a_forward() {
    let mut forwards = Forwards::new();
    let store = forwards.viewer.fixture.store_mut().unwrap();
    let workspace = store.current_workspace_id().unwrap();
    let local = store
        .add_session(workspace, crate::model::NewSession::at_cwd("/tmp"))
        .unwrap();
    assert!(forwards.click(local, "http://localhost:3000/a"));
    assert_eq!(forwards.launches(), 0);
    assert!(forwards.urls().is_empty());
    assert_eq!(
        forwards.viewer.fixture.core.take_status_sounds(),
        ["default"],
        "a row with no host for the HUD is refused with the alert sound"
    );
}

/// Two link forwards never listen on one port here, while neither has bound it yet.
#[test]
fn two_link_forwards_never_take_one_port() {
    let mut forwards = Forwards::new();
    let row = forwards.row();
    forwards.click(row, "http://localhost:3000/a");
    forwards.click(row, "http://127.0.0.1:3000/a");
    assert_eq!(forwards.launches(), 2, "each loopback host name is a port of its own");
    assert_ne!(forwards.local_port(0), forwards.local_port(1));
}

/// Upstream's `stopRemotePresentations` calling `linkForwards.stopAll()`: quitting ends every link forward, a remote
/// window's and an attached row's, ready or not.
#[test]
fn quitting_ends_every_link_forward() {
    let mut forwards = Forwards::new();
    let row = forwards.row();
    forwards.click(row, "http://localhost:3000/a");
    forwards.click(row, "http://localhost:4000/a");
    forwards.line(0, READY_LINE);
    forwards.viewer.fixture.core.shutdown_remote_presentations();
    assert!(forwards.stopped(0) && forwards.stopped(1));
    forwards.click(row, "http://localhost:3000/a");
    assert_eq!(forwards.launches(), 3, "no forward is left to reuse");
}
