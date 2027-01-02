//! The pixels of the images that a snapshot left transparent (`server/snapshot/images.rs`), sent to one client in parts
//! after the text.
//!
//! - A part is made under the pane's lock and queued in the same hold, so it says what the session's terminal shows at
//!   its place in the stream. It is a row of Kitty commands that draw over the transparent image (`a=f,r=1`), each one
//!   complete, so the client's terminal drops what comes for an image that the program deleted meanwhile, and no command
//!   can bring one back.
//! - A part goes only when the client's queue is empty and its terminal has taken the part before it, or the snapshot
//!   ([`ImagesTaken`](crate::server::clients::ClientEvent::ImagesTaken)). Thus output and a key never wait for more
//!   than one part, whose size follows the time that the last one took.
//! - None goes while the program's output stands inside a sequence or between the parts of an image of its own
//!   ([`Uploads`]), whose data the client's terminal would take it for. A client that got none of those parts does not
//!   wait: a program that stopped in the middle of an image holds up no later client. Its terminal has a stand-in for
//!   them ([`LOAD`]), which such a part ends and starts again.
//! - An image whose first parts came before the client's snapshot comes after its last part ([`State::graphics_ran`]):
//!   transparent and placed by the program's own keys, so the rows after it are right at once, then its pixels as above.
//!   It does not wait for the answer to the part before it. If the parts make no image, the one that they replace goes.
//!   When a flood of images makes the session's terminal drop the parts ([`State::images_dropped`]), each client drops
//!   them at that place of the output. Accepted limits: a desktop client keeps the other images that the session
//!   dropped, and parts on the hidden screen end with the side effects of [`on_hidden_screen`].
//! - A command acts on the screen that shows, so each screen has its own queue ([`Queue`]), which goes on where it
//!   stopped when its screen shows again.
//! - An image whose pixels change meanwhile is read again. After [`RESTARTS`] the program draws it all the time, and what
//!   it draws reaches the client anyway.
//! - What a client gets over a link is bounded for the whole attach ([`Images::budget`]). Only what was sent counts: an
//!   image that waits, also one of the screen that is hidden, takes nothing from the others. An image that does not fit
//!   when its turn comes ([`Queue::take_part`]) is deleted on the client, unless the program changed it since the
//!   snapshot ([`Stored::generation`]): the client may then have all of it.

use std::collections::VecDeque;
use std::io::Write as _;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use flate2::Compression;
use flate2::write::ZlibEncoder;
use ngterm_ghostty_vt::{KittyFormat, KittyGraphics, KittyImage, Terminal, kitty_key};

use super::{Core, Pane, State, UPLOAD_WAIT};
use crate::protocol::Images;
use crate::server::clients::ClientId;
use crate::server::snapshot::{LOAD, LOAD_END, Listed, Stored, late_image, no_image, on_hidden_screen, replaced_id};

/// The pixels that one command draws, at least one row.
const BAND: usize = 64 * 1024;
/// The bytes of the first part, and the smallest and the largest size of a later one. A part has at least one command.
const PART: usize = 64 * 1024;
const PART_MIN: usize = 16 * 1024;
const PART_MAX: usize = 1024 * 1024;
/// A part that a client took sooner makes the next one larger, and one that took longer makes it smaller.
const QUICK: Duration = Duration::from_millis(50);
const SLOW: Duration = Duration::from_millis(150);
/// Small enough for a link, and still faster than one.
const LEVEL: Compression = Compression::new(3);
/// How often an image whose pixels changed is read again.
const RESTARTS: u32 = 3;

/// The images that the program sent only the first parts of, on the primary screen and on the alternate one. The
/// session's terminal decides if one is open (`Terminal::kitty_upload_open`): it can refuse a part, or drop those that
/// came.
#[derive(Debug, Default)]
pub struct Uploads([Option<Upload>; 2]);

#[derive(Debug)]
pub struct Upload {
    /// The control data of the first part, which says what the last one does.
    head: Vec<u8>,
    /// The image that the terminal had under the id of this one. After an update handoff, that id also when no image had
    /// it.
    replaced: Option<u32>,
    /// The offset of the output after the first part.
    start: u64,
    /// The offset of the output after the last part so far.
    end: u64,
    /// The generation of the images after the last graphics command so far.
    generation: u64,
    at: Instant,
}

impl Upload {
    fn new(head: Vec<u8>, offset: u64, generation: u64) -> Self {
        Self {
            replaced: replaced_id(&head),
            head,
            start: offset,
            end: offset,
            generation,
            at: Instant::now(),
        }
    }
}

/// Whether a command with this `control` data can be a part of an image; in doubt, it can.
fn is_part(control: Option<&[u8]>) -> bool {
    control.is_none_or(|control| matches!(kitty_key(control, b'a'), None | Some(b"t" | b"T" | b"f")))
}

impl Uploads {
    /// Whether each screen has one.
    pub(in crate::server) fn unfinished(&self) -> [bool; 2] {
        self.0.each_ref().map(Option::is_some)
    }

    /// The terminal dropped the parts on the primary screen.
    pub(in crate::server) fn cleared(&mut self) {
        self.0[0] = None;
    }

    /// For an update handoff: the control data of the first part of each open upload.
    pub(super) fn cut(&self) -> [Option<String>; 2] {
        let head = |upload: &Upload| String::from_utf8_lossy(&upload.head).into_owned();
        self.0.each_ref().map(|upload| upload.as_ref().map(head))
    }

    /// The uploads of a [`Uploads::cut`] at `offset` of the output, in a terminal whose images have `generation`.
    pub(super) fn taken(cut: [Option<String>; 2], offset: u64, generation: u64) -> Self {
        Self(cut.map(|head| Some(Upload::new(head?.into_bytes(), offset, generation))))
    }

    /// Whether the terminal of a client whose snapshot stands at `offset` got a part of an open upload.
    fn reached(&self, screen: usize, offset: u64) -> bool {
        self.0[screen].as_ref().is_some_and(|upload| upload.end > offset)
    }

    /// Whether the terminal of a client that got no part has a stand-in for the parts so far.
    fn open(&self, screen: usize) -> bool {
        self.0[screen].is_some()
    }
}

impl State {
    /// Whether the program is sending the parts of an image now.
    pub(super) fn upload_goes_on(&self) -> bool {
        let upload = &self.replies.uploads.0[usize::from(self.terminal.alternate_screen())];
        upload.as_ref().is_some_and(|upload| upload.at.elapsed() < UPLOAD_WAIT)
    }

    /// The output so far ended with a Kitty graphics command that the terminal ran. After the last part of an image, each
    /// client that did not get the first one gets the image, or loses the one that the parts replaced.
    pub(in crate::server) fn graphics_ran(&mut self) {
        let alternate = self.terminal.alternate_screen();
        let control = self.replies.graphics.kitty_control();
        let upload = &mut self.replies.uploads.0[usize::from(alternate)];
        if upload.is_none() && !is_part(control) {
            return;
        }
        if self.terminal.kitty_upload_open() {
            let graphics = self.terminal.kitty_graphics();
            let generation = graphics.as_ref().map_or(0, KittyGraphics::generation);
            let there = |id: &u32| graphics.as_ref().is_some_and(|graphics| graphics.image(*id).is_some());
            let first = || Upload {
                replaced: control.and_then(replaced_id).filter(there),
                ..Upload::new(control.unwrap_or_default().to_vec(), self.offset, generation)
            };
            let upload = upload.get_or_insert_with(first);
            upload.generation = generation;
            if is_part(control) {
                (upload.end, upload.at) = (self.offset, Instant::now());
            }
            return;
        }
        let Some(upload) = upload.take() else {
            return;
        };
        let terminal = &mut self.terminal;
        self.clients.image_late(upload.start, || {
            let mut listed = Listed::default();
            let data = match late_image(terminal, &upload.head, upload.generation) {
                Some((stored, data)) => {
                    let screen = if alternate {
                        &mut listed.alternate
                    } else {
                        &mut listed.primary
                    };
                    screen.push(stored);
                    data
                }
                None => no_image(upload.replaced, control.unwrap_or_default()),
            };
            (listed, after_command(terminal, data))
        });
    }

    /// The terminal dropped all images with the parts that came so far, at ground or after a graphics command. No command
    /// of the program says so, thus each client that shows images is told, also one that has the first part.
    pub(in crate::server) fn images_dropped(&mut self) {
        let alternate = self.terminal.alternate_screen();
        let uploads = std::mem::take(&mut self.replies.uploads).0;
        for (upload, on_alternate) in uploads.into_iter().zip([false, true]) {
            let Some(upload) = upload else {
                continue;
            };
            self.clients.image_late(0, || {
                let data = no_image(upload.replaced, b"");
                let data = if on_alternate == alternate {
                    data
                } else {
                    on_hidden_screen(alternate, &data)
                };
                (Listed::default(), after_command(&self.terminal, data))
            });
        }
    }
}

/// `data` for the clients at a place of the output that is at ground or after the ESC that ended a graphics command.
fn after_command(terminal: &Terminal, data: Vec<u8>) -> Vec<u8> {
    if terminal.at_ground() {
        return data;
    }
    // the \ ends that command, and the ESC stands before what the program sends next
    [b"\\", &data[..], b"\x1b"].concat()
}

/// What the writer of a client does next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// There is more to do, or a part is queued.
    Again,
    /// Nothing until the client's next event.
    Wait,
}

/// The images that one client is still to get.
#[derive(Debug)]
pub struct Sender {
    /// The bytes left of the client's budget.
    left: usize,
    epoch: u64,
    /// Of the primary screen and of the alternate one.
    queues: [Queue; 2],
    /// The client's terminal took what it was sent.
    ready: bool,
    part: usize,
    sent_at: Instant,
}

/// The images of one screen, in order.
#[derive(Debug, Default)]
struct Queue {
    due: VecDeque<Stored>,
    /// The image being read.
    image: Option<Image>,
    /// The ones read and not sent yet: small images share a part.
    held: VecDeque<Image>,
}

impl Queue {
    fn new(due: Vec<Stored>) -> Self {
        Self {
            due: due.into(),
            ..Self::default()
        }
    }

    /// The image `id` that the client had is replaced.
    fn forget(&mut self, id: u32) {
        self.due.retain(|stored| stored.id != id);
        self.held.retain(|image| image.stored.id != id);
        self.image.take_if(|image| image.stored.id == id);
    }

    fn is_empty(&self) -> bool {
        self.image.is_none() && self.held.is_empty() && self.due.is_empty()
    }

    /// The bytes of the images read and not sent yet.
    fn held_bytes(&self) -> usize {
        self.held.iter().map(|image| image.bytes).sum()
    }
}

/// An image read to be sent.
#[derive(Debug)]
struct Image {
    stored: Stored,
    generation: u64,
    height: u32,
    /// The first row not read yet.
    row: u32,
    /// The commands not sent yet, and their bytes.
    bands: VecDeque<Vec<u8>>,
    bytes: usize,
    restarts: u32,
}

/// Some rows of an image, as the library stores them.
struct Rows {
    id: u32,
    row: u32,
    width: u32,
    height: u32,
    format: KittyFormat,
    pixels: Vec<u8>,
}

impl Sender {
    #[must_use]
    pub fn new(images: Option<Images>) -> Self {
        Self {
            left: images.map_or(0, Images::budget),
            epoch: 0,
            queues: Default::default(),
            ready: false,
            part: PART,
            sent_at: Instant::now(),
        }
    }

    /// The client was sent the snapshot of `epoch`, which left the images `listed` transparent.
    pub fn begin(&mut self, epoch: u64, listed: Listed) {
        self.epoch = epoch;
        self.queues = [listed.primary, listed.alternate].map(Queue::new);
        self.ready = false;
    }

    /// The client is sent `bytes` that bring it more transparent images in the same epoch, which it takes as a part.
    pub fn add(&mut self, listed: Listed, bytes: usize) {
        for (queue, images) in self.queues.iter_mut().zip([listed.primary, listed.alternate]) {
            for image in images {
                queue.forget(image.id);
                queue.due.push_back(image);
            }
        }
        self.left = self.left.saturating_sub(bytes);
        (self.ready, self.sent_at) = (false, Instant::now());
    }

    /// The client's terminal took all that it was sent in `epoch` up to the last part.
    pub fn taken(&mut self, epoch: u64, now: Instant) {
        if epoch != self.epoch || self.ready {
            return;
        }
        self.ready = true;
        let took = now.saturating_duration_since(self.sent_at);
        if took < QUICK {
            self.part = (self.part * 2).min(PART_MAX);
        } else if took > SLOW {
            self.part = (self.part / 2).max(PART_MIN);
        }
    }

    fn idle(&self) -> bool {
        self.queues.iter().all(Queue::is_empty)
    }

    /// Reads more images up to the size of a part, or queues a part, under the pane's lock.
    fn advance(&mut self, state: &mut State, client: ClientId) -> Advance {
        let screen = usize::from(state.terminal.alternate_screen());
        let queue = &mut self.queues[screen];
        if queue.image.is_some() || (queue.held_bytes() < self.part && !queue.due.is_empty()) {
            return match queue.read_more(state) {
                Some(rows) => Advance::Read(screen, rows),
                None => Advance::Step(Step::Again),
            };
        }
        if queue.held.is_empty()
            || !self.ready
            || !state.terminal.at_ground()
            || state
                .clients
                .from(client)
                .is_none_or(|from| state.replies.uploads.reached(screen, from))
        {
            return Advance::Step(Step::Wait);
        }
        let mut data = queue.take_part(state, self.part, self.left);
        if data.is_empty() {
            return Advance::Step(Step::Again);
        }
        if state.replies.uploads.open(screen) {
            data = [LOAD_END, &data, LOAD].concat();
        }
        let bytes = data.len();
        if state.clients.images(client, self.epoch, data) {
            self.left = self.left.saturating_sub(bytes);
            (self.ready, self.sent_at) = (false, Instant::now());
            Advance::Step(Step::Again)
        } else {
            // detached, or behind: its next snapshot has the images again
            Advance::Step(Step::Wait)
        }
    }

    /// The command of rows of `screen` read before, made without the pane's lock.
    fn read(&mut self, screen: usize, command: Vec<u8>) {
        let queue = &mut self.queues[screen];
        let Some(image) = &mut queue.image else {
            return;
        };
        image.bytes += command.len();
        image.bands.push_back(command);
        // one that is too large already does not fit later
        if image.row == image.height || image.bytes > self.left {
            queue.held.extend(queue.image.take());
        }
    }
}

impl Queue {
    /// The next rows of the image being read, or of the next one due; `None` when that one is gone.
    fn read_more(&mut self, state: &mut State) -> Option<Rows> {
        let image = self.image.take();
        let stored = match &image {
            Some(image) => image.stored,
            None => self.due.pop_front()?,
        };
        let graphics = state.terminal.kitty_graphics()?;
        let found = graphics.image(stored.id)?;
        let mut image = match image {
            Some(image) if image.generation == found.generation => image,
            Some(image) => image.again(&found)?,
            None => Image::new(stored, &found, 0),
        };
        let rows = image.read(&found)?;
        self.image = Some(image);
        Some(rows)
    }

    /// The next commands, up to `size` bytes, of images that fit in the `left` bytes of the budget, and those that delete
    /// the ones that do not; none for images that are gone. One whose pixels changed is the next to be read.
    fn take_part(&mut self, state: &mut State, size: usize, left: usize) -> Vec<u8> {
        let mut data = Vec::new();
        let Some(graphics) = state.terminal.kitty_graphics() else {
            self.held.clear();
            return data;
        };
        while let Some(mut image) = self.held.pop_front() {
            let Some(found) = graphics.image(image.stored.id) else {
                continue;
            };
            if found.generation != image.generation {
                self.image = image.again(&found);
                break;
            }
            if image.bytes > left.saturating_sub(data.len()) {
                if image.generation <= image.stored.generation {
                    data.extend(format!("\x1b_Ga=d,d=I,q=2,i={}\x1b\\", image.stored.id).into_bytes());
                }
                continue;
            }
            image.take(size, &mut data);
            if !image.bands.is_empty() {
                self.held.push_front(image);
                break;
            }
        }
        data
    }
}

enum Advance {
    Step(Step),
    /// Rows of an image of the screen that shows.
    Read(usize, Rows),
}

impl Image {
    fn new(stored: Stored, found: &KittyImage<'_>, restarts: u32) -> Self {
        Self {
            stored,
            generation: found.generation,
            height: found.height,
            row: 0,
            bands: VecDeque::new(),
            bytes: 0,
            restarts,
        }
    }

    /// The image read again after its pixels changed to those of `found`; `None` once it is given up.
    fn again(&self, found: &KittyImage<'_>) -> Option<Self> {
        (self.restarts < RESTARTS).then(|| Self::new(self.stored, found, self.restarts + 1))
    }

    /// The next rows, taken as read; `None` for an image whose pixels are not there.
    fn read(&mut self, found: &KittyImage<'_>) -> Option<Rows> {
        let pixels = found.pixels?;
        let stride = pixels.len() / (found.height as usize).max(1);
        let rows = (BAND / stride.max(1)).clamp(1, (self.height - self.row) as usize);
        let start = self.row as usize * stride;
        let pixels = pixels.get(start..start + rows * stride)?.to_vec();
        let height = u32::try_from(rows).ok()?;
        let row = self.row;
        self.row += height;
        Some(Rows {
            id: found.id,
            row,
            width: found.width,
            height,
            format: found.format,
            pixels,
        })
    }

    /// Moves its next commands to `data` while that is at most `size` bytes. At least one goes to an empty `data`.
    fn take(&mut self, size: usize, data: &mut Vec<u8>) {
        while let Some(band) = self.bands.pop_front() {
            if !data.is_empty() && data.len() + band.len() > size {
                self.bands.push_front(band);
                return;
            }
            self.bytes = self.bytes.saturating_sub(band.len());
            data.extend(band);
        }
    }
}

impl Rows {
    /// The command that draws them over the image.
    fn command(self) -> Vec<u8> {
        let (format, pixels) = match self.format {
            KittyFormat::Rgb => (24, self.pixels),
            KittyFormat::Rgba => (32, self.pixels),
            KittyFormat::Gray => (24, self.pixels.iter().flat_map(|&gray| [gray; 3]).collect()),
            KittyFormat::GrayAlpha => {
                let (pairs, _) = self.pixels.as_chunks::<2>();
                let pixels = pairs.iter().flat_map(|&[gray, alpha]| [gray, gray, gray, alpha]);
                (32, pixels.collect())
            }
        };
        let mut zlib = ZlibEncoder::new(Vec::new(), LEVEL);
        let packed = zlib.write_all(&pixels).and_then(|()| zlib.finish()).ok();
        let (data, key) = match packed.filter(|packed| packed.len() < pixels.len()) {
            Some(packed) => (STANDARD.encode(packed), ",o=z"),
            None => (STANDARD.encode(&pixels), ""),
        };
        let Self {
            id, row, width, height, ..
        } = self;
        format!("\x1b_Ga=f,q=2,i={id},r=1,X=1,y={row},f={format},s={width},v={height}{key};{data}\x1b\\").into_bytes()
    }
}

fn step(core: &Core, id: ClientId, sender: &mut Sender) -> Step {
    if sender.idle() {
        return Step::Wait;
    }
    let advance = sender.advance(&mut core.lock(), id);
    match advance {
        Advance::Step(step) => step,
        Advance::Read(screen, rows) => {
            sender.read(screen, rows.command());
            Step::Again
        }
    }
}

impl Pane {
    /// Goes on with the images of the client `id` by one step: some rows read, or a part queued for it.
    pub fn send_images(&self, id: ClientId, sender: &mut Sender) -> Step {
        step(&self.core, id, sender)
    }

    /// The client `id` shows images: from its next snapshot on it gets those of the session.
    pub fn want_images(&self, id: ClientId) {
        self.core.lock().clients.want_images(id);
    }

    /// The terminal of the client `id` took the images it was sent in `epoch`.
    pub fn images_taken(&self, id: ClientId, epoch: u64) {
        self.core.lock().clients.images_taken(id, epoch);
    }
}

#[cfg(test)]
mod tests;
