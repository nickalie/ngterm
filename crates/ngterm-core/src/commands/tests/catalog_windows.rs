//! A desktop app's all-windows stream (the all-windows cases of upstream's `CatalogStreamTests` and the status look of
//! its `CatalogProjectionTests`): the window list, each asked window's catalog in its wrapper, and the stream's pings.

use std::rc::Rc;
use std::time::{Duration, Instant};

use ngterm_proto::command::{SessionCmd, WindowCmd};
use ngterm_proto::{Args, Command};
use uuid::Uuid;

use super::catalog_origin::{land, origin, posting, run};
use super::catalog_served::{Wire, adopt, entry, set_status};
use super::live::{Live, live_with};
use super::{args, wire};
use crate::catalog::frames::{CatalogChange, CatalogFrame, CatalogSnapshot, CatalogStatus, CatalogWindowEntry};
use crate::model::{AgentIndicator, AgentStatus, StatusShape};
use crate::persist::RestoreMode;
use crate::remote::frames::PresentationPane;

struct Viewer {
    serial: u64,
    stream: Rc<Wire>,
}

impl Viewer {
    fn open(live: &mut Live) -> Self {
        let (serial, stream) = adopt(&mut live.fixture);
        let viewer = Self { serial, stream };
        viewer.send(live, r#"{"kind":"hello","hello":{"version":1,"windows":true}}"#);
        viewer
    }

    fn send(&self, live: &mut Live, text: &str) {
        live.fixture.core.catalog_line(self.serial, text.as_bytes());
    }

    fn wrapped(&self, live: &mut Live, window: Uuid, frame: &str) {
        let text = format!(
            r#"{{"kind":"catalog.window","window":"{}","frame":{frame}}}"#,
            wire(window)
        );
        self.send(live, &text);
    }

    fn ask(&self, live: &mut Live, window: Uuid) {
        self.wrapped(
            live,
            window,
            r#"{"kind":"hello","hello":{"version":1,"pageRows":true,"activity":true}}"#,
        );
    }

    fn lists(&self) -> Vec<Vec<CatalogWindowEntry>> {
        self.stream
            .frames()
            .into_iter()
            .filter_map(|frame| match frame {
                CatalogFrame::Windows(windows) => Some(windows),
                _ => None,
            })
            .collect()
    }

    fn frames_of(&self, wanted: Uuid) -> Vec<CatalogFrame> {
        self.stream
            .frames()
            .into_iter()
            .filter_map(|frame| match frame {
                CatalogFrame::Window { window, frame } if window == wanted => Some(*frame),
                _ => None,
            })
            .collect()
    }

    fn snapshots_of(&self, window: Uuid) -> Vec<CatalogSnapshot> {
        self.frames_of(window)
            .into_iter()
            .filter_map(|frame| match frame {
                CatalogFrame::Snapshot(snapshot) => Some(snapshot),
                _ => None,
            })
            .collect()
    }

    fn pings(&self) -> usize {
        let is_ping = |frame: &CatalogFrame| *frame == CatalogFrame::Ping;
        self.stream.frames().iter().filter(|frame| is_ping(frame)).count()
    }
}

fn names(list: &[CatalogWindowEntry]) -> Vec<&str> {
    list.iter().map(|entry| entry.name.as_str()).collect()
}

fn window_command(live: &mut Live, cmd: WindowCmd, target: Uuid, args: Args) {
    let response = live.fixture.send(Command::Window(cmd), Some(&wire(target)), args);
    assert!(response.ok, "{response:?}");
    let _ = live.fixture.core.commit();
}

/// Upstream's `anAllWindowsHelloGetsTheWindowListAndEachAskedWindowItsWrappedCatalog`.
#[test]
fn an_all_windows_hello_gets_the_window_list_and_each_asked_window_its_wrapped_catalog() {
    let mut live = origin(0);
    let window = live.fixture.window;
    let other = live.fixture.core.library_mut().new_window(Some("other"));
    let viewer = Viewer::open(&mut live);
    let frames = viewer.stream.frames();
    let [CatalogFrame::Hello(answer), CatalogFrame::Windows(list)] = &frames[..] else {
        panic!("{frames:?}")
    };
    assert_eq!(answer.epoch, None);
    assert_eq!(
        answer.versions.as_ref().and_then(|versions| versions.windows),
        Some(true)
    );
    let ids: Vec<Uuid> = list.iter().map(|entry| entry.id).collect();
    assert_eq!(ids, [window, other]);

    viewer.ask(&mut live, window);
    viewer.ask(&mut live, other);
    let snapshots = viewer.snapshots_of(window);
    assert_eq!(snapshots[0].catalog_id, window);
    assert!(snapshots[0].session(live.session).is_some());
    assert_eq!(viewer.snapshots_of(other)[0].catalog_id, other);

    let target = wire(live.session);
    let rename = args(|a| a.name = Some("renamed".into()));
    let renamed = live
        .fixture
        .send(Command::Session(SessionCmd::Rename), Some(&target), rename);
    assert!(renamed.ok, "{renamed:?}");
    let _ = live.fixture.core.commit();
    let renamed = |frame: &CatalogFrame| {
        matches!(frame, CatalogFrame::Delta { change: CatalogChange::SessionChanged(fields), .. }
            if fields.name == "renamed")
    };
    assert!(viewer.frames_of(window).iter().any(renamed));
    assert!(!viewer.frames_of(other).iter().any(renamed));
}

/// Upstream's `askingForAWindowAgainServesItAfreshOnTheSameStream`.
#[test]
fn asking_for_a_window_again_serves_it_afresh_once() {
    let mut live = origin(0);
    let window = live.fixture.window;
    let viewer = Viewer::open(&mut live);
    viewer.ask(&mut live, window);
    viewer.ask(&mut live, window);
    assert_eq!(viewer.snapshots_of(window).len(), 2);
    let served = &live.fixture.core.catalog.windows[&window];
    assert_eq!(served.activity.subscriber_count(), 1);

    live.host.fail_list("down");
    viewer.ask(&mut live, window);
    assert!(matches!(
        viewer.frames_of(window).last(),
        Some(CatalogFrame::Refused { r#final: false, .. })
    ));
    let served = &live.fixture.core.catalog.windows[&window];
    assert_eq!(
        served.activity.subscriber_count(),
        0,
        "a refused ask leaves nothing served"
    );
}

/// Upstream's reader counts its asks and drops a window's frames until each one is answered.
#[test]
fn each_ask_for_a_window_during_a_read_gets_its_own_answer() {
    let mut live = origin(0);
    let window = live.fixture.window;
    let posted = posting(&mut live);
    let viewer = Viewer::open(&mut live);
    viewer.ask(&mut live, window);
    viewer.ask(&mut live, window);
    assert!(viewer.frames_of(window).is_empty(), "a window waits for its read");
    for answered in [1, 2] {
        land(&mut live, &posted);
        let hellos = |frame: &&CatalogFrame| matches!(frame, CatalogFrame::Hello(_));
        assert_eq!(viewer.frames_of(window).iter().filter(hellos).count(), answered);
        assert_eq!(viewer.snapshots_of(window).len(), answered);
        let served = &live.fixture.core.catalog.windows[&window];
        assert_eq!(served.activity.subscriber_count(), 1);
    }
}

/// A closed window may open again, so its viewer retries; a deleted one is refused for good.
#[test]
fn each_ask_for_a_window_that_goes_during_its_read_is_refused_in_its_wrapper() {
    for delete in [false, true] {
        let mut live = origin(0);
        let window = live.fixture.window;
        let name = live.fixture.core.library().window_name(Some(window));
        let _other = live.fixture.core.library_mut().new_window(Some("other"));
        let posted = posting(&mut live);
        let viewer = Viewer::open(&mut live);
        viewer.ask(&mut live, window);
        viewer.ask(&mut live, window);
        let (cmd, reason) = if delete {
            (WindowCmd::Delete, format!("box has no window {}", wire(window)))
        } else {
            (WindowCmd::Close, format!("window {name} is closed on box"))
        };
        window_command(&mut live, cmd, window, Args::default());
        let refused = CatalogFrame::Refused {
            reason,
            r#final: delete,
        };
        for answered in [1, 2] {
            land(&mut live, &posted);
            assert_eq!(viewer.frames_of(window), vec![refused.clone(); answered]);
        }
        assert!(!viewer.stream.shut.get(), "the other window's frames go on");
        assert!(!live.fixture.core.catalog.windows.contains_key(&window));
    }
}

/// Upstream's `aWatchedPublisherTracksOnlyWhileItHasASubscriber` on a desktop window.
#[test]
fn a_windows_activity_is_projected_only_while_a_viewer_watches_it() {
    let mut live = origin(0);
    let window = live.fixture.window;
    let viewer = Viewer::open(&mut live);
    viewer.ask(&mut live, window);
    let moves = |live: &mut Live, status| {
        let rev = |live: &Live| live.fixture.core.catalog.windows[&window].activity.rev();
        let before = rev(live);
        set_status(&mut live.fixture, live.session, status);
        rev(live) > before
    };
    assert!(moves(&mut live, AgentStatus::Active));
    live.fixture.core.catalog_closed(viewer.serial);
    assert!(!moves(&mut live, AgentStatus::Blocked));
}

/// Upstream's `aRefusedWindowIsRefusedInsideItsWrapperAndTheStreamStays`.
#[test]
fn a_refused_window_is_refused_inside_its_wrapper_and_the_stream_stays() {
    let mut live = origin(0);
    let viewer = Viewer::open(&mut live);
    let unknown = Uuid::from_u128(7);
    let refused = |reason: String, r#final| [CatalogFrame::Refused { reason, r#final }];
    viewer.ask(&mut live, unknown);
    assert_eq!(
        viewer.frames_of(unknown),
        refused(format!("box has no window {}", wire(unknown)), true)
    );

    let window = live.fixture.window;
    viewer.wrapped(&mut live, window, r#"{"kind":"hello","hello":{"version":0}}"#);
    assert_eq!(
        viewer.frames_of(window),
        refused("unsupported catalog version 0".to_owned(), true)
    );
    live.host.fail_list("down");
    viewer.ask(&mut live, window);
    assert_eq!(
        viewer.frames_of(window).last(),
        refused("box could not list its sessions".to_owned(), false).last()
    );
    assert!(!viewer.stream.shut.get());
}

/// Without Live sessions no window is served, so the stream is refused for good.
#[test]
fn without_live_sessions_an_all_windows_hello_is_refused_for_good() {
    let mut live = live_with(0, RestoreMode::None);
    live.fixture.core.serve_origin_windows("box".to_owned(), None);
    let viewer = Viewer::open(&mut live);
    assert_eq!(
        viewer.stream.frames(),
        [CatalogFrame::Refused {
            reason: "box does not run Live sessions, which a remote window needs".to_owned(),
            r#final: true,
        }]
    );
    assert!(viewer.stream.shut.get());
}

/// Upstream's `aWindowLeavingTheListIsDroppedAndTheOthersStay`, with a window that opens and one that is renamed.
#[test]
fn the_window_list_is_sent_again_when_a_window_opens_is_renamed_or_closes() {
    let mut live = origin(0);
    let window = live.fixture.window;
    let first = live.fixture.core.library().window_name(Some(window));
    let viewer = Viewer::open(&mut live);
    viewer.ask(&mut live, window);
    let _ = live.fixture.core.commit();
    assert_eq!(viewer.lists().len(), 1, "an unchanged list is not repeated");

    let other = live.fixture.core.library_mut().new_window(Some("other"));
    let _ = live.fixture.core.commit();
    viewer.ask(&mut live, other);
    window_command(
        &mut live,
        WindowCmd::Rename,
        other,
        args(|a| a.name = Some("logs".into())),
    );
    window_command(&mut live, WindowCmd::Close, window, Args::default());
    let lists = viewer.lists();
    let lists: Vec<Vec<&str>> = lists.iter().map(|list| names(list)).collect();
    assert_eq!(
        lists,
        [
            vec![first.as_str()],
            vec![first.as_str(), "other"],
            vec![first.as_str(), "logs"],
            vec!["logs"],
        ]
    );
    assert!(!viewer.stream.shut.get(), "the other window's frames go on");
    assert_eq!(
        live.fixture.core.catalog.windows[&window].activity.subscriber_count(),
        0
    );
    assert_eq!(live.fixture.core.catalog.windows[&other].activity.subscriber_count(), 1);

    window_command(&mut live, WindowCmd::Select, window, Args::default());
    viewer.ask(&mut live, window);
    assert_eq!(viewer.snapshots_of(window).len(), 2);
}

/// Upstream's `anAllWindowsViewerLeavingItsPingUnansweredIsClosedWithNoWindowAsked` and
/// `anAnsweredPingKeepsAnAllWindowsViewerWithNoWindowAsked`.
#[test]
fn a_viewer_that_asked_for_no_window_is_kept_only_while_it_answers() {
    let mut live = origin(0);
    let viewer = Viewer::open(&mut live);
    let start = Instant::now();
    let later = |seconds| start + Duration::from_secs(seconds);
    live.fixture.core.beat_window_streams(start);
    viewer.send(&mut live, r#"{"kind":"ack"}"#);
    live.fixture.core.beat_window_streams(later(40));
    live.fixture.core.beat_window_streams(later(60));
    assert!(!viewer.stream.shut.get());
    assert_eq!(viewer.pings(), 3);
    live.fixture.core.beat_window_streams(later(71));
    assert!(viewer.stream.shut.get());
}

/// Upstream's `aWindowsPingIsAnsweredInsideItsWrapperAndKeepsItServed`.
#[test]
fn pings_are_answered_where_they_came_from() {
    let mut live = origin(0);
    let window = live.fixture.window;
    let viewer = Viewer::open(&mut live);
    viewer.ask(&mut live, window);
    viewer.wrapped(&mut live, window, r#"{"kind":"ping"}"#);
    assert_eq!(viewer.frames_of(window).last(), Some(&CatalogFrame::Ack));
    viewer.send(&mut live, r#"{"kind":"ping"}"#);
    assert_eq!(viewer.stream.frames().last(), Some(&CatalogFrame::Ack));
    assert!(live.fixture.core.catalog_heartbeat());
    assert_eq!(viewer.pings(), 1);
    assert_eq!(viewer.frames_of(window).last(), Some(&CatalogFrame::Ping));
    // a hello deadline spares an all-windows viewer that asked for nothing yet
    live.fixture.core.catalog_hello_deadline(viewer.serial);
    assert!(!viewer.stream.shut.get());
}

/// Upstream's `closingTheStreamReleasesEveryWindow`, and a stream whose queue is full is closed whole.
#[test]
fn a_stalled_window_closes_the_stream_and_closing_it_releases_every_window() {
    let mut live = origin(0);
    let window = live.fixture.window;
    let viewer = Viewer::open(&mut live);
    viewer.ask(&mut live, window);
    let watching = |live: &Live| live.fixture.core.catalog.windows[&window].activity.subscriber_count();
    let second = Viewer::open(&mut live);
    second.ask(&mut live, window);
    assert_eq!(watching(&live), 2);
    live.fixture.core.catalog_closed(second.serial);
    assert_eq!(watching(&live), 1);

    viewer.stream.full.set(true);
    let _ = live.fixture.core.catalog_heartbeat();
    assert!(viewer.stream.shut.get());
    assert_eq!(watching(&live), 0);
}

fn status_of(live: &mut Live, indicator: AgentIndicator) -> CatalogStatus {
    let (window, id) = (live.fixture.window, live.session);
    live.fixture.store_mut().unwrap().set_agent_indicator(indicator, id);
    let snapshot = live.fixture.core.origin_source(window, crate::catalog::Feed::Activity);
    entry(&snapshot.unwrap(), id).fields.status.expect("a status")
}

/// The status a desktop app's rows carry is the glyph it draws: a per-call override, else the settings (upstream's
/// #1226); a row whose panes all stopped keeps its status and stops blinking.
#[test]
fn a_status_carries_the_look_the_host_shows() {
    let mut live = origin(0);
    run(&live, live.left);
    let viewer = Viewer::open(&mut live);
    let window = live.fixture.window;
    viewer.ask(&mut live, window);
    live.fixture.core.update_settings(|settings| {
        settings.blocked_status_color_hex = Some(" #102030 ".to_owned());
        settings.blocked_status_shape = Some("diamond".to_owned());
        settings.active_status_color_hex = Some("red".to_owned());
    });
    let blocked = AgentIndicator {
        status: AgentStatus::Blocked,
        blink: true,
        ..AgentIndicator::default()
    };
    let expected = CatalogStatus {
        state: AgentStatus::Blocked,
        pane: PresentationPane::Identity(live.left),
        color: Some("#102030".to_owned()),
        shape: Some("diamond".to_owned()),
        blink: Some(true),
    };
    assert_eq!(status_of(&mut live, blocked.clone()), expected);
    let called = AgentIndicator {
        color: Some("#aabbcc".to_owned()),
        shape: Some(StatusShape::Circle),
        ..blocked.clone()
    };
    assert_eq!(
        status_of(&mut live, called),
        CatalogStatus {
            color: Some("#aabbcc".to_owned()),
            shape: Some("circle".to_owned()),
            ..expected.clone()
        }
    );
    let active = AgentIndicator {
        status: AgentStatus::Active,
        ..AgentIndicator::default()
    };
    let plain = status_of(&mut live, active);
    assert_eq!(
        (plain.color, plain.shape.as_deref(), plain.blink),
        (None, Some("circle"), None)
    );

    let _ = ngterm_host::SessionHost::kill(&*live.host, &crate::live::daemon_name(live.left), true);
    let _ = live.fixture.core.pane_held(live.session, &wire(live.left));
    let _ = live.fixture.core.commit();
    assert_eq!(
        status_of(&mut live, blocked),
        CatalogStatus {
            blink: None,
            ..expected
        }
    );
}
