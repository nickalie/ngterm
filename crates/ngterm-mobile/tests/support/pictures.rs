//! A picture that stands on the screen of the machine's pane before the phone attaches it: it is there after the phone
//! hid and showed the pane, after a lost link and after Take control. One that is larger than what a phone gets for an
//! attach leaves no image behind, on the shell's screen under a full-screen program too, and those around it come. An
//! attach in the middle of a picture that the program sends in parts keeps the picture that was there. The other one
//! comes after its last part, with its pixels, and what the program draws below it is in the right rows.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use ngterm_mobile::rows::FRAME_IMAGES;

use crate::machine::{World, quoted};
use crate::phone::{Client, GRID, Images, MACHINE_ID, WAIT, block_on, enter, images};
use crate::steps::{create_and_read, reconnect};

const SIDE: u32 = 200;
/// The frame's last section with one image and one placement, and where the image's key is in it.
const SECTION: usize = 16 + 20 + 45;
const KEY: usize = 12;
const FLAGS: usize = 6;

/// Pixels that do not compress, so that they come in more than one part.
fn pixels() -> Vec<u8> {
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    (0..SIDE * SIDE)
        .flat_map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let [red, green, blue, ..] = state.to_be_bytes();
            [red, green, blue, 255]
        })
        .collect()
}

/// The one image of the shown pane, when its frame has one.
fn shown(client: &Client) -> Option<Vec<u8>> {
    let pane = client.terminal.as_ref()?;
    let frame = pane.frame(0).ok()?;
    if u16::from(frame[FLAGS]) & FRAME_IMAGES == 0 {
        return None;
    }
    let key = &frame[frame.len() - SECTION + KEY..];
    let id = u32::from_le_bytes(key[..4].try_into().expect("an id"));
    let generation = u64::from_le_bytes(key[4..12].try_into().expect("a generation"));
    pane.image(id, generation).map(|image| image.pixels)
}

fn wait_picture(client: &mut Client, when: &str) {
    let expected = pixels();
    let deadline = Instant::now() + WAIT;
    while shown(client).as_ref() != Some(&expected) {
        client.drain();
        assert!(Instant::now() < deadline, "{when}: the pane never showed the picture");
        thread::sleep(Duration::from_millis(50));
    }
}

pub(crate) fn a_picture_stays_through_each_attach(world: &World, phone: &mut Client) {
    use base64::Engine as _;
    phone.core.show_images(true).expect("the app draws images");
    let session = create_and_read(phone);
    let pane = phone.pane.clone().expect("a shown pane");
    let data = base64::engine::general_purpose::STANDARD.encode(pixels());
    let picture = world.work.join("picture");
    std::fs::write(
        &picture,
        format!("\x1b_Ga=T,i=7,f=32,s={SIDE},v={SIDE},c=20,r=5,q=2;{data}\x1b\\\r\n"),
    )
    .expect("write the picture");
    let terminal = phone.terminal.clone().expect("a shown pane");
    assert!(
        terminal
            .type_text(format!("cat '{}'", picture.display()))
            .expect("type")
    );
    assert!(terminal.key(enter()).expect("press enter"));
    wait_picture(phone, "as the program draws it");

    phone
        .core
        .hide_pane(MACHINE_ID.to_owned(), session.clone(), pane.clone())
        .expect("hide the pane");
    phone.drain();
    let attached = phone.seen.attached;
    let again = phone
        .core
        .show_pane(MACHINE_ID.to_owned(), session.clone(), pane.clone(), GRID);
    phone.terminal = Some(block_on(again).expect("show the pane again"));
    phone.wait("the pane attached again", |seen| seen.attached > attached);
    wait_picture(phone, "after a hide and a show");

    reconnect(phone, &world.proxy);
    wait_picture(phone, "after a lost link");

    phone.take_lead(&session, &pane);
    wait_picture(phone, "after Take control");
}

/// The bytes of each command in which `kitten icat` sends a picture.
const PART: usize = 4096;
/// A picture of this many pixels a side takes 23 MB as it is sent: more than the 16 MiB that a phone gets.
const TOO_LARGE: u32 = 2400;

/// The red, green and blue of the `side` x `side` random pixels of the picture `id`.
fn noise(id: u32, side: u32) -> Vec<u8> {
    let length = usize::try_from(side * side * 3).expect("a length");
    let mut state = 0x2545_F491_4F6C_DD1D_u64 ^ u64::from(id);
    (0..length.div_ceil(8))
        .flat_map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state.to_le_bytes()
        })
        .take(length)
        .collect()
}

/// Draws the picture `id` of `side` x `side` pixels over four rows, in parts as `kitten icat` sends it.
fn draw(id: u32, side: u32) -> String {
    use base64::Engine as _;
    let data = base64::engine::general_purpose::STANDARD.encode(noise(id, side));
    let mut keys = format!("a=T,q=2,i={id},f=24,s={side},v={side},c=10,r=4,");
    let mut left = data.as_str();
    let mut out = String::new();
    while !left.is_empty() {
        let (part, rest) = left.split_at(left.len().min(PART));
        let more = u8::from(!rest.is_empty());
        write!(out, "\x1b_G{keys}m={more};{part}\x1b\\").expect("write to a string");
        keys.clear();
        left = rest;
    }
    out.push_str("\r\n");
    out
}

/// A phone that shows a pane and draws images, and the files that the program of the pane prints in turn: each one once
/// it is there. The program makes `<file>.sent` after each.
struct Stage<'a> {
    phone: &'a mut Client,
    session: String,
    pane: String,
    stem: PathBuf,
    printed: u32,
}

impl<'a> Stage<'a> {
    fn new(world: &World, phone: &'a mut Client) -> Self {
        phone.core.show_images(true).expect("the app draws images");
        let session = create_and_read(phone);
        let pane = phone.pane.clone().expect("a shown pane");
        // the tests of a run share the scratch directory
        let stem = world.work.join(format!("print-{session}"));
        let loops = format!(
            "clear; n=1; while :; do while [ ! -e '{0}'-$n ]; do sleep 0.05; done; cat '{0}'-$n; : > '{0}'-$n.sent; \
             n=$((n+1)); done",
            stem.display()
        );
        let terminal = phone.terminal.clone().expect("a shown pane");
        assert!(terminal.type_text(format!("sh -c {}", quoted(&loops))).expect("type"));
        assert!(terminal.key(enter()).expect("press enter"));
        Self {
            phone,
            session,
            pane,
            stem,
            printed: 0,
        }
    }

    /// Has the program print `text`, and waits until it did, so that what the phone does next comes after it.
    fn print(&mut self, text: &str) {
        self.printed += 1;
        let partial = self.stem.with_extension("part");
        std::fs::write(&partial, text).expect("write what the pane prints");
        let name = format!("{}-{}", self.stem.display(), self.printed);
        std::fs::rename(partial, &name).expect("hand it to the pane");
        let sent = PathBuf::from(format!("{name}.sent"));
        let deadline = Instant::now() + WAIT;
        while !sent.exists() {
            self.phone.drain();
            assert!(Instant::now() < deadline, "the pane never printed {name}");
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn attach_again(&mut self) {
        let hidden = self
            .phone
            .core
            .hide_pane(MACHINE_ID.to_owned(), self.session.clone(), self.pane.clone());
        hidden.expect("hide the pane");
        self.phone.drain();
        let attached = self.phone.seen.attached;
        let shown = self
            .phone
            .core
            .show_pane(MACHINE_ID.to_owned(), self.session.clone(), self.pane.clone(), GRID);
        self.phone.terminal = Some(block_on(shown).expect("show the pane again"));
        self.phone
            .wait("the pane attached again", |seen| seen.attached > attached);
    }

    /// Waits until the pane shows `text` and holds `pictures` alone, each one given as its id, its side and its first
    /// row: with one placement, and with the pixels that the program sent.
    fn wait(&mut self, when: &str, text: &str, pictures: &[(u32, u32, i32)]) {
        self.phone.wait_screen(text);
        let rows: Vec<(u32, i32)> = pictures.iter().map(|(id, _, row)| (*id, *row)).collect();
        let sent: Vec<(u32, Vec<u8>)> = pictures
            .iter()
            .map(|(id, side, _)| {
                let pixels = noise(*id, *side);
                let opaque = pixels.chunks(3).flat_map(|pixel| [pixel[0], pixel[1], pixel[2], 255]);
                (*id, opaque.collect())
            })
            .collect();
        let deadline = Instant::now() + WAIT;
        loop {
            self.phone.drain();
            let pane = self.phone.terminal.clone().expect("a shown pane");
            let Images { held, mut placed } = images(&pane.frame(0).expect("a frame"));
            placed.sort_unstable();
            let mut shown: Vec<(u32, Vec<u8>)> = held
                .iter()
                .filter_map(|(id, generation)| Some((*id, pane.image(*id, *generation)?.pixels)))
                .collect();
            shown.sort_unstable();
            if held.len() == sent.len() && placed == rows && shown == sent {
                return;
            }
            let wrong: Vec<u32> = shown
                .iter()
                .filter(|one| !sent.contains(one))
                .map(|(id, _)| *id)
                .collect();
            assert!(
                Instant::now() < deadline,
                "{when}: the pane holds {held:?} at the rows {placed:?}, not {rows:?}; not the pixels sent: {wrong:?}"
            );
            thread::sleep(Duration::from_millis(50));
        }
    }
}

pub(crate) fn a_picture_past_the_limit_leaves_nothing_behind(world: &World, phone: &mut Client) {
    let mut stage = Stage::new(world, phone);
    stage.print(&format!("{}{}{}drawn", draw(1, 64), draw(2, TOO_LARGE), draw(3, 64)));
    // a phone that falls behind meanwhile starts from a new snapshot, so it can be without the second one already
    stage.phone.wait_screen("drawn");

    stage.attach_again();
    stage.wait("after an attach", "drawn", &[(1, 64, 0), (3, 64, 8)]);
    stage.print(&format!("\r\n{}more", draw(4, 64)));
    stage.wait("a later picture", "more", &[(1, 64, 0), (3, 64, 8), (4, 64, 13)]);

    stage.print(&format!("\x1b[?1049h\x1b[H{}full", draw(1, 64)));
    stage.wait("the full-screen program", "full", &[(1, 64, 0)]);
    stage.attach_again();
    stage.wait("after an attach under it", "full", &[(1, 64, 0)]);
    stage.print("\x1b[?1049l");
    stage.wait("after its end", "more", &[(1, 64, 0), (3, 64, 8), (4, 64, 13)]);
}

pub(crate) fn an_attach_in_the_middle_of_a_picture_keeps_the_one_before_it(world: &World, phone: &mut Client) {
    let mut stage = Stage::new(world, phone);
    stage.print(&format!("{}first\r\n", draw(1, 64)));
    stage.wait("the first picture", "first", &[(1, 64, 0)]);
    let second = draw(2, 200);
    let cut = second[..second.len() / 2].rfind("\x1b_G").expect("a part");
    stage.print(&second[..cut]);

    stage.attach_again();
    stage.wait("in the middle of the second", "first", &[(1, 64, 0)]);
    stage.print(&format!("{}second", &second[cut..]));
    stage.wait("after the end of the second", "second", &[(1, 64, 0), (2, 200, 5)]);
    stage.print(&format!("\r\n{}third", draw(3, 64)));
    stage.wait("the third picture", "third", &[(1, 64, 0), (2, 200, 5), (3, 64, 10)]);

    stage.attach_again();
    stage.wait(
        "after one more attach",
        "third",
        &[(1, 64, 0), (2, 200, 5), (3, 64, 10)],
    );
}
