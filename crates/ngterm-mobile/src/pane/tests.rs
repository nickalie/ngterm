//! The pane without the actor: its terminal's configuration, the gone guard's line at the end of a channel's output,
//! the slot, the writer's end, and the drain before a chat action or the attach's end (through the actor, a wake can
//! apply the events first). The attach, its threads and how it ends run through the actor (`actor/pane_tests.rs`).

use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::thread;

use ngterm_core::live::daemon_name;
use ngterm_core::live::lead::{LeadNotice, LeadRole};
use ngterm_core::remote::ssh::SESSION_GONE;
use ngterm_proto::ControlLiveEndpoint;
use std::time::{Duration, Instant};

use ngterm_term::{ClipboardAnswer, GridSize, Outgoing, PaneEvent, Progress, StreamOut};
use tokio::sync::mpsc;
use uuid::Uuid;

use super::{Note, Panes, Phase, Tail, Target, config};
use crate::api::{Machine, PaneSlot};
use crate::transport::fake::{FakeConnection, FakeTransport};
use crate::transport::{Channel, ChannelEnd, ChannelInput, Connection, Learned, Transport, TransportError};

#[test]
fn a_shown_panes_terminal_has_kitty_images_off_and_wakes_its_owner() {
    let size = GridSize {
        cols: 80,
        rows: 24,
        cell_width: 9,
        cell_height: 18,
    };
    let config = config(size, Arc::new(|| {}));
    assert_eq!(
        config.kitty_image_limit, 0,
        "the attach client's probe reports no support"
    );
    assert_eq!(config.size, size);
    assert!(config.wake.is_some());
}

#[test]
fn the_gone_guards_line_is_found_at_the_end_of_the_output_only() {
    let mut tail = Tail::default();
    tail.push(b"some output\r\n");
    assert!(!tail.is_gone());
    tail.push(format!("{SESSION_GONE}\r\n").as_bytes());
    assert!(tail.is_gone(), "the guard's line ends the output");

    let mut split = Tail::default();
    for byte in format!("{}{SESSION_GONE}\n", "x".repeat(4096)).bytes() {
        split.push(&[byte]);
    }
    assert!(split.is_gone(), "found across reads, after long output");

    let mut later = Tail::default();
    later.push(format!("{SESSION_GONE}\r\n$ ").as_bytes());
    assert!(!later.is_gone(), "a line printed earlier is not the attach's end");
}

#[test]
fn the_gone_guards_line_is_found_before_the_attach_clients_restore() {
    // Mobile sends a LeadAttachment: current remote clients use MANAGED_RESTORE from ngterm-session's
    // `cli/attach.rs` (SGR, input-report DECRSTs and OSC colour resets). Keep older clients' RIS case too.
    let managed = "\x1b[0m\x1b[?9l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[?1004l\x1b[?2004l\x1b[?2031l\x1b[?2048l\x1b]110\x1b\\\x1b]111\x1b\\\x1b]112\x1b\\";
    let unmanaged = "\x1bc\x1b]110\x1b\\\x1b]111\x1b\\\x1b]112\x1b\\";
    for restore in [managed, unmanaged] {
        let ended = format!("{SESSION_GONE}\r\n{restore}");
        assert!(ended.len() <= Tail::KEEP, "the guard and cleanup fit the tail");
        let mut tail = Tail::default();
        tail.push(&[b'x'; 4096]);
        tail.push(b"\x1b[2J\x1b[H");
        for byte in ended.bytes() {
            tail.push(&[byte]);
        }
        assert!(tail.is_gone(), "escape sequences after the line are not output");

        tail.push(&vec![b'\r'; Tail::KEEP - ended.len()]);
        assert!(tail.is_gone(), "the entire guard still fits at the tail's boundary");
        tail.push(b"\r");
        assert!(!tail.is_gone(), "a truncated guard cannot identify a gone session");

        let mut later = Tail::default();
        later.push(format!("{ended}$ ").as_bytes());
        assert!(!later.is_gone(), "text after the cleanup still is output");
    }

    let mut bell = Tail::default();
    bell.push(format!("{SESSION_GONE}\r\n\x1b]110\x07\x1b[0m\r\n").as_bytes());
    assert!(bell.is_gone(), "nor are a BEL-ended OSC and a CSI");
}

#[test]
fn the_attach_clients_failure_line_at_the_end_of_the_output_counts_as_gone() {
    // what ngterm-session's attach client writes as its server dies under it: its reset, then its failure line
    let socket = format!(
        "/var/folders/{}/ngterm-live-0123456789abcdef/server.sock",
        "x".repeat(200)
    );
    let failed = format!(
        "ngterm-session attach: lost the connection to the live session server: no live session server runs at \
         {socket}\r\n"
    );
    let mut tail = Tail::default();
    tail.push(&[b'x'; 4096]);
    tail.push(format!("\r\n$ \x1bc\x1b]110\x1b\\\x1b]111\x1b\\\x1b]112\x1b\\{failed}").as_bytes());
    assert!(tail.is_gone(), "the failure line after the reset, on the prompt's line");

    let mut later = Tail::default();
    later.push(format!("{failed}$ ").as_bytes());
    assert!(
        !later.is_gone(),
        "a failure line printed earlier is not the attach's end"
    );

    let mut plain = Tail::default();
    plain.push(b"make: *** [all] Error 1\r\n");
    assert!(!plain.is_gone(), "a program's own exit 1");
}

#[test]
fn a_terminal_installed_after_a_resize_raced_its_build_takes_the_new_grid() {
    let built = GridSize {
        cols: 80,
        rows: 24,
        cell_width: 9,
        cell_height: 18,
    };
    let slot = PaneSlot::new(built, Arc::new(|| {}));
    let (terminal, _feed, out) = ngterm_term::Pane::stream(&config(built, Arc::new(|| {}))).unwrap();
    // the view's resize lands between the build and the install
    let resized = GridSize { cols: 100, ..built };
    slot.set_size(resized);
    slot.install(Arc::new(terminal), built);
    assert_eq!(
        out.next(Some(Duration::from_secs(1))).unwrap(),
        Some(Outgoing::Resize(resized)),
        "the new terminal follows the grid the view gave"
    );

    // without a race nothing is resized
    let (terminal, _feed, out) = ngterm_term::Pane::stream(&config(resized, Arc::new(|| {}))).unwrap();
    slot.install(Arc::new(terminal), resized);
    assert_eq!(out.next(Some(Duration::from_millis(50))).unwrap(), None);
}

#[test]
fn the_views_theme_reaches_the_terminal_in_place_and_every_later_one() {
    use crate::api::{Pane, PaneColorScheme, PaneColors, PaneInputError};

    let grid = GridSize {
        cols: 10,
        rows: 2,
        cell_width: 9,
        cell_height: 18,
    };
    let slot = Arc::new(PaneSlot::new(grid, Arc::new(|| {})));
    let pane = Pane::new("pane".to_owned(), Arc::clone(&slot));
    let colors = PaneColors {
        foreground: 0xffe3_e8ea,
        background: 0xff1b_2226,
        cursor: Some(0xffe3_884f),
        palette: vec![0xff2a_343a, 0xffe5_675c],
    };
    // with no terminal yet the theme is kept for the first one
    pane.set_colors(colors.clone(), PaneColorScheme::Dark).unwrap();
    let (first, _feed, _out) = ngterm_term::Pane::stream(&config(grid, Arc::new(|| {}))).unwrap();
    slot.install(Arc::new(first), grid);
    // a frame taken while the terminal's IO thread holds its lock is the previous one, marked stale: wait for a
    // fresh one
    let theme = |slot: &PaneSlot| {
        let terminal = slot.terminal().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let snapshot = terminal.frame();
            if !snapshot.stale || Instant::now() > deadline {
                return snapshot.frame.colors.clone();
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    let drawn = theme(&slot);
    assert_eq!(drawn.foreground, ngterm_term::Rgb::new(0xe3, 0xe8, 0xea));
    assert_eq!(drawn.background, ngterm_term::Rgb::new(0x1b, 0x22, 0x26));
    assert_eq!(drawn.cursor, Some(ngterm_term::Rgb::new(0xe3, 0x88, 0x4f)));
    assert_eq!(drawn.palette[1], ngterm_term::Rgb::new(0xe5, 0x67, 0x5c));

    // a change reaches the terminal in place, and a reattach's fresh terminal starts from it
    let light = PaneColors {
        background: 0xfff6_f8f8,
        cursor: None,
        ..colors
    };
    pane.set_colors(light, PaneColorScheme::Light).unwrap();
    assert_eq!(theme(&slot).background, ngterm_term::Rgb::new(0xf6, 0xf8, 0xf8));
    let (again, _feed, _out) = ngterm_term::Pane::stream(&config(grid, Arc::new(|| {}))).unwrap();
    slot.install(Arc::new(again), grid);
    let reattached = theme(&slot);
    assert_eq!(reattached.background, ngterm_term::Rgb::new(0xf6, 0xf8, 0xf8));
    assert_eq!(reattached.cursor, None);

    let too_many = PaneColors {
        foreground: 0,
        background: 0,
        cursor: None,
        palette: vec![0; 257],
    };
    assert!(matches!(
        pane.set_colors(too_many, PaneColorScheme::Light),
        Err(PaneInputError::Refused { .. })
    ));
}

#[test]
fn escape_sequences_are_dropped_whole_and_an_unfinished_one_at_the_end_too() {
    assert_eq!(
        super::without_escapes(b"a\x1b[1;31mb\x1b]0;title\x07c\x1bPq\x1b\\d\x1bce"),
        b"abcde"
    );
    assert_eq!(super::without_escapes(b"gone\r\n\x1b"), b"gone\r\n", "a lone ESC last");
    assert_eq!(
        super::without_escapes(b"gone\x1b[12"),
        b"gone",
        "a CSI with no final byte"
    );
    assert_eq!(super::without_escapes(b"gone\x1b]110"), b"gone", "an OSC with no end");
}

/// A stream pane's terminal with an OSC 52 read the frontend was asked about and did not answer: the terminal, its
/// output and the read's id.
fn with_a_read_open() -> (Arc<ngterm_term::Pane>, StreamOut, u64) {
    let size = GridSize {
        cols: 80,
        rows: 24,
        cell_width: 9,
        cell_height: 18,
    };
    let (terminal, feed, out) = ngterm_term::Pane::stream(&config(size, Arc::new(|| {}))).unwrap();
    assert!(feed.deliver(b"\x1b]52;c;?\x07"));
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(id) = terminal.take_events().into_iter().find_map(|event| match event {
            PaneEvent::ClipboardRead(request) => Some(request.id),
            _ => None,
        }) {
            return (Arc::new(terminal), out, id);
        }
        assert!(Instant::now() < deadline, "the read never reached the frontend");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_stopped_writer_closes_the_channel_only_after_the_reply_to_a_clipboard_read_still_open() {
    let (terminal, out, read) = with_a_read_open();
    let (channel, mut peer) = Channel::pair();
    let writer = thread::spawn({
        let terminal = Arc::clone(&terminal);
        move || super::write_pane(&out, &channel.writer, &AtomicBool::new(true), terminal)
    });

    // the terminal's worker answers late, as on a loaded machine
    thread::sleep(super::WRITER_POLL * 3);
    assert_eq!(peer.try_input(), None, "the channel waits for the read's reply");
    terminal.answer_clipboard_read(read, ClipboardAnswer::Denied);
    writer.join().unwrap();
    assert_eq!(
        peer.try_input(),
        Some(ChannelInput::Data(b"\x1b]52;c;\x07".to_vec())),
        "the read is denied"
    );
    assert_eq!(peer.try_input(), Some(ChannelInput::Close), "then the channel closes");
}

#[test]
fn a_stopped_writer_closes_the_channel_after_its_longest_wait_with_a_clipboard_read_still_open() {
    let (terminal, out, _read) = with_a_read_open();
    let (channel, mut peer) = Channel::pair();
    let started = Instant::now();
    super::write_pane(&out, &channel.writer, &AtomicBool::new(true), terminal);
    assert!(started.elapsed() >= super::STOPPED_WAIT, "it waits for the reply first");
    assert_eq!(
        peer.try_input(),
        Some(ChannelInput::Close),
        "the channel closes before the terminal's own deny, which comes after 30 s"
    );
}

/// A shown pane whose attach runs.
async fn live() -> Panes<FakeConnection> {
    let machine = Machine {
        id: "m1".to_owned(),
        label: "box".to_owned(),
        host: "box".to_owned(),
        port: 22,
        user: "nick".to_owned(),
        key_id: "key".to_owned(),
        connect_timeout_secs: None,
    };
    let connection = Rc::new(FakeTransport::new().connect(&machine).await.unwrap());
    let (notes, mut inbox) = mpsc::unbounded_channel();
    let mut panes = Panes::new(notes);
    let pane = Uuid::from_u128(7);
    let target = Target {
        machine_id: machine.id,
        session_id: Uuid::from_u128(1).to_string(),
        pane,
        daemon: ngterm_core::live::daemon_name(pane),
        endpoint: serde_json::from_str(r#"{"executable":"/ngterm-session","socketDirectory":"/tmp/ngterm-live-x"}"#)
            .unwrap(),
    };
    let size = GridSize {
        cols: 80,
        rows: 24,
        cell_width: 9,
        cell_height: 18,
    };
    panes.show(target, connection, size).unwrap();
    while panes.shown[0].phase != Phase::Live {
        let note = inbox.recv().await.unwrap();
        panes.note(note);
    }
    panes
}

#[test]
fn a_report_read_after_the_attach_ended_does_not_bring_its_progress_back() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    tokio::task::LocalSet::new().block_on(&runtime, async {
        let report = || vec![PaneEvent::Progress(Progress::Set(34))];
        let told = |panes: &mut Panes<FakeConnection>| {
            let reports = panes.take_progress().into_iter();
            reports
                .map(|(_, report)| report.map(|report| report.percent))
                .collect::<Vec<_>>()
        };
        for end in [
            ChannelEnd::Lost("gone".to_owned()),
            ChannelEnd::Exit {
                code: Some(0),
                signal: None,
            },
        ] {
            let mut panes = live().await;
            panes.handle(0, report());
            assert_eq!(told(&mut panes), [Some(Some(34))]);

            let key = panes.shown[0].key;
            panes.note(Note::Ended { key, end, gone: false });
            panes.handle(0, report());
            assert_eq!(told(&mut panes), [None], "only the end");
        }
    });
}

/// A connection whose channels never open.
struct Silent;

impl Connection for Silent {
    async fn exec(&self, _command: &str, _pty: Option<GridSize>) -> Result<Channel, TransportError> {
        std::future::pending().await
    }

    async fn forward(&self, _host: &str, _port: u16) -> Result<Channel, TransportError> {
        std::future::pending().await
    }

    fn learned(&self) -> Learned {
        Learned::default()
    }

    fn set_learned(&self, _learned: Learned) {}

    fn close(&self) {}

    async fn lost(&self) {
        std::future::pending::<()>().await;
    }
}

/// Runs `check` on a shown pane whose terminal holds a report of `role` behind more notifications than one batch of
/// events, and no wake handled: with the panes, and the pane's machine and session.
fn behind_a_flood(role: &str, check: impl FnOnce(&mut Panes<Silent>, &str, &str, Uuid)) {
    let (machine, session, pane) = ("machine", Uuid::from_u128(1), Uuid::from_u128(2));
    let size = GridSize {
        cols: 80,
        rows: 24,
        cell_width: 9,
        cell_height: 18,
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let local = tokio::task::LocalSet::new();
    local.block_on(&runtime, async {
        let (notes, _noted) = mpsc::unbounded_channel();
        let mut panes = Panes::new(notes);
        let target = Target {
            machine_id: machine.to_owned(),
            session_id: session.to_string(),
            pane,
            daemon: daemon_name(pane),
            endpoint: ControlLiveEndpoint {
                peer: None,
                attach_bridge: None,
                executable: "/ngterm-session".to_owned(),
                socket_directory: "/tmp/ngterm-live-x".to_owned(),
            },
        };
        let (slot, _) = panes.show(target, Rc::new(Silent), size).unwrap();
        let terminal = slot.terminal().unwrap();
        let shown = &mut panes.shown[0];
        let nonce = shown.lead.as_ref().unwrap().attachment().nonce.clone();
        let (feed, _out) = shown.attachment.as_mut().unwrap().ends.take().unwrap();

        let mut output = b"\x1b]9;n\x07".repeat(3000);
        output.extend(format!("\x1b]2;{}{nonce}:{role}:1\x07", LeadNotice::PREFIX).into_bytes());
        assert!(feed.deliver(&output));
        let deadline = Instant::now() + Duration::from_secs(20);
        while terminal.stats().bytes < output.len() as u64 {
            assert!(Instant::now() < deadline, "the terminal never took the output");
            thread::sleep(Duration::from_millis(5));
        }

        check(&mut panes, machine, &session.to_string(), pane);
    });
}

#[test]
fn a_drain_applies_a_role_report_behind_a_flood_of_notifications() {
    behind_a_flood("follower", |panes, machine, session, pane| {
        panes.drain(machine, session, pane);
        let standing = panes.standing(machine, session, pane).unwrap();
        assert_eq!(standing.role, Some(LeadRole::Follower));
    });
}

#[test]
fn an_attach_that_ends_behind_a_flood_lands_after_the_role_report_before_it() {
    behind_a_flood("unowned", |panes, machine, session, pane| {
        let key = panes.standing(machine, session, pane).unwrap().key;
        let handled = panes.note(Note::Ended {
            key,
            end: ChannelEnd::Exit {
                code: Some(0),
                signal: None,
            },
            gone: false,
        });
        assert!(handled.check.is_none(), "the end is the replaced attach's");
        let standing = panes.standing(machine, session, pane).unwrap();
        assert_ne!(standing.key, key, "the leader left: the pane attaches again");
        assert!(!standing.ended);
    });
}
