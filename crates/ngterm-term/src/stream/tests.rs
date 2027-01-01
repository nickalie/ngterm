use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use crate::{ClipboardAnswer, ExitPolicy, ExitStatus, Pane, PaneConfig, PaneEvent, TextRegion};

use super::*;

const SIZE: GridSize = GridSize {
    cols: 20,
    rows: 4,
    cell_width: 8,
    cell_height: 16,
};
const DEADLINE: Duration = Duration::from_secs(10);

const ANIMATION: &[u8] = concat!(
    "\x1b_Ga=T,q=2,f=32,i=1,s=1,v=1,c=1,r=1;/wAA/w==\x1b\\",
    "\x1b_Ga=f,q=2,f=32,i=1,s=1,v=1,z=10000;AAD//w==\x1b\\",
    "\x1b_Ga=a,q=2,i=1,r=1,z=100\x1b\\",
    "\x1b_Ga=a,q=2,i=1,s=3\x1b\\ready",
)
.as_bytes();

#[test]
fn kitty_animation_wakes_and_captures_new_pixels_without_output_even_after_eof() {
    let fixture = stream(PaneConfig::new(SIZE));
    assert!(fixture.feed.deliver(ANIMATION));
    fixture.feed.end_of_output();
    fixture.screen_until("ready");
    let first = fixture.paint();
    let red = &first.kitty.images[0];
    assert_eq!(&*red.pixels, &[255, 0, 0, 255]);
    let bytes = fixture.pane.stats().bytes;
    let deadline = Instant::now() + DEADLINE;
    let next = loop {
        // An EOF wake may still be queued. Consume it and wait for the timer rather than assuming every wake is
        // the animation's; never poll or deliver more output to make the animation progress.
        fixture
            .woken
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("the animation deadline must wake the frontend");
        let next = fixture.paint();
        if next.kitty.images[0].key != red.key {
            break next;
        }
    };
    assert_eq!(&*next.kitty.images[0].pixels, &[0, 0, 255, 255]);
    assert!(next.kitty.images[0].key.generation > red.key.generation);
    assert_eq!(next.kitty.removed, [red.key]);
    assert_eq!(next.kitty.placements[0].image, next.kitty.images[0].key);
    assert_eq!(fixture.pane.stats().bytes, bytes);
    assert_eq!(&*red.pixels, &[255, 0, 0, 255], "previous frames stay immutable");
    fixture.pane.set_kitty_image_limit(0).unwrap();
    assert!(fixture.paint().kitty.images.is_empty());
}

/// A pane for a device with little memory, `limit` bytes of images in it.
fn small(limit: u64) -> Fixture {
    stream(PaneConfig {
        kitty_image_limit: limit,
        kitty_image_memory: crate::ImageMemory::Bounded,
        ..PaneConfig::new(SIZE)
    })
}

#[test]
fn a_frame_tells_when_the_images_changed_and_the_pane_gives_their_pixels() {
    let fixture = small(1 << 20);
    assert!(
        fixture
            .feed
            .deliver(b"\x1b_Ga=T,q=2,f=32,i=1,s=1,v=1,c=2,r=1,C=1;/wAA/w==\x1b\\one")
    );
    fixture.screen_until("one");
    let first = fixture.paint();
    assert_eq!(first.kitty.grid, SIZE);
    let key = first.kitty.images[0].key;
    assert_eq!(&*fixture.pane.kitty_image(key).unwrap().pixels, &[255, 0, 0, 255]);

    assert!(fixture.feed.deliver(b"\r\ntwo"));
    fixture.screen_until("two");
    let text = fixture.paint();
    assert!(text.seq > first.kitty_changed);
    assert_eq!(text.kitty_changed, first.kitty_changed, "text alone changes no image");

    assert!(
        fixture
            .feed
            .deliver(b"\x1b_Ga=d,q=2,d=A\x1b\\\x1b_Ga=T,q=2,f=32,i=2,s=1,v=1,C=1;/wAA/w==\x1b\\three")
    );
    fixture.screen_until("three");
    let second = fixture.paint();
    assert!(second.kitty_changed > text.seq);
    assert!(fixture.pane.kitty_image(key).is_none(), "the frame has no such image");
}

#[test]
fn a_new_grid_changes_what_shows_of_the_images_and_of_none_nothing() {
    let fixture = small(1 << 20);
    // no size in cells, so the placement stays the same and only the grid under it differs
    assert!(
        fixture
            .feed
            .deliver(b"\x1b_Ga=T,q=2,f=32,i=1,s=1,v=1,C=1;/wAA/w==\x1b\\one")
    );
    fixture.screen_until("one");
    let mut before = fixture.paint();
    let denser = GridSize {
        cell_width: SIZE.cell_width * 2,
        cell_height: SIZE.cell_height * 2,
        ..SIZE
    };
    let taller = GridSize {
        rows: SIZE.rows + 1,
        ..denser
    };
    let wider = GridSize {
        cols: SIZE.cols + 1,
        ..taller
    };
    for grid in [denser, taller, wider] {
        fixture.pane.resize(grid).unwrap();
        let resized = fixture.paint();
        assert_eq!(resized.kitty.placements, before.kitty.placements);
        assert_eq!(resized.kitty.grid, grid);
        assert!(resized.kitty_changed > before.seq, "the new grid cuts them elsewhere");
        before = resized;
    }

    assert!(fixture.feed.deliver(b"\x1b_Ga=d,q=2,d=A\x1b\\\r\ntwo"));
    fixture.screen_until("two");
    let none = fixture.paint();
    // stored, and placed nowhere
    assert!(
        fixture
            .feed
            .deliver(b"\x1b_Ga=t,q=2,f=32,i=2,s=1,v=1;/wAA/w==\x1b\\\r\nthree")
    );
    fixture.screen_until("three");
    fixture.pane.resize(SIZE).unwrap();
    let resized = fixture.paint();
    assert!(resized.seq > none.seq);
    assert_eq!(resized.kitty_changed, none.kitty_changed, "a grid cuts no image");
}

/// Sends one command for each number up to `count`, in batches, then waits for them.
fn flood(fixture: &Fixture, count: u32, command: impl Fn(u32) -> String) {
    let flood: String = (1..=count).map(command).collect();
    for part in flood.as_bytes().chunks(64 * 1024) {
        assert!(fixture.feed.deliver(part));
    }
    assert!(fixture.feed.deliver(b"\x1b[Hafter"));
    fixture.screen_until("after");
}

fn allocated(fixture: &Fixture) -> ngterm_ghostty_vt::Allocated {
    lock(&fixture.pane.shared().vt).terminal.allocated().unwrap()
}

fn a_new_image_shows(fixture: &Fixture) {
    assert!(
        fixture
            .feed
            .deliver(b"\x1b_Ga=d,q=2,d=A\x1b\\\x1b[2J\x1b[H\x1b_Ga=T,q=2,f=32,i=1,s=1,v=1;/wAA/w==\x1b\\last")
    );
    fixture.screen_until("last");
    assert_eq!(fixture.paint().kitty.images.len(), 1);
}

#[test]
fn a_flood_of_images_with_no_placement_is_bounded_and_the_pane_goes_on() {
    let fixture = small(8 << 20);
    let batch = 64 * 1024 / 30;
    flood(&fixture, 20_000, |id| {
        format!("\x1b_Ga=t,q=2,i={id},s=1,v=1,f=24;AAAA\x1b\\")
    });
    let held = allocated(&fixture);
    assert!(held.blocks <= ngterm_ghostty_vt::MAX_IMAGE_BLOCKS + batch, "{held:?}");
    a_new_image_shows(&fixture);
}

#[test]
fn a_flood_of_placements_of_one_image_is_bounded_and_the_pane_goes_on() {
    let fixture = small(8 << 20);
    assert!(fixture.feed.deliver(b"\x1b_Ga=t,q=2,f=32,i=1,s=1,v=1;/wAA/w==\x1b\\"));
    flood(&fixture, 20_000, |id| format!("\x1b_Ga=p,q=2,i=1,p={id},C=1\x1b\\"));
    let shown = fixture.paint().kitty.placements.len();
    assert!(shown <= ngterm_ghostty_vt::MAX_IMAGE_PLACEMENTS, "{shown} placements");
    a_new_image_shows(&fixture);
}

#[test]
fn a_flood_of_placements_on_the_screen_that_does_not_show_is_bounded_too() {
    const BATCH: usize = 1_000;
    let fixture = small(8 << 20);
    assert!(fixture.feed.deliver(b"\x1b_Ga=t,q=2,f=32,i=1,s=1,v=1;/wAA/w==\x1b\\"));
    let place = "\x1b_Ga=p,q=2,i=1,C=1\x1b\\".repeat(BATCH);
    let mut most = 0;
    for batch in 0..20 {
        let batch = format!("batch {batch}.");
        // each batch ends on the other screen
        assert!(
            fixture
                .feed
                .deliver(format!("\x1b[?1049l{place}\x1b[?1049h{batch}").as_bytes())
        );
        fixture.screen_until(&batch);
        most = most.max(lock(&fixture.pane.shared().vt).terminal.kitty_placements());
    }
    let bound = ngterm_ghostty_vt::MAX_IMAGE_PLACEMENTS;
    assert!((bound - BATCH..=bound + BATCH).contains(&most), "{most} placements");
    a_new_image_shows(&fixture);
}

/// The chunks of a raw upload of `size` pixels, `bytes` of it, the last chunk left out.
fn upload(id: u32, (width, height): (u32, u32), bytes: usize) -> Vec<u8> {
    const PART: usize = 3072;
    let part = "AAAA".repeat(PART / 3);
    let first = format!("\x1b_Ga=T,q=2,C=1,f=32,i={id},s={width},v={height},m=1;{part}\x1b\\");
    let next = format!("\x1b_Gm=1;{part}\x1b\\");
    (first + &next.repeat(bytes / PART - 1)).into_bytes()
}

const OTHER_SCREEN: &[u8] = b"\x1b[?1049h";
const FIRST_SCREEN: &[u8] = b"\x1b[?1049l";
const END: &[u8] = b"\x1b_Gm=0;\x1b\\";

/// An image almost as large as a limit of 1 MiB lets it be.
const FULL: (u32, u32) = (512, 510);
const FULL_BYTES: usize = 512 * 510 * 4;

/// Such an image on each of the two screens.
fn two_full_screens() -> Fixture {
    let fixture = small(1 << 20);
    for (id, screen) in [(1, FIRST_SCREEN), (2, OTHER_SCREEN)] {
        for bytes in [screen, &upload(id, FULL, FULL_BYTES), END] {
            assert!(fixture.feed.deliver(bytes));
        }
    }
    fixture
}

fn shown(fixture: &Fixture) -> Vec<u32> {
    fixture.paint().kitty.images.iter().map(|image| image.key.id).collect()
}

#[test]
fn an_image_on_its_way_beside_two_full_screens_costs_only_what_it_replaces() {
    let fixture = two_full_screens();
    assert!(fixture.feed.deliver(&upload(3, FULL, FULL_BYTES)));
    assert!(fixture.feed.deliver(b"half"));
    fixture.screen_until("half");
    assert_eq!(shown(&fixture), [2]);
    assert!(fixture.feed.deliver(END));
    assert!(fixture.feed.deliver(b"\x1b[2;1Hwhole"));
    fixture.screen_until("whole");
    assert_eq!(shown(&fixture), [3]);
    assert!(fixture.feed.deliver(FIRST_SCREEN));
    assert!(fixture.feed.deliver(b"first"));
    fixture.screen_until("first");
    assert_eq!(shown(&fixture), [1]);
}

#[test]
fn uploads_that_do_not_end_are_bounded_by_the_limit() {
    let fixture = two_full_screens();
    assert!(fixture.feed.deliver(&upload(3, FULL, FULL_BYTES)));
    assert!(fixture.feed.deliver(FIRST_SCREEN));
    assert!(fixture.feed.deliver(&upload(4, FULL, FULL_BYTES)));
    assert!(fixture.feed.deliver(b"after"));
    fixture.screen_until("after");
    let held = allocated(&fixture);
    assert!(held.bytes <= (2 << 20) + (3 << 19) + (1 << 20), "{held:?}");
    a_new_image_shows(&fixture);
}

fn base64(bytes: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

#[test]
fn a_png_shows_in_the_memory_of_the_pane_and_one_with_no_room_is_refused() {
    let png = |width: u32, height: u32| {
        let mut png = Vec::new();
        let mut encoder = png::Encoder::new(&mut png, width, height);
        encoder.set_color(png::ColorType::Grayscale);
        let pixels = vec![7; width as usize * height as usize];
        encoder.write_header().unwrap().write_image_data(&pixels).unwrap();
        let data = base64(&png);
        format!("\x1b_Ga=T,C=1,f=100,i={width};{data}\x1b\\").into_bytes()
    };
    let fixture = small(1 << 20);
    let before = allocated(&fixture).bytes;
    assert!(fixture.feed.deliver(&png(300, 200)));
    fixture.sent_until(b"i=300;OK");
    assert!(allocated(&fixture).bytes - before >= 300 * 200 * 4);
    let image = Arc::clone(&fixture.paint().kitty.images[0]);
    assert_eq!((image.width, image.height), (300, 200));
    assert!(image.pixels.chunks(4).all(|pixel| pixel == [7, 7, 7, 255]));

    // 4 MiB of pixels, more than one block may have: the storage limit alone would answer ENOMEM
    assert!(fixture.feed.deliver(&png(1024, 1024)));
    fixture.sent_until(b"i=1024;EINVAL");
    a_new_image_shows(&fixture);
}

/// A PNG of this size with no pixels in it, in base64.
fn png_header(width: u32, height: u32) -> String {
    let mut png = Vec::new();
    let mut encoder = png::Encoder::new(&mut png, width, height);
    encoder.set_color(png::ColorType::Rgba);
    drop(encoder.write_header().unwrap());
    let idat = png
        .windows(4)
        .position(|name| name == b"IDAT" || name == b"IEND")
        .unwrap();
    png.truncate(idat - 4);
    png.extend_from_slice(b"\0\0\0\0IDAT\x35\xaf\x06\x1e");
    base64(&png)
}

#[test]
fn a_png_with_a_side_too_long_is_refused_for_it_before_its_pixels() {
    let fixture = stream(PaneConfig::new(SIZE));
    for (id, (width, height), answer) in [
        (1, (10_001, 1), "dimensions too large"),
        (2, (1, 10_001), "dimensions too large"),
        // of a size that fits, so what is missing is the pixels
        (3, (10_000, 1), "invalid data"),
    ] {
        let data = png_header(width, height);
        assert!(
            fixture
                .feed
                .deliver(format!("\x1b_Ga=t,f=100,i={id};{data}\x1b\\").as_bytes())
        );
        fixture.sent_until(format!("i={id};EINVAL: {answer}").as_bytes());
    }
}

#[test]
fn a_png_that_only_claims_its_size_takes_no_time() {
    let data = png_header(8192, 8192);
    let fixture = stream(PaneConfig::new(SIZE));
    // with a write of all those pixels it is half a minute, all of it in one hold of the terminal
    assert!(
        fixture
            .feed
            .deliver(format!("\x1b_Ga=t,f=100,i=1;{data}\x1b\\").repeat(200).as_bytes())
    );
    assert!(fixture.feed.deliver(b"after"));
    fixture.screen_until("after");
    fixture.sent_until(b"i=1;EINVAL");
    let held = Duration::from_nanos(fixture.pane.stats().max_hold_nanos);
    assert!(held < Duration::from_secs(5), "{held:?}");
}

#[test]
fn an_image_over_the_limit_shows_nothing_and_the_program_learns_it() {
    let fixture = small(1 << 20);
    // 1024 x 1024 RGBA, in parts: four times the limit
    let part = "AAAA".repeat(1024);
    let mut image = format!("\x1b_Ga=T,f=32,i=1,s=1024,v=1024,m=1;{part}\x1b\\").into_bytes();
    for _ in 0..1400 {
        image.extend_from_slice(format!("\x1b_Gm=1;{part}\x1b\\").as_bytes());
    }
    image.extend_from_slice(b"\x1b_Gm=0;\x1b\\after");
    for bytes in image.chunks(64 * 1024) {
        assert!(fixture.feed.deliver(bytes));
    }
    fixture.sent_until(b"ENOMEM");
    fixture.screen_until("after");
    assert!(fixture.paint().kitty.images.is_empty());
}

impl Pane {
    /// A frame that shows the terminal now. A stale paint draws the previous frame while the IO thread holds a lock,
    /// and the frontend asks for another one at once.
    pub(crate) fn fresh_frame(&self) -> Arc<crate::Frame> {
        let deadline = Instant::now() + DEADLINE;
        loop {
            let snapshot = self.frame();
            if !snapshot.stale {
                return snapshot.frame;
            }
            assert!(Instant::now() < deadline, "every paint stayed stale");
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

struct Fixture {
    pane: Pane,
    feed: StreamFeed,
    out: StreamOut,
    woken: Receiver<()>,
}

fn stream(config: PaneConfig) -> Fixture {
    let (wake, woken) = mpsc::channel();
    let wake = Mutex::new(wake);
    let config = PaneConfig {
        wake: Some(Arc::new(move || {
            let _ = lock(&wake).send(());
        })),
        ..config
    };
    let (pane, feed, out) = Pane::stream(&config).unwrap();
    Fixture { pane, feed, out, woken }
}

impl Fixture {
    /// Bytes sent to the channel until they hold `want`.
    fn sent_until(&self, want: &[u8]) -> Vec<u8> {
        let deadline = Instant::now() + DEADLINE;
        let mut sent = Vec::new();
        while !sent.windows(want.len()).any(|window| window == want) {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "never sent {want:?}: {sent:?}");
            if let Ok(Some(Outgoing::Bytes(bytes))) = self.out.next(Some(left)) {
                sent.extend(bytes);
            }
        }
        sent
    }

    fn event(&self, matches: impl Fn(&PaneEvent) -> bool) -> PaneEvent {
        let deadline = Instant::now() + DEADLINE;
        loop {
            if let Some(event) = self.pane.take_events().into_iter().find(&matches) {
                return event;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "no such event");
            let _ = self.woken.recv_timeout(left);
        }
    }

    fn paint(&self) -> Arc<crate::Frame> {
        self.pane.fresh_frame()
    }

    fn screen_until(&self, want: &str) {
        let deadline = Instant::now() + DEADLINE;
        while !self.pane.read_text(TextRegion::Viewport).unwrap().contains(want) {
            assert!(Instant::now() < deadline, "never showed {want:?}");
            let _ = self.woken.recv_timeout(Duration::from_millis(50));
        }
    }
}

#[test]
fn output_reaches_the_screen_and_the_terminal_answers_through_the_channel() {
    let fixture = stream(PaneConfig::new(SIZE));
    assert!(fixture.feed.deliver(b"hello\x1b[6n"));
    fixture.screen_until("hello");
    // the cursor position report, after "hello" on the first row
    fixture.sent_until(b"\x1b[1;6R");
    let frame = fixture.paint();
    assert_eq!(frame.rows.len(), usize::from(SIZE.rows));
}

#[test]
fn progress_and_program_status_reports_become_events_in_order() {
    use crate::{ProgramNeed, ProgramState, ProgramStatus, Progress};
    let fixture = stream(PaneConfig::new(SIZE));
    fixture.feed.deliver(
        concat!(
            "\x1b]9;4;2;30\x07\x1b]9;4;3\x07\x1b]9;4;4;70\x07",
            "\x1b]7501;state=error:id=job:app=make:msg=ZmFpbGVk\x07",
            "\x1b]7501;state=blocked:kind=question:progress=40\x07",
            "\x1b]7501;state=blocked:kind=auth:title=SGk=\x07done",
        )
        .as_bytes(),
    );
    fixture.screen_until("done");
    let events: Vec<_> = fixture
        .pane
        .take_events()
        .into_iter()
        .filter(|event| matches!(event, PaneEvent::Progress(_) | PaneEvent::ProgramStatus(_)))
        .collect();
    let status = |state, need, progress, id: &str, app: &str, title: &str, message: &str| {
        PaneEvent::ProgramStatus(ProgramStatus {
            state,
            need,
            progress,
            id: id.into(),
            app: app.into(),
            title: title.into(),
            message: message.into(),
        })
    };
    assert_eq!(
        events,
        [
            PaneEvent::Progress(Progress::Error(Some(30))),
            PaneEvent::Progress(Progress::Indeterminate),
            PaneEvent::Progress(Progress::Pause(Some(70))),
            status(
                ProgramState::Error,
                ProgramNeed::None,
                None,
                "job",
                "make",
                "",
                "failed"
            ),
            status(ProgramState::Blocked, ProgramNeed::Question, Some(40), "", "", "", ""),
            status(ProgramState::Blocked, ProgramNeed::Auth, None, "", "", "Hi", ""),
        ]
    );
}

#[test]
fn input_and_resizes_go_out_in_order() {
    let fixture = stream(PaneConfig::new(SIZE));
    fixture.pane.write(b"ls\r").unwrap();
    let bigger = GridSize { cols: 40, ..SIZE };
    fixture.pane.resize(bigger).unwrap();
    fixture.pane.write(b"x").unwrap();
    assert_eq!(fixture.out.next(None), Ok(Some(Outgoing::Bytes(b"ls\r".to_vec()))));
    assert_eq!(fixture.out.next(None), Ok(Some(Outgoing::Resize(bigger))));
    assert_eq!(fixture.out.next(None), Ok(Some(Outgoing::Bytes(b"x".to_vec()))));
    assert_eq!(fixture.out.next(Some(Duration::from_millis(10))), Ok(None));
}

#[test]
fn input_past_the_write_limit_is_refused_and_replies_are_not() {
    let fixture = stream(PaneConfig {
        write_limit: 4,
        ..PaneConfig::new(SIZE)
    });
    fixture.pane.write(b"abcd").unwrap();
    assert_eq!(fixture.pane.write(b"e"), Err(PaneError::Backpressure));
    assert_eq!(fixture.pane.queued_input(), 4);
    fixture.feed.deliver(b"\x1b[5n");
    fixture.sent_until(b"abcd\x1b[0n");
    fixture.pane.write(b"e").unwrap();
}

#[test]
fn an_empty_queue_takes_input_past_the_write_limit() {
    // a paste larger than the limit goes out whole, as on a PTY or live pane
    let fixture = stream(PaneConfig {
        write_limit: 4,
        ..PaneConfig::new(SIZE)
    });
    fixture.pane.write(b"abcde").unwrap();
    assert_eq!(fixture.pane.queued_input(), 5);
    assert_eq!(fixture.pane.write(b"f"), Err(PaneError::Backpressure));
    assert_eq!(fixture.out.next(None), Ok(Some(Outgoing::Bytes(b"abcde".to_vec()))));
    fixture.pane.write(b"f").unwrap();
}

#[test]
fn a_clipboard_read_waits_for_the_frontends_answer() {
    let fixture = stream(PaneConfig::new(SIZE));
    fixture.feed.deliver(b"\x1b]52;c;?\x07after");
    let PaneEvent::ClipboardRead(request) = fixture.event(|event| matches!(event, PaneEvent::ClipboardRead(_))) else {
        unreachable!()
    };
    // the output after the read waits for its answer
    assert!(!fixture.pane.read_text(TextRegion::Viewport).unwrap().contains("after"));
    fixture
        .pane
        .answer_clipboard_read(request.id, ClipboardAnswer::Text(Some("hi".to_owned())));
    fixture.sent_until(b"\x1b]52;c;aGk=");
    fixture.screen_until("after");
}

#[test]
fn the_programs_end_is_reported_once_and_the_pane_drop_ends_both_sides() {
    let fixture = stream(PaneConfig::new(SIZE));
    fixture.feed.deliver(b"bye");
    fixture.feed.end_of_output();
    fixture.feed.exited(Some(3), None);
    fixture.feed.exited(Some(4), None);
    let exited = fixture.event(|event| matches!(event, PaneEvent::Exited(_)));
    assert_eq!(
        exited,
        PaneEvent::Exited(ExitStatus {
            code: 3,
            unknown: false,
            signal: None,
            held: false
        })
    );
    let Fixture { pane, feed, out, .. } = fixture;
    drop(pane);
    assert_eq!(out.next(None), Err(PaneError::Closed));
    assert!(!feed.deliver(b"late"));
}

#[test]
fn a_reader_past_the_high_mark_waits_until_the_pane_catches_up() {
    let fixture = stream(PaneConfig::new(SIZE));
    // an unanswered clipboard read holds the output back, so the mailbox fills
    fixture.feed.deliver(b"\x1b]52;c;?\x07");
    let PaneEvent::ClipboardRead(request) = fixture.event(|event| matches!(event, PaneEvent::ClipboardRead(_))) else {
        unreachable!()
    };
    let Fixture { pane, feed, out, .. } = fixture;
    let feed = Arc::new(feed);
    let reader = {
        let feed = Arc::clone(&feed);
        std::thread::spawn(move || feed.deliver(&vec![b'x'; crate::mailbox::HIGH_WATER]))
    };
    std::thread::sleep(Duration::from_millis(100));
    assert!(!reader.is_finished(), "the reader went on past the high mark");
    pane.answer_clipboard_read(request.id, ClipboardAnswer::Denied);
    assert!(reader.join().unwrap());
    drop(out);
}

const FLOOD: usize = 12_000;

/// A pane whose worker sleeps behind a queue full of notifications, with the last of [`FLOOD`] and `after` still to
/// feed: only a take of the frontend wakes it.
fn stopped_by_a_flood() -> Fixture {
    let fixture = stream(PaneConfig::new(SIZE));
    let deadline = Instant::now() + DEADLINE;
    while !fixture.pane.io_idle() {
        assert!(Instant::now() < deadline, "the worker never waited for output");
        std::thread::sleep(Duration::from_millis(1));
    }
    let (sleeps, asleep) = mpsc::channel();
    fixture.feed.shared.mailbox().signal_wait(sleeps);
    // one delivery, so the worker's next sleep is the one between two slices of it
    let mut output = b"\x1b]9;n\x07".repeat(FLOOD);
    output.extend(b"after");
    assert!(fixture.feed.deliver(&output));
    asleep.recv_timeout(DEADLINE).expect("the worker never slept");
    let fed = fixture.pane.stats().bytes;
    assert!(
        0 < fed && fed < output.len() as u64,
        "the worker stopped after {fed} bytes"
    );
    fixture
}

#[test]
fn one_take_for_each_wake_gives_a_whole_flood_and_the_output_after_it() {
    let fixture = stopped_by_a_flood();
    let mut taken = 0;
    while taken < FLOOD {
        fixture
            .woken
            .recv_timeout(DEADLINE)
            .unwrap_or_else(|_| panic!("no wake for the rest after {taken} events"));
        taken += fixture.pane.take_events().len();
    }
    assert_eq!(taken, FLOOD);
    fixture.screen_until("after");
}

#[test]
fn one_take_of_all_waiting_events_lets_the_output_after_them_through() {
    let fixture = stopped_by_a_flood();
    assert!(fixture.pane.take_waiting_events().len() > crate::events::BATCH);
    fixture.screen_until("after");
}

#[test]
fn a_reply_flood_is_capped_as_the_pty_actors_is() {
    // the program floods queries and reads no input: replies past the cap are dropped, never queued without bound
    let outbound = Outbound::new(4);
    outbound.push_reply(&vec![0; REPLY_CAP]);
    outbound.push_reply(b"one too many");
    assert_eq!(outbound.queued(), REPLY_CAP);
    // a write limit above the cap raises it, as the actor's does
    let roomy = Outbound::new(REPLY_CAP + 8);
    roomy.push_reply(&vec![0; REPLY_CAP]);
    roomy.push_reply(b"8 bytes!");
    assert_eq!(roomy.queued(), REPLY_CAP + 8);
    roomy.push_reply(b"x");
    assert_eq!(roomy.queued(), REPLY_CAP + 8);
    // once the writer takes them, replies queue again
    assert!(matches!(outbound.next(None), Ok(Some(Outgoing::Bytes(_)))));
    outbound.push_reply(b"\x1b[0n");
    assert_eq!(outbound.next(None), Ok(Some(Outgoing::Bytes(b"\x1b[0n".to_vec()))));
}

#[cfg(feature = "local")]
#[test]
fn the_reply_cap_is_the_pty_actors() {
    assert_eq!(REPLY_CAP, ngterm_pty::REPLY_CAP);
}

/// A pane that got `snapshot` in pieces and painted after each one, none of them the screen below; `None` when it took
/// longer than the pane holds its paints.
#[cfg(feature = "local")]
fn painted_in_pieces(snapshot: &[u8]) -> Option<Fixture> {
    let fixture = stream(PaneConfig::new(SIZE));
    let started = Instant::now();
    let mut delivered = 0;
    for piece in snapshot.chunks(24) {
        assert!(fixture.feed.deliver(piece));
        delivered += piece.len() as u64;
        let deadline = Instant::now() + DEADLINE;
        while fixture.pane.stats().bytes < delivered {
            assert!(Instant::now() < deadline, "the pane never took the snapshot");
            std::thread::sleep(Duration::from_millis(1));
        }
        let painted = fixture.paint().lines().join("\n");
        if started.elapsed() >= crate::render::HOLD_TIMEOUT {
            return None;
        }
        assert!(!painted.contains("below") && !painted.contains("$ vim"), "{painted:?}");
    }
    Some(fixture)
}

/// A phone and each other viewer get a session's snapshot in pieces, and can paint after each one.
#[cfg(feature = "local")]
#[test]
fn a_snapshot_under_a_full_screen_program_never_paints_the_screen_below() {
    use ngterm_session::server::snapshot::{CONTINUATION_LIMIT, Kind, capture};

    let mut session = ngterm_ghostty_vt::Terminal::new(SIZE.cols, SIZE.rows).unwrap();
    session.set_continuation_limit(CONTINUATION_LIMIT).unwrap();
    session.vt_write(b"below 1\r\nbelow 2\r\nbelow 3\r\nbelow 4\r\nbelow 5\r\n$ vim\x1b[?1049h\x1b[Hfile text");
    let snapshot = capture(&mut session, Kind::Attach).unwrap();

    let fixture = (0..10)
        .find_map(|_| painted_in_pieces(&snapshot))
        .expect("each delivery took longer than the hold");
    assert!(fixture.paint().lines().join("\n").contains("file text"));

    assert!(fixture.feed.deliver(b"\x1b[?1049l"));
    fixture.screen_until("$ vim");
    assert!(fixture.paint().lines().join("\n").contains("below 5"));
    assert!(
        fixture
            .pane
            .read_text(TextRegion::All)
            .unwrap()
            .starts_with("below 1\n")
    );
}

#[test]
fn exited_while_output_is_still_queued_shows_that_output_first() {
    let fixture = stream(PaneConfig {
        exit: ExitPolicy::Launched {
            argv: "sh".to_owned(),
            command: true,
            wait_after_command: true,
            abnormal_runtime: Duration::ZERO,
            remote: false,
        },
        ..PaneConfig::new(SIZE)
    });
    // an unanswered clipboard read holds the output after it in the mailbox
    fixture.feed.deliver(b"\x1b]52;c;?\x07tail");
    fixture.event(|event| matches!(event, PaneEvent::ClipboardRead(_)));
    assert!(!fixture.pane.read_text(TextRegion::Viewport).unwrap().contains("tail"));
    // the program's end denies the read and feeds what was queued before the exit message and the report
    fixture.feed.end_of_output();
    fixture.feed.exited(Some(0), None);
    let exited = fixture.event(|event| matches!(event, PaneEvent::Exited(_)));
    assert_eq!(
        exited,
        PaneEvent::Exited(ExitStatus {
            code: 0,
            unknown: false,
            signal: None,
            held: true
        })
    );
    let screen = fixture.pane.read_text(TextRegion::Viewport).unwrap();
    let tail = screen.find("tail").expect("the queued output reached the screen");
    let message = screen.find("Process exited").expect("the exit message is on screen");
    assert!(
        tail < message,
        "the exit message came before the queued output: {screen:?}"
    );
}

#[test]
fn a_signal_exit_reports_code_one() {
    let fixture = stream(PaneConfig::new(SIZE));
    fixture.feed.end_of_output();
    fixture.feed.exited(None, Some("TERM".to_owned()));
    let exited = fixture.event(|event| matches!(event, PaneEvent::Exited(_)));
    assert_eq!(
        exited,
        PaneEvent::Exited(ExitStatus {
            code: 1,
            unknown: false,
            signal: Some("TERM".to_owned()),
            held: false
        })
    );
}

#[test]
fn deliver_after_the_pane_dropped_returns_false() {
    let Fixture { pane, feed, out, .. } = stream(PaneConfig::new(SIZE));
    drop(pane);
    assert!(!feed.deliver(b"late"));
    assert!(!feed.deliver(b""));
    // the rest of the feed does nothing harmful once the pane is gone
    feed.end_of_output();
    feed.exited(Some(1), None);
    assert_eq!(out.next(Some(Duration::from_millis(10))), Err(PaneError::Closed));
}

#[test]
fn a_reader_waiting_past_the_high_mark_is_released_when_the_pane_drops() {
    let fixture = stream(PaneConfig::new(SIZE));
    fixture.feed.deliver(b"\x1b]52;c;?\x07");
    fixture.event(|event| matches!(event, PaneEvent::ClipboardRead(_)));
    let Fixture { pane, feed, out, .. } = fixture;
    let feed = Arc::new(feed);
    let reader = {
        let feed = Arc::clone(&feed);
        std::thread::spawn(move || feed.deliver(&vec![b'x'; crate::mailbox::HIGH_WATER]))
    };
    std::thread::sleep(Duration::from_millis(100));
    assert!(!reader.is_finished(), "the reader went on past the high mark");
    drop(pane);
    assert!(
        !reader.join().unwrap(),
        "a reader released by the drop must stop reading"
    );
    drop(out);
}

/// The `screen-read` feature's reads and conditional sends.
#[cfg(feature = "screen-read")]
mod screen_read {
    use super::*;

    /// The program's screen now, once it is not held.
    fn active(pane: &Pane) -> crate::ActiveScreen {
        let deadline = Instant::now() + DEADLINE;
        loop {
            if let Some(screen) = pane.active_screen().unwrap() {
                return screen;
            }
            assert!(Instant::now() < deadline, "the screen stays held");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The generation of the pane's screen now.
    fn generation(pane: &Pane) -> u64 {
        active(pane).generation
    }

    /// The view's frame once its first row reads `first`.
    fn view_until(pane: &Pane, first: &str) -> Arc<crate::Frame> {
        let deadline = Instant::now() + DEADLINE;
        loop {
            let shown = pane.frame();
            if !shown.stale && rows(&shown.frame)[0] == first {
                return shown.frame;
            }
            assert!(Instant::now() < deadline, "the view never showed {first:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// What a frame's rows read, trailing blanks dropped.
    fn rows(frame: &crate::Frame) -> Vec<String> {
        frame.lines().iter().map(|line| line.trim_end().to_owned()).collect()
    }

    #[test]
    fn a_conditional_key_or_paste_goes_only_to_the_screen_it_was_read_from() {
        use crate::{ClipboardLocation, KeyInput, Paste, PasteSource};
        use ngterm_core::ghostty_config::binds::{Mods, PhysicalKey};

        let fixture = stream(PaneConfig::new(SIZE));
        let enter = KeyInput::press(PhysicalKey::new("enter").unwrap(), Mods::empty(), "");
        let paste = |generation| {
            fixture.pane.paste_if(
                generation,
                "hi",
                PasteSource::Clipboard,
                ClipboardLocation::Standard,
                false,
            )
        };
        assert!(fixture.feed.deliver(b"\x1b[?2004hprompt"));
        fixture.screen_until("prompt");
        let shown = generation(&fixture.pane);
        assert_eq!(fixture.pane.key_if(shown, &enter), Ok(Some(true)));
        // the pane's own input leaves the screen as it was
        assert_eq!(paste(shown), Ok(Some(Paste::Written)));
        assert_eq!(fixture.sent_until(b"\x1b[201~"), b"\r\x1b[200~hi\x1b[201~");

        // the program wrote since (a status query, answered once the terminal took it): nothing goes
        assert!(fixture.feed.deliver(b"\x1b[5n"));
        assert_eq!(fixture.sent_until(b"\x1b[0n"), b"\x1b[0n");
        assert_eq!(fixture.pane.key_if(shown, &enter), Ok(None));
        assert_eq!(paste(shown), Ok(None));
        assert_ne!(generation(&fixture.pane), shown);
    }

    #[test]
    fn the_active_screen_is_the_programs_whatever_the_view_shows() {
        use crate::{KeyInput, Scroll};
        use ngterm_core::ghostty_config::binds::{Mods, PhysicalKey};

        let fixture = stream(PaneConfig::new(SIZE));
        // an old dialog scrolled into the history, the live screen below it
        assert!(
            fixture
                .feed
                .deliver(b"1. Yes\r\n2. No\r\nEsc to cancel\r\n\r\n\r\n\r\n\r\n> \x1b[2mtype\x1b[0m")
        );
        fixture.screen_until("type");
        let live = active(&fixture.pane);
        assert_eq!(rows(&live.frame), ["", "", "", "> type"]);
        assert!(!live.reflowed);
        let faint = live.frame.rows[3].cells()[2];
        assert!(faint.flags.contains(crate::CellFlags::FAINT), "styles are read too");
        let cursor = live.frame.cursor.position.unwrap();
        assert_eq!((cursor.column, cursor.row), (6, 3));

        // the view scrolled back onto the old dialog, everything selected: the program's screen is the same one
        fixture.pane.scroll(Scroll::Top);
        assert!(fixture.pane.select_all().unwrap());
        let shown = view_until(&fixture.pane, "1. Yes");
        assert_eq!(shown.cursor.position, None, "the view shows history");
        let read = active(&fixture.pane);
        assert_eq!(
            read.generation, live.generation,
            "a scroll or a selection is no change of the screen"
        );
        assert_eq!(rows(&read.frame), rows(&live.frame));
        assert!(read.frame.rows.iter().all(|row| row.selection().is_none()));

        // a key sent under it reaches that screen, and brings the view back to it
        let enter = KeyInput::press(PhysicalKey::new("enter").unwrap(), Mods::empty(), "");
        assert_eq!(fixture.pane.key_if(read.generation, &enter), Ok(Some(true)));
        assert_eq!(fixture.sent_until(b"\r"), b"\r");
        assert_eq!(rows(&fixture.paint()), rows(&live.frame));
    }

    #[test]
    fn a_resize_or_a_held_screen_sends_no_conditional_key() {
        use crate::KeyInput;
        use ngterm_core::ghostty_config::binds::{Mods, PhysicalKey};

        let fixture = stream(PaneConfig::new(SIZE));
        let enter = KeyInput::press(PhysicalKey::new("enter").unwrap(), Mods::empty(), "");
        // resized since: nothing goes, and the screen is the VT's reflow until the program draws again
        let shown = generation(&fixture.pane);
        let bigger = GridSize { cols: 40, ..SIZE };
        fixture.pane.resize(bigger).unwrap();
        assert_eq!(fixture.pane.key_if(shown, &enter), Ok(None));
        assert_eq!(fixture.out.next(None), Ok(Some(Outgoing::Resize(bigger))));
        assert_eq!(fixture.out.next(Some(Duration::from_millis(20))), Ok(None));
        let reflowed = active(&fixture.pane);
        assert!(reflowed.reflowed);
        assert_eq!(reflowed.frame.cols, 40);
        assert!(fixture.feed.deliver(b"redrawn"));
        fixture.screen_until("redrawn");
        assert!(!active(&fixture.pane).reflowed);

        // the program holds its output (synchronized output): its screen is not read until it lets go
        assert!(fixture.feed.deliver(b"\x1b[?2026hnext"));
        let deadline = Instant::now() + DEADLINE;
        while fixture.pane.active_screen().unwrap().is_some() {
            assert!(Instant::now() < deadline, "never held");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(fixture.feed.deliver(b"\x1b[?2026l"));
        let deadline = Instant::now() + DEADLINE;
        loop {
            if let Some(screen) = fixture.pane.active_screen().unwrap() {
                assert_eq!(rows(&screen.frame)[0], "redrawnnext");
                break;
            }
            assert!(Instant::now() < deadline, "never let go");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn only_a_new_column_or_row_count_leaves_the_screen_reflowed() {
        let fixture = stream(PaneConfig::new(SIZE));
        assert!(fixture.feed.deliver(b"idle"));
        fixture.screen_until("idle");
        let drawn = active(&fixture.pane);
        assert!(!drawn.reflowed);

        // the view measures the same grid again: nothing reflows, the screen and its generation stay as they were
        fixture.pane.resize(SIZE).unwrap();
        let same = active(&fixture.pane);
        assert!(!same.reflowed, "an unchanged grid reflows nothing");
        assert_eq!(same.generation, drawn.generation);
        assert_eq!(rows(&same.frame)[0], "idle");

        // a new cell size alone moves no cell
        let denser = GridSize {
            cell_width: SIZE.cell_width + 2,
            cell_height: SIZE.cell_height + 4,
            ..SIZE
        };
        fixture.pane.resize(denser).unwrap();
        let resized = active(&fixture.pane);
        assert!(!resized.reflowed, "a cell size alone reflows nothing");
        assert_eq!(rows(&resized.frame)[0], "idle");

        // a new column count, then a new row count: each waits for the program to draw again, the same grid again too
        for size in [GridSize { cols: 30, ..denser }, GridSize { rows: 6, ..denser }] {
            fixture.pane.resize(size).unwrap();
            assert!(active(&fixture.pane).reflowed, "{size:?} reflows");
            fixture.pane.resize(size).unwrap();
            assert!(active(&fixture.pane).reflowed, "{size:?} again still waits");
            assert!(fixture.feed.deliver(b"\r\nredrawn"));
            let deadline = Instant::now() + DEADLINE;
            while active(&fixture.pane).reflowed {
                assert!(Instant::now() < deadline, "never redrawn");
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    #[test]
    fn a_hold_the_program_never_ends_expires_and_its_screen_is_read() {
        let fixture = stream(PaneConfig::new(SIZE));
        assert!(fixture.feed.deliver(b"\x1b[?2026hstuck"));
        let deadline = Instant::now() + DEADLINE;
        while fixture.pane.active_screen().unwrap().is_some() {
            assert!(Instant::now() < deadline, "never held");
            std::thread::sleep(Duration::from_millis(5));
        }
        // the program prints nothing more and never lets go: the hold ends at its timeout, as a paint would end it
        let screen = active(&fixture.pane);
        assert_eq!(rows(&screen.frame)[0], "stuck");
        assert!(!screen.reflowed);
    }
}

#[path = "clipboard_cases.rs"]
mod clipboard_cases;

#[path = "bridge_cases.rs"]
mod bridge_cases;

#[cfg(feature = "local")]
#[path = "key_record_cases.rs"]
mod key_record_cases;

#[cfg(feature = "local")]
#[path = "text_envelope_cases.rs"]
mod text_envelope_cases;
