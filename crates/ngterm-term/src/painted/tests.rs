//! A painted pane on every OS: what the painter draws reaches the terminal, an update repaints in place, a resize keeps
//! the frame, and the body file's removal ends the pane with status 0. Each wait follows the pane's own wake, never a
//! poll; only a stale frame is read again without one.

use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use crate::{ExitStatus, FrameSnapshot, GridSize, Pane, PaneConfig, PaneEvent};

const SIZE: GridSize = GridSize {
    cols: 20,
    rows: 4,
    cell_width: 8,
    cell_height: 16,
};
/// How long a screen or wake may take before the test fails, not a pacing delay.
const WAKE_LIMIT: Duration = Duration::from_secs(20);

/// A painted pane over `file`, and the wakes it sends.
fn painted(file: &Path) -> (Pane, Receiver<()>) {
    painted_with(file, |_| {})
}

fn painted_with(file: &Path, configure: impl FnOnce(&mut PaneConfig)) -> (Pane, Receiver<()>) {
    let (woke, wakes) = mpsc::channel();
    let woke = std::sync::Mutex::new(woke);
    let mut config = PaneConfig::new(SIZE);
    config.wake = Some(Arc::new(move || {
        let _ = woke.lock().unwrap().send(());
    }));
    configure(&mut config);
    (Pane::paint(file.to_path_buf(), &config).unwrap(), wakes)
}

#[test]
fn a_panel_counts_by_cluster_whatever_the_setting_of_the_other_terminals() {
    const FAMILY: &str = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("body.txt");
    write_body(&file, &format!("20 4 0 0 0.05 - 0\n{FAMILY}{FAMILY}\n"));
    let (pane, wakes) = painted_with(&file, |config| config.grapheme_clusters = false);

    until_screen(
        &pane,
        &wakes,
        &["", &format!("        {FAMILY}{FAMILY}"), "", ""],
        &mut Vec::new(),
    );

    let row = &pane.frame().frame.rows[1];
    assert_eq!([8, 10].map(|column| row.text(column)), [FAMILY, FAMILY]);
}

/// Writes `body` as the core does: a staging file renamed over the body.
fn write_body(file: &Path, body: &str) {
    let staging = file.with_extension("txt.tmp");
    std::fs::write(&staging, body).unwrap();
    std::fs::rename(&staging, file).unwrap();
}

/// Waits for wakes until the screen's lines are `expected`, collecting the events on the way. A stale frame (a lock
/// was busy) is read again at once, as a frontend asks for another: the wake for what it missed may have come before.
fn until_screen(pane: &Pane, wakes: &Receiver<()>, expected: &[&str], events: &mut Vec<PaneEvent>) {
    until_screen_with(pane, wakes, expected, events, Instant::now() + WAKE_LIMIT, || {
        pane.frame()
    });
}

/// The same wait with a frame reader and deadline supplied so tests can force a stale read and a timeout.
fn until_screen_with(
    pane: &Pane,
    wakes: &Receiver<()>,
    expected: &[&str],
    events: &mut Vec<PaneEvent>,
    deadline: Instant,
    mut read: impl FnMut() -> FrameSnapshot,
) {
    loop {
        let snapshot = read();
        let lines = snapshot.frame.lines();
        events.extend(pane.take_events());
        if lines.iter().map(|line| line.trim_end()).eq(expected.iter().copied()) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "screen stayed {lines:?} (stale: {}), waiting for {expected:?}",
            snapshot.stale
        );
        if snapshot.stale {
            std::thread::yield_now();
            continue;
        }
        wakes
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap_or_else(|_| panic!("no wake while the screen shows {lines:?}, waiting for {expected:?}"));
    }
}

/// Waits for wakes until the pane reports its end.
fn until_exited(pane: &Pane, wakes: &Receiver<()>) -> ExitStatus {
    loop {
        let _ = pane.frame();
        if let Some(status) = pane.take_events().into_iter().find_map(|event| match event {
            PaneEvent::Exited(status) => Some(status),
            _ => None,
        }) {
            return status;
        }
        wakes.recv_timeout(WAKE_LIMIT).expect("the pane ends");
    }
}

#[test]
fn a_painted_pane_shows_its_body_repaints_an_update_and_ends_with_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("body.txt");
    write_body(&file, "20 4 0 0 0.05 - 0\nready\n");
    let (pane, wakes) = painted(&file);
    assert_eq!(pane.pid(), None, "no child");
    let mut events = Vec::new();
    until_screen(&pane, &wakes, &["", "       ready", "", ""], &mut events);
    assert!(pane.write(b"ignored").is_ok(), "input is dropped, not refused");

    write_body(&file, "20 4 1 0 0.05 - 0 * *\nsecond\n\ndone\n");
    until_screen(&pane, &wakes, &["      * second", "", "        done", ""], &mut events);

    let wide = GridSize { cols: 30, ..SIZE };
    pane.resize(wide).unwrap();
    write_body(&file, "30 4 0 0 0.05 - 0\nwider\n");
    until_screen(&pane, &wakes, &["", "            wider", "", ""], &mut events);
    assert!(
        !events.iter().any(|event| matches!(event, PaneEvent::Exited(_))),
        "the painter runs while its file is there: {events:?}"
    );

    std::fs::remove_file(&file).unwrap();
    let status = until_exited(&pane, &wakes);
    assert_eq!((status.code, status.signal), (0, None));
}

#[test]
fn a_painted_pane_without_its_file_ends_at_once_and_one_dropped_stops_painting() {
    let dir = tempfile::tempdir().unwrap();
    let (gone, wakes) = painted(&dir.path().join("missing.txt"));
    assert_eq!(until_exited(&gone, &wakes).code, 0);

    let file = dir.path().join("body.txt");
    write_body(&file, "20 4 0 0 0.05 - 0\nkept\n");
    let (pane, wakes) = painted(&file);
    until_screen(&pane, &wakes, &["", "        kept", "", ""], &mut Vec::new());
    // dropping joins the pane's worker; the painter's thread leaves without reporting an end
    drop(pane);
    assert!(file.exists(), "the pane never removes the body");
}

#[test]
fn a_stale_frame_is_read_again_without_another_wake() {
    let (pane, _feed, _out) = Pane::stream(&PaneConfig::new(SIZE)).unwrap();
    let (_woke, wakes) = mpsc::channel();
    let mut stale_read = false;
    until_screen_with(
        &pane,
        &wakes,
        &["kept", "", "", ""],
        &mut Vec::new(),
        Instant::now() + WAKE_LIMIT,
        || {
            if stale_read {
                pane.frame()
            } else {
                // the terminal has changed, but the busy lock makes this read return the old published frame
                let mut vt = crate::pane::lock(&pane.shared().vt);
                vt.terminal.vt_write(b"kept");
                let snapshot = pane.frame();
                assert!(snapshot.stale);
                assert!(!snapshot.frame.lines().iter().any(|line| line.contains("kept")));
                stale_read = true;
                // releasing the lock sends no wake: only another read can see the new frame
                snapshot
            }
        },
    );
    assert!(stale_read, "the wait read a stale, mismatching frame");
    assert!(wakes.try_recv().is_err(), "no wake was sent");
}

#[test]
#[should_panic(expected = "screen stayed")]
fn a_screen_wait_fails_at_its_deadline_even_when_every_frame_is_stale() {
    let (pane, _feed, _out) = Pane::stream(&PaneConfig::new(SIZE)).unwrap();
    let (_woke, wakes) = mpsc::channel();
    let _vt = crate::pane::lock(&pane.shared().vt);
    until_screen_with(&pane, &wakes, &["never"], &mut Vec::new(), Instant::now(), || {
        pane.frame()
    });
}
