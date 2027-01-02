use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use ngterm_ghostty_vt::{self as vt, KittyPlacement, PixelRect, Terminal};

use super::super::tests::{core, png};
use super::super::{capture, prune_on_drop};
use super::*;
use crate::protocol::{Clear, GridSize, ReplyMetadata};
use crate::server::clients::{ClientEvent, RecvError, Subscription};
use crate::server::snapshot::Kind;

const CELL: (u32, u32) = (10, 20);
const SIZE: GridSize = GridSize { cols: 80, rows: 24 };
/// What starts and ends a full-screen program, whose client reads the shell's images from a copy, and no such program.
const UNDER_A_PROGRAM: [(&str, &str); 2] = [("", ""), ("\x1b[?1049h", "\x1b[?1049l")];
/// The first placement id that a program uses here, above those that the library gives.
const NAMED: u32 = 1000;

/// A session with no program, whose cells have pixels.
fn session() -> Arc<Core> {
    let (core, creator) = core(ReplyMetadata::default());
    drop(creator);
    let (width, height) = CELL;
    core.lock().terminal.resize(80, 24, width, height).unwrap();
    core
}

fn random(len: usize, seed: u64) -> Vec<u8> {
    let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state.to_be_bytes()[0]
        })
        .collect()
}

/// The command that stores the image `id` of `side` x `side` random pixels, with more `keys`.
fn image(action: char, id: u32, side: u32, keys: &str) -> String {
    let pixels = random(side as usize * side as usize * 3, u64::from(id));
    let data = STANDARD.encode(pixels);
    format!("\x1b_Ga={action},q=2,i={id},f=24,s={side},v={side}{keys};{data}\x1b\\")
}

/// A client whose terminal shows images, and the writer's side of it.
struct Viewer {
    core: Arc<Core>,
    subscription: Subscription,
    sender: Sender,
    terminal: Terminal,
    answers: Arc<AtomicU64>,
    /// The bytes of each part so far.
    parts: Vec<usize>,
    /// The images that came after the snapshot.
    late: usize,
    epoch: u64,
}

struct Answers(Arc<AtomicU64>);

impl vt::Effects for Answers {
    fn write_pty(&mut self, _data: &[u8]) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

impl Viewer {
    fn attach(core: &Arc<Core>) -> Self {
        Self::with(core, Some(Images::Local), SIZE)
    }

    fn with(core: &Arc<Core>, images: Option<Images>, size: GridSize) -> Self {
        Self::within(core, images, size, Duration::from_secs(60))
    }

    /// As [`Viewer::with`], where the attach waits at most `wait`.
    fn within(core: &Arc<Core>, images: Option<Images>, size: GridSize, wait: Duration) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1_000_000);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let mut state = core.wait_for_cut(wait, images.is_some()).unwrap();
        let _ = state.lead.attach(id, size, None);
        let (data, listed) = capture(&mut state, Kind::Attach, id, images.is_some()).unwrap();
        let mut subscription = state.clients.attach(id);
        prune_on_drop(core, &mut subscription);
        let (offset, grid) = (state.offset, state.size);
        state.clients.snapshot(id, offset, grid, data);
        if images.is_some() {
            state.clients.want_images(id);
            state.clients.images_due(id, listed);
        }
        drop(state);
        Self::of(core, subscription, images, size)
    }

    /// The client of an attach made already.
    fn of(core: &Arc<Core>, subscription: Subscription, images: Option<Images>, size: GridSize) -> Self {
        let mut terminal = Terminal::bounded(size.cols, size.rows, vt::SESSION_IMAGE_STORAGE).unwrap();
        terminal.set_scrollback_limits(vt::ScrollbackLimits::default()).unwrap();
        terminal.resize(size.cols, size.rows, CELL.0, CELL.1).unwrap();
        let answers = Arc::default();
        terminal.set_effects(Box::new(Answers(Arc::clone(&answers)))).unwrap();
        Self {
            core: Arc::clone(core),
            subscription,
            sender: Sender::new(images),
            terminal,
            answers,
            parts: Vec::new(),
            late: 0,
            epoch: 0,
        }
    }

    /// Takes the next of what waits for the client.
    fn receive(&mut self) -> Result<(), RecvError> {
        match self.subscription.try_recv()? {
            ClientEvent::Snapshot { data, epoch, .. } => {
                self.epoch = epoch;
                self.terminal.vt_write(&data);
            }
            ClientEvent::Output { data, .. } => self.terminal.vt_write(&data),
            ClientEvent::ImagesDue { epoch, listed } => self.sender.begin(epoch, listed),
            ClientEvent::ImageLate { epoch, listed, data } => {
                assert_eq!(epoch, self.epoch);
                self.late += 1;
                self.sender.add(listed, data.len());
                self.terminal.vt_write(&data);
            }
            ClientEvent::Images { data, epoch } => {
                assert_eq!(epoch, self.epoch);
                self.parts.push(data.len());
                self.terminal.vt_write(&data);
            }
            ClientEvent::ImagesTaken { epoch } => self.sender.taken(epoch, Instant::now()),
            _ => {}
        }
        Ok(())
    }

    /// Takes what waits for the client, the images last; false when nothing does and no image goes on.
    fn turn(&mut self) -> bool {
        match self.receive() {
            Ok(()) => true,
            Err(RecvError::Closed) => false,
            Err(RecvError::Timeout) => step(&self.core, self.subscription.id(), &mut self.sender) == Step::Again,
        }
    }

    /// All that comes without another word of the client.
    fn settle(&mut self) {
        while self.turn() {}
    }

    /// The client's terminal took what came.
    fn take(&mut self) {
        let (id, epoch) = (self.subscription.id(), self.epoch);
        self.core.lock().clients.images_taken(id, epoch);
    }

    /// Takes part after part up to the last one.
    fn finish(&mut self) {
        loop {
            self.settle();
            let before = self.parts.len();
            self.take();
            self.settle();
            if self.parts.len() == before {
                return;
            }
        }
    }

    fn assert_shows_the_session(&mut self, case: &str) {
        let mut state = self.core.lock();
        assert_eq!(self.terminal.cursor(), state.terminal.cursor(), "{case}");
        let (expected, shown) = (drawn(&mut state.terminal), drawn(&mut self.terminal));
        assert_eq!(shown, expected, "{case}");
        assert_eq!(self.answers.load(Ordering::Relaxed), 0, "{case}");
    }

    fn pixels(&mut self, id: u32) -> Option<Vec<u8>> {
        rgba(&mut self.terminal, id)
    }
}

/// The pixels of an image in RGBA.
fn rgba(terminal: &mut Terminal, id: u32) -> Option<Vec<u8>> {
    let graphics = terminal.kitty_graphics().unwrap();
    let image = graphics.image(id)?;
    let pixels = image.pixels.unwrap();
    Some(match image.format {
        KittyFormat::Rgba => pixels.to_vec(),
        KittyFormat::Rgb => pixels.chunks(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
        KittyFormat::Gray => pixels.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        KittyFormat::GrayAlpha => pixels.chunks(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect(),
    })
}

/// A placement as both terminals must have it, and a sum of its image's pixels.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Drawn {
    image: u32,
    /// 0 for one that the program gave no id: the library numbers those, and a client keeps the number.
    placement: u32,
    is_virtual: bool,
    at: Option<(u32, u16)>,
    z: i32,
    cells: (u32, u32),
    offset: (u32, u32),
    source: [u32; 4],
    pixels: u64,
}

fn drawn(terminal: &mut Terminal) -> Vec<Drawn> {
    let graphics = terminal.kitty_graphics().unwrap();
    let origins = graphics.origins().unwrap();
    let mut drawn: Vec<_> = origins
        .into_iter()
        .map(|origin| {
            let KittyPlacement { image_id, .. } = origin.placement;
            let PixelRect { x, y, width, height } = origin.source;
            Drawn {
                image: image_id,
                placement: Some(origin.placement.placement_id)
                    .filter(|id| *id >= NAMED)
                    .unwrap_or(0),
                is_virtual: origin.placement.is_virtual,
                at: origin.at.map(|at| (at.y, at.x)),
                z: origin.placement.z,
                cells: (origin.placement.columns, origin.placement.rows),
                offset: (origin.placement.x_offset, origin.placement.y_offset),
                source: [x, y, width, height],
                pixels: rgba(terminal, image_id)
                    .unwrap()
                    .iter()
                    .fold(0, |sum: u64, byte| sum.wrapping_mul(31).wrapping_add(u64::from(*byte))),
            }
        })
        .collect();
    drawn.sort();
    drawn
}

#[test]
fn the_images_of_the_screen_and_of_the_history_come_at_their_cells() {
    let core = session();
    let lines = |count: usize| "line\r\n".repeat(count);
    core.read(
        [
            lines(3),
            // in the history, one that ends on the screen, and one that starts after text
            image('T', 1, 30, ",p=1003,z=-5"),
            lines(20),
            format!("\x1b[32mtext {}\x1b[0m\r\n", image('T', 2, 64, ",c=8,r=12")),
            image('T', 3, 25, ",x=5,y=6,w=10,h=12,X=3,Y=4,z=7"),
            image('p', 3, 1, ",p=1009,c=2,r=1,z=-2000000000"),
            lines(16),
            // on the screen, two at one cell, and one without cells of its own
            image('T', 4, 50, ",z=1,C=1"),
            "\x1b_Ga=p,q=2,i=1,p=1004,z=2,C=1\x1b\\".to_owned(),
            "\x1b[3;40H".to_owned(),
            image('T', 5, 45, ""),
            "\x1b[10;5Hthe end".to_owned(),
        ]
        .concat()
        .as_bytes(),
    );
    let mut viewer = Viewer::attach(&core);
    viewer.finish();
    assert!(core.lock().terminal.total_rows() > 40);
    assert_eq!(drawn(&mut viewer.terminal).len(), 7);
    viewer.assert_shows_the_session("after the attach");
    core.read(b"\r\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n");
    viewer.finish();
    viewer.assert_shows_the_session("after a scroll");
}

#[test]
fn a_placement_for_placeholder_characters_comes_too() {
    let core = session();
    let cells = "\x1b[38;5;6m\u{10EEEE}\u{305}\u{305}\u{10EEEE}\u{305}\u{30D}\x1b[39m";
    core.read(format!("{}{cells}", image('T', 6, 40, ",U=1,c=2,r=1")).as_bytes());
    let mut viewer = Viewer::attach(&core);
    viewer.finish();
    viewer.assert_shows_the_session("placeholders");
    let [only] = &drawn(&mut viewer.terminal)[..] else {
        panic!("not one placement");
    };
    assert!(only.is_virtual);
}

#[test]
fn the_images_of_both_screens_come_each_while_its_screen_shows() {
    let core = session();
    core.read(format!("{}\r\nshell\r\n{}", image('T', 1, 40, ""), image('T', 2, 30, "")).as_bytes());
    core.read(format!("\x1b[?1049h\x1b[2J\x1b[5;5H{}", image('T', 1, 20, ",z=3")).as_bytes());
    let mut viewer = Viewer::attach(&core);
    viewer.finish();
    viewer.assert_shows_the_session("the alternate screen");
    core.read(b"\x1b[?1049l");
    viewer.finish();
    viewer.assert_shows_the_session("the primary screen");
    assert_eq!(drawn(&mut viewer.terminal).len(), 2);
}

#[test]
fn images_of_many_megabytes_under_a_full_screen_program_come_after_it_ends() {
    // three of them take 13 MB, and the library's own limit is 10 MB
    const SIDE: u32 = 1200;
    let ids = [1, 2, 3];
    let core = session();
    core.read(ids.map(|id| image('T', id, SIDE, ",c=8,r=4")).join("\r\n").as_bytes());
    core.read(b"\x1b[?1049h\x1b[2Jfull");
    let mut viewer = Viewer::attach(&core);
    viewer.finish();
    core.read(b"\x1b[?1049l");
    viewer.finish();
    viewer.assert_shows_the_session("the shell's screen");
    let shown: Vec<_> = drawn(&mut viewer.terminal).iter().map(|drawn| drawn.image).collect();
    assert_eq!(shown, ids);
}

#[test]
fn the_text_and_new_output_never_wait_for_more_than_one_part() {
    let core = session();
    core.read(format!("{}prompt", image('T', 1, 600, "")).as_bytes());
    let mut viewer = Viewer::attach(&core);
    viewer.settle();
    assert_eq!(viewer.parts, [0_usize; 0], "no part before the client took the text");
    viewer.take();
    viewer.settle();
    assert_eq!(viewer.parts.len(), 1, "one part for each answer of the client");
    for byte in *b"typed" {
        core.read(&[byte]);
        viewer.turn();
        assert_eq!(viewer.terminal.cursor(), core.lock().terminal.cursor());
        assert_eq!(viewer.parts.len(), 1);
    }
    viewer.finish();
    assert!(viewer.parts.len() > 2, "{:?}", viewer.parts);
    assert!(viewer.parts.iter().all(|part| *part <= PART_MAX), "{:?}", viewer.parts);
    viewer.assert_shows_the_session("after the parts");
}

#[test]
fn the_newest_image_on_the_screen_comes_first_and_the_history_last() {
    let core = session();
    core.read((image('T', 1, 8, "") + &"\r\n".repeat(30)).as_bytes());
    for (id, row) in [(2, 10), (3, 15), (4, 1)] {
        core.read(format!("\x1b[{row};1H{}", image('T', id, 8, "")).as_bytes());
    }
    // the newest one goes to the history
    core.read(b"\x1b[24;1H\r\n\n");
    let (_, listed) = capture(&mut core.lock(), Kind::Attach, 0, true).unwrap();
    let ids: Vec<_> = listed.primary.iter().map(|stored| stored.id).collect();
    assert_eq!(ids, [3, 2, 4, 1]);
}

/// What the program does while the parts are on the way, each followed by text.
fn program() -> Vec<(&'static str, String)> {
    vec![
        ("a deletion", "\x1b_Ga=d,d=I,i=2,q=2\x1b\\".to_owned()),
        ("a deletion of all", "\x1b_Ga=d,d=A,q=2\x1b\\".to_owned()),
        (
            "a new image under the id",
            image('T', 2, 90, ",c=4,r=2").replace(",i=2,", ",q=2,i=2,"),
        ),
        ("another size under the id", image('T', 1, 33, "")),
        ("a placement again", "\x1b_Ga=p,i=2,p=1005,c=3,r=3,q=2\x1b\\".to_owned()),
        (
            "a moved placement",
            "\x1b[20;20H\x1b_Ga=p,i=1,p=1007,c=3,r=3,q=2\x1b\\".to_owned(),
        ),
        ("a scroll", "\r\n".repeat(20)),
        (
            "a scroll in margins",
            "\x1b[2;12r\x1b[12;1H\r\n\n\x1b[r\x1b[20;1H".to_owned(),
        ),
        ("a clear", "\x1b[2J\x1b[H".to_owned()),
        ("a clear of all", "\x1b[H\x1b[2J\x1b[3J".to_owned()),
        ("a reset", "\x1bc".to_owned()),
        ("the other screen", "\x1b[?1049h\x1b[2J".to_owned()),
        (
            "the other screen and back",
            format!("\x1b[?1049h{}\x1b[?1049l", image('T', 1, 10, "")),
        ),
        (
            "an edit of the pixels",
            "\x1b_Ga=f,r=1,i=1,x=3,y=4,s=2,v=1,f=24,q=2;AQIDBAUG\x1b\\".to_owned(),
        ),
    ]
}

#[test]
fn what_the_program_does_between_two_parts_stays_true() {
    for (what, output) in program() {
        for after in 0..5 {
            let case = format!("{what} after {after} parts");
            let core = session();
            core.read(
                format!(
                    "{}\r\n\x1b[5;30H{}\x1b[14;1H",
                    image('T', 1, 200, ",p=1007"),
                    image('T', 2, 180, "")
                )
                .as_bytes(),
            );
            let mut viewer = Viewer::attach(&core);
            viewer.settle();
            viewer.sender.part = PART_MIN;
            for _ in 0..after {
                viewer.take();
                viewer.settle();
            }
            assert_eq!(viewer.parts.len(), after, "{case}");
            // in the output, but not at the client yet, as the next part is made
            viewer.take();
            core.read(output.as_bytes());
            core.read(b"text");
            viewer.finish();
            viewer.assert_shows_the_session(&case);
            if what == "the other screen" {
                core.read(b"\x1b[?1049l");
                viewer.finish();
                viewer.assert_shows_the_session(&format!("{case}, back"));
            }
        }
    }
}

#[test]
fn a_resize_between_two_parts_leaves_the_images_at_their_cells() {
    let core = session();
    core.read(format!("{}{}", "word ".repeat(60), image('T', 1, 200, "")).as_bytes());
    let mut viewer = Viewer::attach(&core);
    viewer.settle();
    viewer.take();
    viewer.settle();
    core.lock().terminal.resize(50, 20, CELL.0, CELL.1).unwrap();
    viewer.terminal.resize(50, 20, CELL.0, CELL.1).unwrap();
    viewer.finish();
    viewer.assert_shows_the_session("a smaller grid");
}

#[test]
fn no_part_goes_into_a_sequence_or_between_the_parts_of_an_image_of_the_program() {
    let core = session();
    core.read(image('T', 1, 300, "").as_bytes());
    let whole = image('T', 2, 60, ",c=5,r=5,m=1");
    let (first, rest) = whole.split_at(whole.len() / 2);
    let end = rest.trim_end_matches("\x1b\\");
    let steps = [
        "\x1b]0;ti",
        "tle\x07",
        &format!("{first}\x1b\\"),
        &format!("\x1b_Gm=0;{end}\x1b\\"),
    ];
    let mut viewer = Viewer::attach(&core);
    viewer.settle();
    for (step, sends) in steps.into_iter().zip([false, true, false, true]) {
        core.read(step.as_bytes());
        viewer.take();
        let before = viewer.parts.len();
        viewer.sender.part = PART_MIN;
        viewer.settle();
        assert_eq!(viewer.parts.len() > before, sends, "{step:.20?}");
    }
    viewer.finish();
    viewer.assert_shows_the_session("an image in parts");
}

#[test]
fn an_image_over_the_budget_is_left_out_and_a_smaller_one_still_comes() {
    for (under, back) in UNDER_A_PROGRAM {
        let core = session();
        let texts = [image('T', 1, 20, ""), image('T', 2, 300, ""), image('T', 3, 30, "")];
        core.read((texts.join("\r\n") + under).as_bytes());
        let mut viewer = Viewer::with(&core, Some(Images::Remote), SIZE);
        assert_eq!(viewer.sender.left, 16 * 1024 * 1024);
        viewer.sender.left = 32 * 1024;
        core.read(back.as_bytes());
        viewer.finish();
        let sent: usize = viewer.parts.iter().sum();
        assert!(sent <= 32 * 1024, "{sent}");
        assert_eq!(viewer.pixels(2), None, "no empty image stays: {under:?}");
        let mut state = core.lock();
        for id in [1, 3] {
            assert_eq!(viewer.pixels(id), rgba(&mut state.terminal, id), "{id} {under:?}");
        }
    }
}

#[test]
fn an_image_that_the_program_sent_again_is_not_deleted_for_the_budget() {
    for (under, back) in UNDER_A_PROGRAM {
        for read_before in [true, false] {
            let core = session();
            core.read((image('T', 1, 300, "") + under).as_bytes());
            let mut viewer = Viewer::attach(&core);
            viewer.sender.left = 1024;
            core.read(back.as_bytes());
            if read_before {
                viewer.settle();
            }
            core.read(image('T', 1, 250, "").as_bytes());
            viewer.finish();
            viewer.assert_shows_the_session(&format!("read before: {read_before}, {under:?}"));
        }
    }
}

#[test]
fn an_image_that_changes_all_the_time_stops_the_parts() {
    let core = session();
    core.read(image('T', 1, 300, "").as_bytes());
    let mut viewer = Viewer::attach(&core);
    for _ in 0..50 {
        viewer.take();
        viewer.turn();
        core.read(image('T', 1, 300, "").as_bytes());
        viewer.settle();
    }
    assert!(viewer.sender.idle());
    assert!(viewer.parts.len() < 20, "{:?}", viewer.parts);
    viewer.assert_shows_the_session("sent all the time");
}

#[test]
fn a_client_that_fell_behind_gets_the_images_again_within_its_budget() {
    let core = session();
    core.read(image('T', 1, 150, "").as_bytes());
    let mut viewer = Viewer::attach(&core);
    viewer.sender.left = 200 * 1024;
    viewer.settle();
    viewer.take();
    viewer.settle();
    let (id, left) = (viewer.subscription.id(), viewer.sender.left);
    assert!(left < 200 * 1024);
    let mut state = core.lock();
    let (mut data, listed) = capture(&mut state, Kind::Resync, id, true).unwrap();
    data.splice(0..0, *b"lost\r\n");
    let (offset, size) = (state.offset, state.size);
    state.clients.snapshot(id, offset, size, data);
    state.clients.images_due(id, listed);
    drop(state);
    viewer.finish();
    viewer.assert_shows_the_session("after a resync");
    assert!(viewer.sender.left < left);
}

#[test]
fn a_snapshot_without_images_ends_those_of_the_one_before_it() {
    let core = session();
    core.read(image('T', 1, 300, "").as_bytes());
    let mut viewer = Viewer::with(&core, Some(Images::Remote), SIZE);
    viewer.settle();
    viewer.take();
    viewer.settle();
    let (id, left, parts) = (viewer.subscription.id(), viewer.sender.left, viewer.parts.len());
    viewer.take();
    let mut state = core.lock();
    let (offset, size) = (state.offset, state.size);
    state.clients.snapshot(id, offset, size, b"\x1bc".to_vec());
    state.clients.images_due(id, Listed::default());
    drop(state);
    viewer.finish();
    assert!(viewer.sender.idle());
    assert_eq!((viewer.sender.left, viewer.parts.len()), (left, parts));
}

/// The command that stores an image, and the two that send it in two parts.
fn in_parts(command: &str) -> (String, String) {
    let (control, data) = command.split_once(';').unwrap();
    let (first, rest) = data.split_at(data.len() / 8 * 4);
    (format!("{control},m=1;{first}\x1b\\"), format!("\x1b_Gm=0;{rest}"))
}

/// Through the calls that the server makes, for a program that prints nothing itself.
#[cfg(unix)]
#[test]
fn an_attach_and_a_resync_of_a_pane_wait_for_the_end_of_an_image_in_parts() {
    use super::super::{PaneConfig, SessionSpec};

    let spec = SessionSpec {
        argv: ["/bin/sh", "-c", "read line"].map(str::to_owned).to_vec(),
        env: Vec::new(),
        cwd: None,
        tracked_env: Vec::new(),
        hold: None,
    };
    let whole = |resync: bool| {
        let directory = tempfile::tempdir().unwrap();
        let mut config = PaneConfig::new("parts", directory.path(), spec.clone(), SIZE);
        config.client_queue_limit = 4096;
        let (pane, _creator) = Pane::spawn(config).unwrap();
        let attach = || pane.attach_showing(SIZE, None, ReplyMetadata::default(), true).unwrap();
        let (first, rest) = in_parts(&image('T', 2, 90, ",c=5,r=5"));
        pane.print(b"text").unwrap();
        let behind = resync.then(attach);
        let start = Instant::now();
        pane.print(b"more").unwrap();
        pane.print(first.as_bytes()).unwrap();
        let (subscription, in_time) = std::thread::scope(|scope| {
            let waits = scope.spawn(|| match behind {
                Some(attached) => {
                    pane.resync(attached.subscription.id()).unwrap();
                    attached.subscription
                }
                None => attach().subscription,
            });
            std::thread::sleep(Duration::from_millis(50));
            pane.print(rest.as_bytes()).unwrap();
            let in_time = start.elapsed() < UPLOAD_WAIT;
            (waits.join().unwrap(), in_time)
        });
        let mut viewer = Viewer::of(&pane.core, subscription, Some(Images::Local), SIZE);
        viewer.finish();
        let expected = rgba(&mut pane.core.lock().terminal, 2);
        assert!(expected.is_some());
        let shown = viewer.pixels(2) == expected && viewer.late == 0;
        assert!(pane.kill(true).unwrap());
        assert!(shown || !in_time, "resync: {resync}");
        in_time
    };
    for resync in [false, true] {
        // again when this host let the longest wait pass
        assert!(
            (0..20).any(|_| whole(resync)),
            "the end of the image never came in time"
        );
    }
}

#[test]
fn the_wait_for_the_end_of_an_image_is_a_part_of_the_wait_for_a_cut() {
    let core = session();
    let mut state = core.lock();
    state.terminal.set_continuation_limit(64).unwrap();
    drop(state);
    core.read(format!("\x1b]2;{}", "x".repeat(200)).as_bytes());
    let in_time = || {
        let start = Instant::now();
        assert!(core.wait_for_cut(UPLOAD_WAIT, true).is_err());
        let took = start.elapsed();
        assert!(took >= UPLOAD_WAIT, "{took:?}");
        took < 2 * UPLOAD_WAIT
    };
    // again when this host was slow
    assert!((0..20).any(|_| in_time()), "two waits");
}

/// A client that attaches now, without the wait for the end of an image in parts.
fn attach_at_once(core: &Arc<Core>) -> Viewer {
    Viewer::within(core, Some(Images::Local), SIZE, Duration::ZERO)
}

#[test]
fn an_image_whose_first_parts_came_before_the_attach_comes_after_its_last_part() {
    let png = |keys: &str| format!("\x1b_Ga=T,q=2,f=100{keys};{}\x1b\\", png(90, 60));
    for (case, place, command, images) in [
        ("moves", "", image('T', 2, 50, ",c=20,r=4"), 2),
        ("moves by its pixels", "", image('T', 2, 50, ""), 2),
        ("stays", "", image('T', 2, 50, ",c=20,r=4,C=1"), 2),
        ("scrolls", "\x1b[23;1H", image('T', 2, 50, ",c=20,r=4"), 2),
        ("wraps", "\x1b[5;75H", image('T', 2, 50, ",c=20,r=4"), 2),
        ("in a region", "\x1b[2;6r\x1b[5;3H", image('T', 2, 50, ",c=20,r=4"), 2),
        (
            "named",
            "",
            image('T', 2, 50, ",p=1001,z=-3,x=4,y=5,w=20,h=10,X=3,Y=2,c=3,r=3"),
            2,
        ),
        ("virtual", "", image('T', 2, 50, ",U=1,c=2,r=2"), 2),
        ("no id", "", image('T', 0, 50, ",c=20,r=4"), 1),
        ("a PNG", "", png(",i=2"), 2),
        ("a PNG with no id", "", png(""), 1),
        ("not placed", "", image('t', 2, 50, ""), 1),
        ("broken", "", image('T', 2, 50, ",s=51"), 0),
        ("broken with no id", "", image('T', 0, 50, ",s=51"), 0),
    ] {
        for (start, end) in UNDER_A_PROGRAM {
            let core = session();
            core.read(format!("{}{start}\x1b[3;1Hfirst\r\n{place}", image('T', 1, 60, "")).as_bytes());
            let (first, rest) = in_parts(&command);
            let (middle, last) = in_parts(&rest);
            let middle = middle.replacen("m=0,", "", 1);
            core.read(format!("{first}{middle}").as_bytes());
            let mut viewer = attach_at_once(&core);
            viewer.finish();
            // the attach stands between two parts, and then inside one
            let (half, other_half) = last.split_at(last.len() / 2);
            core.read(half.as_bytes());
            let mut later = attach_at_once(&core);
            core.read(format!("{other_half}below\r\n\x1b_Ga=p,q=2,i=2,p=1002,c=3,r=2\x1b\\next").as_bytes());
            let shown = drawn(&mut core.lock().terminal);
            let other = shown.iter().filter(|drawn| drawn.image != 1).count();
            assert_eq!(other, images, "{case}");
            for viewer in [&mut viewer, &mut later] {
                viewer.finish();
                viewer.assert_shows_the_session(case);
            }
            core.read(end.as_bytes());
            for viewer in [&mut viewer, &mut later] {
                viewer.finish();
                viewer.assert_shows_the_session(case);
            }
        }
    }
}

#[test]
fn a_client_of_another_grid_gets_a_late_image_as_if_it_had_all_its_parts() {
    let core = session();
    let grid = GridSize { cols: 60, rows: 12 };
    let attach = || Viewer::within(&core, Some(Images::Local), grid, Duration::ZERO);
    core.read(b"\x1b[10;1H");
    let mut early = attach();
    let (first, rest) = in_parts(&image('T', 2, 50, ",c=20,r=4"));
    core.read(first.as_bytes());
    let mut late = attach();
    core.read(format!("{rest}below").as_bytes());
    early.finish();
    late.finish();
    assert_eq!(late.terminal.cursor(), early.terminal.cursor());
    assert_eq!(drawn(&mut late.terminal), drawn(&mut early.terminal));
    assert!(late.pixels(2).is_some());
}

#[test]
fn a_client_that_falls_behind_between_two_parts_of_an_image_gets_it() {
    let core = session();
    let mut viewer = attach_at_once(&core);
    let (first, rest) = in_parts(&image('T', 2, 50, ",c=20,r=4"));
    core.read(format!("text\r\n{first}").as_bytes());
    viewer.settle();
    let id = viewer.subscription.id();
    let mut state = core.lock();
    let (data, listed) = capture(&mut state, Kind::Resync, id, true).unwrap();
    let (offset, size) = (state.offset, state.size);
    state.clients.snapshot(id, offset, size, data);
    state.clients.images_due(id, listed);
    drop(state);
    core.read(format!("{rest}below").as_bytes());
    viewer.finish();
    viewer.assert_shows_the_session("after a resync");
}

#[test]
fn a_late_image_over_the_budget_keeps_its_rows() {
    let core = session();
    let (first, rest) = in_parts(&image('T', 2, 200, ",c=20,r=4"));
    core.read(first.as_bytes());
    let mut viewer = Viewer::within(&core, Some(Images::Remote), SIZE, Duration::ZERO);
    viewer.sender.left = 4096;
    core.read(format!("{rest}below").as_bytes());
    viewer.finish();
    assert_eq!(viewer.pixels(2), None);
    assert_eq!(viewer.terminal.cursor(), core.lock().terminal.cursor());
}

#[test]
fn a_client_shows_what_the_session_makes_of_the_output_after_an_image_that_never_ended() {
    let whole = |id: u32| image('T', id, 40, ",c=8,r=3");
    let (again, rest) = in_parts(&whole(4));
    for (case, before, after) in [
        ("the next image", String::new(), whole(3)),
        ("the next image in parts", String::new(), format!("{again}{rest}")),
        ("a reset before the attach", "\x1bc".to_owned(), whole(3)),
        ("a reset after it", String::new(), format!("\x1bc{}", whole(3))),
        (
            "a delete before the attach",
            "\x1b_Ga=d,d=I,i=9,q=2\x1b\\".to_owned(),
            whole(3),
        ),
        (
            "a delete after it",
            String::new(),
            format!("\x1b_Ga=d,d=I,i=9,q=2\x1b\\{}", whole(3)),
        ),
        (
            "an image from a file that is not there",
            String::new(),
            format!("\x1b_Ga=T,q=2,i=5,t=f,f=100;L25vbmU=\x1b\\{}", whole(3)),
        ),
    ] {
        // with an image whose pixels follow the snapshot, and without one
        for earlier in [image('T', 1, 300, ""), String::new()] {
            let core = session();
            let (first, _) = in_parts(&image('T', 2, 50, ",c=20,r=4"));
            core.read(format!("{earlier}\r\n{first}^C\r\n{before}$ ").as_bytes());
            let mut viewer = attach_at_once(&core);
            viewer.finish();
            viewer.assert_shows_the_session(case);
            core.read(format!("{after}\r\n$ {}\r\n$ ", whole(6)).as_bytes());
            viewer.finish();
            viewer.assert_shows_the_session(case);
        }
    }
}

#[test]
fn an_image_stays_at_a_client_until_the_last_part_of_the_one_that_replaces_it() {
    let (first, rest) = in_parts(&image('T', 2, 40, ""));
    let (broken, rest_of_broken) = in_parts(&image('T', 2, 40, ",s=41"));
    let delete = "\x1b_Ga=d,d=I,i=9,q=2\x1b\\".to_owned();
    for (case, first, end, images) in [
        ("a new image", &first, rest, 2),
        ("no image", &broken, rest_of_broken, 1),
        ("given up", &first, delete, 1),
    ] {
        for (start, back) in UNDER_A_PROGRAM {
            let core = session();
            core.read((image('T', 1, 60, "") + "\r\n" + &image('T', 2, 50, "")).as_bytes());
            // a part in the middle names no image
            core.read(format!("\x1b[10;10H{first}\x1b_Gm=1;\x1b\\{start}").as_bytes());
            let mut viewer = attach_at_once(&core);
            core.read(back.as_bytes());
            viewer.finish();
            viewer.assert_shows_the_session(&format!("{case}, before the end {start:?}"));
            assert_eq!(drawn(&mut viewer.terminal).len(), 2);
            core.read(format!("{end}below").as_bytes());
            viewer.finish();
            viewer.assert_shows_the_session(&format!("{case}, after it {start:?}"));
            assert_eq!(drawn(&mut viewer.terminal).len(), images, "{case}");
        }
    }
}

#[test]
fn an_image_that_is_replaced_while_it_is_sent_does_not_come_two_times() {
    let core = session();
    core.read(image('T', 2, 300, "").as_bytes());
    let (first, rest) = in_parts(&image('T', 2, 200, ""));
    core.read(first.as_bytes());
    let mut viewer = attach_at_once(&core);
    viewer.settle();
    viewer.take();
    viewer.settle();
    assert_eq!(viewer.parts.len(), 1);
    core.read(rest.as_bytes());
    viewer.finish();
    viewer.assert_shows_the_session("the new image");
    let sent: usize = viewer.parts[1..].iter().sum();
    assert!(sent < 200 * 200 * 3 * 2, "{sent}");
}

#[test]
fn a_part_that_the_session_refuses_opens_no_image() {
    for first in [
        "a=f,i=9,f=24,s=1,v=1,m=1;AAAA",
        "a=T,i=7,f=23,s=1,v=2,m=1;AAAA",
        "a=T,i=7,I=7,f=24,s=1,v=2,m=1;AAAA",
        "a=T,i=7,f=24,s=1,v=2,m=1;not base64",
    ] {
        let core = session();
        core.read(format!("{}\x1b_Gq=2,{first}\x1b\\^C\r\n$ ", image('T', 1, 60, "")).as_bytes());
        assert!(!core.lock().upload_goes_on(), "{first}");
        let mut viewer = attach_at_once(&core);
        core.read(format!("{}\r\n$ ", image('T', 3, 40, ",c=8,r=3")).as_bytes());
        viewer.finish();
        viewer.assert_shows_the_session(first);
        assert_eq!(drawn(&mut viewer.terminal).len(), 2);
    }
}

#[test]
fn an_image_over_the_storage_of_the_session_ends_at_a_client_that_got_a_part_of_it() {
    for id in [0, 2] {
        let core = session();
        core.lock().terminal.set_kitty_image_storage_limit(40_000).unwrap();
        core.read(format!("{}\r\n", image('T', 2, 30, "")).as_bytes());
        let (first, rest) = in_parts(&image('T', id, 150, ",c=20,r=4"));
        core.read(first.as_bytes());
        let mut viewer = attach_at_once(&core);
        core.read(rest.replacen("m=0", "m=1", 1).as_bytes());
        core.read(format!("^C\r\n$ {}\r\n$ ", image('T', 3, 40, ",c=8,r=3")).as_bytes());
        viewer.finish();
        viewer.assert_shows_the_session(&format!("{id}"));
        assert!(viewer.pixels(3).is_some());
    }
}

#[test]
fn a_clear_of_the_user_ends_an_image_that_never_ended_everywhere() {
    for clear in [Clear::Screen, Clear::Terminal] {
        for prompt in ["$ ", "\x1b]133;A\x07$ \x1b]133;B\x07"] {
            for id in [0, 3, 7] {
                let case = format!("{clear:?} {prompt:?} {id}");
                let core = session();
                let mut viewers = vec![attach_at_once(&core)];
                let (first, _) = in_parts(&image('T', id, 50, ",c=20,r=4"));
                core.read(format!("text\r\n{first}^C\r\n{prompt}").as_bytes());
                viewers.push(attach_at_once(&core));
                core.lock().clear(clear);
                viewers.push(attach_at_once(&core));
                core.read(format!("{}\r\n{prompt}", image('T', 3, 40, ",c=8,r=3")).as_bytes());
                for viewer in &mut viewers {
                    viewer.finish();
                    viewer.assert_shows_the_session(&case);
                    assert_eq!(drawn(&mut viewer.terminal).len(), 1, "{case}");
                }
            }
        }
    }
}

#[test]
fn an_image_that_never_ended_on_the_hidden_screen_takes_the_next_one_there_at_each_client() {
    for (show, hide) in [("\x1b[?1049h", "\x1b[?1049l"), ("\x1b[?47h", "\x1b[?47l")] {
        let core = session();
        let (first, _) = in_parts(&image('T', 2, 50, ",c=20,r=4"));
        core.read(format!("{}shell{show}{first}{hide}", image('T', 1, 60, "")).as_bytes());
        let mut viewer = attach_at_once(&core);
        viewer.finish();
        viewer.assert_shows_the_session("the shell");
        for id in [3, 4] {
            core.read(format!("{show}\x1b[2J\x1b[H{}below", image('T', id, 40, ",c=8,r=3")).as_bytes());
            viewer.finish();
            viewer.assert_shows_the_session(&format!("{show:?} {id}"));
            // the session takes the first one as the last part
            assert_eq!(drawn(&mut viewer.terminal).len(), usize::from(id == 4));
            core.read(hide.as_bytes());
        }
        viewer.finish();
        viewer.assert_shows_the_session("the shell again");
    }
}

#[test]
fn a_command_with_a_file_that_ends_an_image_in_parts_does_at_a_client_what_it_does_alone() {
    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(file.path(), [1, 2, 3]).unwrap();
    let path = file.path().canonicalize().unwrap();
    let path = path.to_str().unwrap();
    // Ghostty takes no raw device path of Windows
    let path = STANDARD.encode(path.strip_prefix(r"\\?\").unwrap_or(path));
    for (case, old, parts, command, file_at, old_stays) in [
        ("the same id", Some(2), 2, "a=T,i=2", Some(2), true),
        ("another id", Some(2), 2, "a=T,i=3", Some(3), false),
        ("no action", Some(2), 2, "i=2", Some(2), true),
        ("a frame", Some(2), 2, "a=f,i=2", None, false),
        ("a number", Some(1), 1, "a=T,I=7", Some(2), false),
        ("a number that gets the free id", None, 1, "a=T,I=7", Some(1), true),
    ] {
        let core = session();
        let old_image = old.map_or(String::new(), |id| image('T', id, 50, "") + "\r\n");
        let (first, _) = in_parts(&image('T', parts, 40, ""));
        core.read(format!("{old_image}{first}").as_bytes());
        let mut viewer = attach_at_once(&core);
        viewer.terminal.set_kitty_image_media(true, None, false).unwrap();
        core.read(format!("\x1b_G{command},q=2,t=f,f=24,s=1,v=1;{path}\x1b\\").as_bytes());
        viewer.finish();
        if let Some(id) = file_at {
            assert_eq!(viewer.pixels(id), Some(vec![1, 2, 3, 255]), "{case}");
        }
        assert_eq!(viewer.pixels(parts).is_some(), old_stays, "{case}");
        assert!(rgba(&mut core.lock().terminal, parts).is_none(), "{case}");
    }
}

#[test]
fn a_flood_that_drops_the_images_ends_the_parts_of_one_at_each_client() {
    const SHOW: &str = "\x1b[?1049h";
    const HIDE: &str = "\x1b[?1049l";
    let other_grid = GridSize { cols: 60, rows: 20 };
    let small = image('T', 1, 10, "");
    let flood = "\x1b_Ga=p,q=2,i=1,C=1\x1b\\".repeat(vt::MAX_IMAGE_PLACEMENTS + 1);
    let next = format!("{}\r\n$ ", image('T', 3, 40, ",c=8,r=3"));
    // the screen of the parts, what hides it before the flood, and what shows it again
    for (screen, away, back) in [("", "", ""), ("", SHOW, HIDE), (SHOW, HIDE, SHOW)] {
        // the flood ends between two sequences, inside one, and inside the next image, which is then the last part
        for (cut, id) in [(0, 0), (0, 2), (2, 2), (20, 2)] {
            let case = format!("{screen:?} {away:?} {cut} {id}");
            let core = session();
            // the second one is the image that the parts replace
            core.read(format!("{screen}{small}{}\r\n", image('T', 2, 10, "")).as_bytes());
            let mut viewers = vec![attach_at_once(&core)];
            // all the pixels, and no end
            let whole = image('T', id, 50, ",c=20,r=4").replacen(';', ",m=1;", 1);
            core.read(whole.as_bytes());
            viewers.push(attach_at_once(&core));
            viewers.push(Viewer::within(&core, Some(Images::Local), other_grid, Duration::ZERO));
            let again = if away.is_empty() { "" } else { &small };
            let after = format!("{back}\x1b[0m{next}");
            core.read(format!("{away}{again}{flood}{}", &after[..cut]).as_bytes());
            if cut == 0 {
                assert_eq!(core.lock().terminal.kitty_placements(), 0, "{case}");
                viewers.push(attach_at_once(&core));
            }
            core.read(&after.as_bytes()[cut..]);
            let (cursor, pixels) = {
                let mut state = core.lock();
                (state.terminal.cursor(), rgba(&mut state.terminal, 3))
            };
            assert_eq!(pixels.is_some(), cut < 20, "{case}");
            for (nth, viewer) in viewers.iter_mut().enumerate() {
                viewer.finish();
                assert_eq!(viewer.pixels(3), pixels, "{case}, viewer {nth}");
                if id == 2 {
                    assert!(viewer.pixels(2).is_none(), "{case}, viewer {nth}");
                }
                assert_eq!(viewer.terminal.cursor(), cursor, "{case}, viewer {nth}");
                assert_eq!(viewer.answers.load(Ordering::Relaxed), 0, "{case}, viewer {nth}");
            }
        }
    }
}

#[test]
fn a_flood_of_commands_that_never_end_a_sequence_is_bounded_and_ends_the_parts_of_an_image() {
    let core = session();
    core.read(image('T', 1, 10, "").as_bytes());
    let mut viewers = vec![attach_at_once(&core)];
    core.read(in_parts(&image('T', 2, 50, ",c=20,r=4")).0.as_bytes());
    viewers.push(attach_at_once(&core));
    // each ESC ends a command and starts the next one
    let place = "_Ga=p,q=2,i=1,C=1\x1b";
    core.read(format!("\x1b{}", place.repeat(vt::MAX_IMAGE_PLACEMENTS + 1)).as_bytes());
    core.read(place.as_bytes());
    assert_eq!(core.lock().terminal.kitty_placements(), 0);
    core.read(format!("{}below", &image('T', 3, 40, ",c=8,r=3")[1..]).as_bytes());
    let mut state = core.lock();
    let (cursor, pixels) = (state.terminal.cursor(), rgba(&mut state.terminal, 3));
    drop(state);
    assert!(pixels.is_some());
    for viewer in &mut viewers {
        viewer.finish();
        assert_eq!(viewer.pixels(3), pixels);
        assert_eq!(viewer.terminal.cursor(), cursor);
    }
}

#[test]
fn an_image_that_the_program_never_ended_holds_up_no_later_client() {
    let core = session();
    core.read(image('T', 1, 200, "").as_bytes());
    let (first, _) = in_parts(&image('T', 2, 50, ""));
    core.read(first.as_bytes());
    let mut state = core.lock();
    assert!(state.upload_goes_on());
    let upload = state.replies.uploads.0[0].as_mut().unwrap();
    upload.at = upload.at.checked_sub(UPLOAD_WAIT).unwrap();
    assert!(!state.upload_goes_on());
    drop(state);
    // a command that is no part
    core.read(b"^C\r\n$ \x1b_Ga=p,q=2,i=1,p=1001,c=1,r=1\x1b\\");
    let mut viewer = Viewer::attach(&core);
    viewer.finish();
    viewer.assert_shows_the_session("after the program stopped");
}

#[test]
fn an_image_in_parts_crosses_an_update_handoff_for_the_clients_that_come_after_it() {
    for command in [image('T', 2, 50, ",c=20,r=4"), image('T', 0, 50, ",c=20,r=4")] {
        let (old, new) = (session(), session());
        let (first, rest) = in_parts(&command);
        old.read(format!("{}text\r\n{first}", image('T', 1, 60, "")).as_bytes());
        let (cut, bytes, offset) = {
            let state = old.lock();
            let bytes = state.terminal.encode_snapshot().unwrap();
            (state.replies.uploads.cut(), bytes, state.offset)
        };
        let mut state = new.lock();
        let options = vt::SnapshotOptions {
            retain_continuation: true,
            ..vt::SnapshotOptions::default()
        };
        state.terminal = Terminal::restore_snapshot(bytes, options).unwrap();
        while state.terminal.restore_history_page().unwrap().is_some() {}
        let generation = state.terminal.kitty_graphics().unwrap().generation();
        state.replies.uploads = Uploads::taken(cut, offset, generation);
        state.offset = offset;
        drop(state);
        let mut viewer = attach_at_once(&new);
        new.read(format!("{rest}below").as_bytes());
        viewer.finish();
        viewer.assert_shows_the_session("after a handoff");
        assert_eq!(drawn(&mut viewer.terminal).len(), 2);
    }
}

#[test]
fn a_part_of_an_image_that_was_read_again_is_no_larger() {
    let core = session();
    core.read(image('T', 1, 600, "").as_bytes());
    let mut viewer = Viewer::attach(&core);
    viewer.settle();
    for restart in 0..=RESTARTS {
        if restart > 0 {
            core.read(b"\x1b_Ga=f,r=1,i=1,x=3,y=4,s=2,v=1,f=24,q=2;AQIDBAUG\x1b\\");
        }
        for _ in 0..2 {
            viewer.take();
            viewer.receive().unwrap();
            while viewer.receive().is_ok() {}
            viewer.sender.part = PART_MIN;
            viewer.settle();
        }
    }
    // each has one command
    assert!(viewer.parts.len() > RESTARTS as usize, "{:?}", viewer.parts);
    assert!(viewer.parts.iter().all(|part| *part < 2 * BAND), "{:?}", viewer.parts);
}

#[test]
fn an_image_goes_on_where_it_stopped_when_its_screen_shows_again() {
    let core = session();
    core.read(image('T', 1, 300, "").as_bytes());
    let mut whole = Viewer::attach(&core);
    whole.finish();
    let bytes: usize = whole.parts.iter().sum();
    let mut viewer = Viewer::attach(&core);
    viewer.sender.left = bytes;
    viewer.settle();
    viewer.take();
    viewer.settle();
    assert_eq!(viewer.parts.len(), 1);
    core.read(format!("\x1b[?1049h{}", image('T', 1, 10, "")).as_bytes());
    viewer.finish();
    core.read(b"\x1b[?1049l");
    viewer.finish();
    viewer.assert_shows_the_session("back from a pager");
    assert_eq!(viewer.sender.left, 0);
}

#[test]
fn an_image_that_waits_on_the_hidden_screen_takes_nothing_from_the_budget() {
    for back in [false, true] {
        let core = session();
        let (shell, program) = (image('T', 1, 130, ""), image('T', 2, 200, ""));
        core.read(format!("{shell}\x1b[?1049h\x1b[H{program}").as_bytes());
        let mut viewer = Viewer::attach(&core);
        // the image of the program fits, and after its first part that of the shell
        let budget = program.len() + 1024;
        viewer.sender.left = budget;
        viewer.settle();
        viewer.take();
        viewer.settle();
        assert_eq!(viewer.parts.len(), 1);
        assert!(viewer.sender.left > shell.len() && viewer.sender.left < 2 * shell.len());
        core.read(b"\x1b[?1049l");
        viewer.finish();
        viewer.assert_shows_the_session("the shell");
        if back {
            // without a clear
            core.read(b"\x1b[?47h");
            viewer.finish();
            assert!(rgba(&mut core.lock().terminal, 2).is_some());
            assert_eq!(viewer.pixels(2), None, "the rest no longer fits");
            let sent: usize = viewer.parts.iter().sum();
            assert!(sent <= budget, "{sent} of {budget}");
        }
    }
}

#[test]
fn a_client_that_does_not_ask_or_has_another_grid_gets_the_text_alone() {
    let core = session();
    core.read(format!("{}text", image('T', 1, 20, "")).as_bytes());
    let plain = capture(&mut core.lock(), Kind::Attach, 0, false).unwrap().0;
    assert!(!plain.windows(3).any(|bytes| bytes == b"\x1b_G"));
    for (images, size) in [
        (None, SIZE),
        (Some(Images::Local), GridSize { cols: 60, rows: 24 }),
        (Some(Images::Local), GridSize { cols: 80, rows: 30 }),
    ] {
        let mut viewer = Viewer::with(&core, images, size);
        viewer.finish();
        assert_eq!(viewer.pixels(1), None, "{images:?} {size:?}");
        assert!(viewer.parts.is_empty());
    }
}

#[test]
fn an_animation_comes_as_the_frame_that_shows() {
    let core = session();
    core.read(
        concat!(
            "\x1b_Ga=T,q=2,f=32,i=1,s=1,v=1,c=2,r=1;/wAA/w==\x1b\\",
            "\x1b_Ga=f,q=2,f=32,i=1,s=1,v=1,z=40;AAD//w==\x1b\\",
            "\x1b_Ga=a,q=2,i=1,c=2\x1b\\",
        )
        .as_bytes(),
    );
    let mut viewer = Viewer::attach(&core);
    viewer.finish();
    assert_eq!(viewer.pixels(1), Some(vec![0, 0, 255, 255]));
}

#[test]
fn a_gray_picture_comes_with_its_pixels() {
    let core = session();
    let picture = png(70, 30);
    core.read(format!("\x1b_Ga=T,q=2,f=100,i=1;{picture}\x1b\\").as_bytes());
    let mut viewer = Viewer::attach(&core);
    viewer.finish();
    viewer.assert_shows_the_session("a PNG");
    for (format, pixels, drawn) in [
        (KittyFormat::Gray, vec![9, 8], vec![9, 9, 9, 255, 8, 8, 8, 255]),
        (KittyFormat::GrayAlpha, vec![9, 1, 8, 2], vec![9, 9, 9, 1, 8, 8, 8, 2]),
    ] {
        let rows = Rows {
            id: 2,
            row: 0,
            width: 2,
            height: 1,
            format,
            pixels,
        };
        viewer
            .terminal
            .vt_write(b"\x1b_Ga=t,q=2,i=2,f=32,s=2,v=1;AAAAAAAAAAA=\x1b\\");
        viewer.terminal.vt_write(&rows.command());
        assert_eq!(viewer.pixels(2), Some(drawn), "{format:?}");
    }
}

#[test]
fn the_size_of_a_part_follows_the_time_that_the_last_one_took() {
    let mut sender = Sender::new(Some(Images::Remote));
    let sizes = |sender: &mut Sender, took: u64| {
        (0..8)
            .map(|_| {
                sender.ready = false;
                sender.taken(0, sender.sent_at + Duration::from_millis(took));
                sender.part
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(sizes(&mut sender, 1).last(), Some(&PART_MAX));
    assert_eq!(sizes(&mut sender, 100), [PART_MAX; 8]);
    assert_eq!(sizes(&mut sender, 500).last(), Some(&PART_MIN));
    sender.ready = false;
    sender.taken(7, Instant::now());
    assert!(!sender.ready, "another epoch's answer");
}

/// Ghostty refuses a deflate block without distance codes, which a compressor may write for pixels with no repetition.
#[test]
fn pixels_without_repetition_come_too() {
    let core = session();
    let pixels: Vec<u8> = (0..300_u32 * 200)
        .flat_map(|at| {
            let [_, red, green, blue] = at.wrapping_mul(0x9E37_79B1).to_be_bytes();
            [red, green, blue, 255]
        })
        .collect();
    let data = STANDARD.encode(&pixels);
    core.read(format!("\x1b_Ga=T,q=2,i=1,f=32,s=300,v=200,c=30,r=5;{data}\x1b\\").as_bytes());
    let mut viewer = Viewer::attach(&core);
    viewer.finish();
    assert_eq!(viewer.pixels(1), Some(pixels));
}

#[test]
fn small_images_share_a_part() {
    let core = session();
    let images: Vec<_> = (1..=300).map(|id| image('T', id, 4, ",C=1")).collect();
    core.read(images.concat().as_bytes());
    let mut viewer = Viewer::attach(&core);
    viewer.finish();
    assert!(viewer.parts.len() < 5, "{:?}", viewer.parts);
    viewer.assert_shows_the_session("many");
}

#[test]
fn an_image_on_the_rest_of_a_wrapped_line_in_the_history_is_left_out_and_the_line_stays_whole() {
    let core = session();
    let long = "a".repeat(200);
    let on_the_rest = image('T', 1, 8, ",C=1");
    let on_a_start = image('T', 2, 8, ",C=1");
    core.read(format!("{long}\x1b[2;5H{on_the_rest}\x1b[5;1H{on_a_start}\x1b[24;1H").as_bytes());
    core.read("\r\n".repeat(10).as_bytes());
    let mut viewer = Viewer::attach(&core);
    viewer.finish();
    assert_eq!(viewer.pixels(1), None);
    assert_eq!(viewer.pixels(2), rgba(&mut core.lock().terminal, 2));
    let wraps = |terminal: &Terminal| {
        [0, 1, 2].map(|row| {
            terminal
                .row_wraps(vt::Point::new(vt::PointTag::Screen, 0, row))
                .unwrap()
        })
    };
    assert_eq!(wraps(&core.lock().terminal), [true, true, false]);
    assert_eq!(wraps(&viewer.terminal), [true, true, false]);
}

#[test]
fn an_image_that_changes_before_all_of_it_is_read_is_given_up() {
    let core = session();
    core.read(image('T', 1, 300, "").as_bytes());
    let mut viewer = Viewer::attach(&core);
    for _ in 0..50 {
        while viewer.receive().is_ok() {}
        // some rows of it
        viewer.turn();
        core.read(image('T', 1, 300, "").as_bytes());
    }
    assert!(viewer.sender.idle());
    viewer.finish();
    assert_eq!(viewer.parts, [0; 0]);
    viewer.assert_shows_the_session("given up");
}
