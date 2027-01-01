//! A picture that stands on the screen of the machine's pane before the phone attaches it: it is there after the phone
//! hid and showed the pane, after a lost link and after Take control.

use std::thread;
use std::time::{Duration, Instant};

use ngterm_mobile::rows::FRAME_IMAGES;

use crate::machine::World;
use crate::phone::{Client, GRID, MACHINE_ID, WAIT, block_on, enter};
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
