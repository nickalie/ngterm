//! The images of a session on the terminal of a client that attaches after the program drew them, through the binary's
//! server and the client library. Unix only: Windows' pseudoconsole takes the images out of a program's output.
#![cfg(unix)]

#[expect(dead_code, reason = "the helpers serve every test of the binary")]
mod binary;
#[expect(dead_code, reason = "the helpers serve every server test")]
mod support;

use std::path::PathBuf;
use std::sync::mpsc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use binary::{COLS, Namespace, ROWS};
use ngterm_ghostty_vt::{SESSION_IMAGE_STORAGE, Terminal};
use ngterm_session::client::{AttachEvent, Attachment, Client};
use ngterm_session::protocol::{AttachRequest, GridSize, Images, ReplyMetadata};
use ngterm_session::server::spawn::StartOptions;
use support::{PATIENCE, TestResult, tagged};

const SIDE: u32 = 400;

/// Pixels that do not compress, so that they come in more than one part.
fn pixels() -> Vec<u8> {
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    (0..SIDE * SIDE * 3)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state.to_be_bytes()[0]
        })
        .collect()
}

/// A file with the command that draws the image 7, and a line of text.
fn picture(namespace: &Namespace) -> TestResult<PathBuf> {
    std::fs::create_dir_all(&namespace.directory)?;
    let picture = namespace.directory.join("picture");
    let data = STANDARD.encode(pixels());
    std::fs::write(
        &picture,
        format!("\x1b_Ga=T,i=7,f=24,s={SIDE},v={SIDE},c=20,r=5,q=2;{data}\x1b\\\r\ndrawn\r\n"),
    )?;
    Ok(picture)
}

/// A namespace with the session `shown`, whose program drew the image 7 and then echoes what it reads.
fn drawn() -> TestResult<Namespace> {
    let namespace = Namespace::new()?;
    let picture = picture(&namespace)?;
    namespace.create(
        "shown",
        support::script(&format!("cat '{}'; exec sh", picture.display())),
    )?;
    namespace.screen_until("shown", |text| text.contains("drawn"));
    Ok(namespace)
}

fn attach(namespace: &Namespace, images: Option<Images>) -> TestResult<Attachment> {
    Ok(Client::new(&namespace.directory)
        .showing(images)
        .attach(AttachRequest {
            name: "shown".to_owned(),
            create: None,
            size: GridSize { cols: COLS, rows: ROWS },
            managed: None,
            metadata: ReplyMetadata::default(),
        })?)
}

/// Feeds what comes to `terminal` until `done`, and says that it took the images when `takes`. How many parts came.
fn feed(
    attachment: &mut Attachment,
    terminal: &mut Terminal,
    takes: bool,
    done: impl Fn(&mut Terminal) -> bool,
) -> TestResult<usize> {
    let mut parts = 0;
    while !done(terminal) {
        match attachment.reader.recv()?.ok_or("the stream ended")? {
            AttachEvent::SnapshotChunk(data) | AttachEvent::Output { data, .. } => terminal.vt_write(&data),
            AttachEvent::Images { epoch, data } => {
                terminal.vt_write(&data);
                parts += 1;
                if takes {
                    attachment.writer.images_taken(epoch)?;
                }
            }
            AttachEvent::Exit(status) => return Err(format!("the session ended: {status:?}").into()),
            _ => {}
        }
    }
    Ok(parts)
}

fn terminal() -> TestResult<Terminal> {
    Ok(Terminal::bounded(COLS, ROWS, SESSION_IMAGE_STORAGE)?)
}

fn text(terminal: &mut Terminal) -> String {
    ngterm_session::server::api::read_screen(terminal, 0, false)
        .map(|screen| screen.text)
        .unwrap_or_default()
}

fn has_pixels(terminal: &mut Terminal) -> bool {
    let Some(graphics) = terminal.kitty_graphics() else {
        return false;
    };
    let Some(shown) = graphics.image(7).and_then(|image| image.pixels) else {
        return false;
    };
    let expected = pixels();
    let (expected, _) = expected.as_chunks::<3>();
    let (shown, _) = shown.as_chunks::<4>();
    expected.len() == shown.len() && expected.iter().zip(shown).all(|(a, b)| a[..] == b[..3] && b[3] == 255)
}

#[test]
fn an_image_drawn_before_the_attach_is_there_after_it() -> TestResult {
    let namespace = drawn()?;
    for images in [Images::Local, Images::Remote] {
        let mut attachment = attach(&namespace, Some(images))?;
        let mut terminal = terminal()?;
        let parts = feed(&mut attachment, &mut terminal, true, has_pixels)?;
        assert!(parts > 2, "{images:?}: {parts}");
        assert_eq!(terminal.kitty_placements(), 1);
        attachment.writer.detach()?;
    }
    Ok(())
}

#[test]
fn the_client_that_created_the_session_gets_the_image_again_after_it_fell_behind() -> TestResult {
    let namespace = Namespace::new()?;
    let picture = picture(&namespace)?;
    // more than the server keeps for a client, all on one row
    let flood = "yes xxxxxxxxxxxxxxx | tr '\\n' '\\r' | head -c 24000000";
    let program = format!("cat '{}'; {flood}; echo flood-end; exec sh", picture.display());
    let mut attachment = Client::new(&namespace.directory)
        .starting(StartOptions::new(&namespace.executable))
        .showing(Some(Images::Local))
        .attach(AttachRequest {
            name: "shown".to_owned(),
            create: Some(support::script(&program)),
            size: GridSize { cols: COLS, rows: ROWS },
            managed: None,
            metadata: ReplyMetadata::default(),
        })?;
    namespace.screen_until("shown", |text| text.contains("flood-end"));
    // the output has the image in RGB, and only what follows a snapshot makes it RGBA
    let (done, ended) = mpsc::channel();
    std::thread::spawn(move || {
        let mut terminal = terminal().unwrap();
        let parts = feed(&mut attachment, &mut terminal, true, has_pixels).unwrap();
        let _ = done.send((parts, terminal.kitty_placements()));
    });
    let (parts, placements) = ended.recv_timeout(PATIENCE)?;
    assert!(parts > 2, "{parts}");
    assert_eq!(placements, 1);
    Ok(())
}

#[test]
fn the_text_and_the_typing_of_a_client_do_not_wait_for_the_images() -> TestResult {
    let namespace = drawn()?;
    let mut attachment = attach(&namespace, Some(Images::Remote))?;
    let mut terminal = terminal()?;
    // the client never says that it took the images
    feed(&mut attachment, &mut terminal, false, |terminal| {
        text(terminal).contains("drawn")
    })?;
    attachment.writer.input(format!("{}\n", tagged("typed")).as_bytes())?;
    let parts = feed(&mut attachment, &mut terminal, false, |terminal| {
        text(terminal).contains("got:typed")
    })?;
    assert!(parts <= 1, "{parts} parts without an answer");
    assert!(!has_pixels(&mut terminal));
    Ok(())
}

#[test]
fn a_client_that_does_not_ask_for_images_gets_none() -> TestResult {
    let namespace = drawn()?;
    let mut attachment = attach(&namespace, None)?;
    let mut terminal = terminal()?;
    attachment.writer.input(format!("{}\n", tagged("typed")).as_bytes())?;
    let parts = feed(&mut attachment, &mut terminal, true, |terminal| {
        text(terminal).contains("got:typed")
    })?;
    assert_eq!(parts, 0);
    assert!(terminal.kitty_graphics().unwrap().image(7).is_none());
    Ok(())
}
