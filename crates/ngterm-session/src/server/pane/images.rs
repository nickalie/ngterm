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
//! - None goes while the program's output stands inside a sequence or between the parts of an image of its own, whose
//!   data the client's terminal would take it for, nor while the image's screen is hidden, as a command acts on the
//!   screen that shows.
//! - An image whose pixels change meanwhile is read again, in larger parts each time. After [`RESTARTS`] the program
//!   draws it all the time, and what it draws reaches the client anyway.
//! - What a client gets over a link is bounded for the whole attach ([`Images::budget`]). An image that does not fit is
//!   deleted on the client, unless the program changed it since the snapshot.

use std::collections::VecDeque;
use std::io::Write as _;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use flate2::Compression;
use flate2::write::ZlibEncoder;
use ngterm_ghostty_vt::{KittyFormat, KittyImage};

use super::{Core, Pane, State};
use crate::protocol::Images;
use crate::server::clients::ClientId;
use crate::server::snapshot::{Listed, Stored};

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
    /// For the primary screen and the alternate one.
    due: [VecDeque<Stored>; 2],
    /// The image being read.
    image: Option<Image>,
    /// The ones read and not sent yet, all of one screen: small images share a part.
    held: VecDeque<Image>,
    /// The client's terminal took what it was sent.
    ready: bool,
    part: usize,
    sent_at: Instant,
}

/// An image read to be sent.
#[derive(Debug)]
struct Image {
    stored: Stored,
    screen: usize,
    generation: u64,
    height: u32,
    /// The first row not read yet.
    row: u32,
    /// The commands not sent yet, and their bytes.
    bands: VecDeque<Vec<u8>>,
    bytes: usize,
    restarts: u32,
    /// The image does not fit: the one command deletes it.
    left_out: bool,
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
            due: Default::default(),
            image: None,
            held: VecDeque::new(),
            ready: false,
            part: PART,
            sent_at: Instant::now(),
        }
    }

    /// The client was sent the snapshot of `epoch`, which left the images `listed` transparent.
    pub fn begin(&mut self, epoch: u64, listed: Listed) {
        self.epoch = epoch;
        self.due = [listed.primary.into(), listed.alternate.into()];
        self.image = None;
        self.held.clear();
        self.ready = false;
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
        self.image.is_none() && self.held.is_empty() && self.due.iter().all(VecDeque::is_empty)
    }

    /// The bytes of the images read and not sent yet.
    fn held_bytes(&self) -> usize {
        self.held.iter().map(|image| image.bytes).sum()
    }

    /// Puts back what is read of the other screen than `screen`.
    fn turn_to(&mut self, screen: usize) {
        let image = self.image.take_if(|image| image.screen != screen);
        if let Some(image) = image {
            self.due[image.screen].push_front(image.stored);
        }
        while let Some(image) = self.held.pop_back_if(|image| image.screen != screen) {
            self.due[image.screen].push_front(image.stored);
        }
    }

    /// Reads more images up to the size of a part, or queues a part, under the pane's lock.
    fn advance(&mut self, state: &mut State, client: ClientId) -> Advance {
        let screen = usize::from(state.terminal.alternate_screen());
        self.turn_to(screen);
        if self.image.is_some() || (self.held_bytes() < self.part && !self.due[screen].is_empty()) {
            return self.read_more(state, screen);
        }
        if self.held.is_empty() || !self.ready || !state.terminal.at_ground() || state.replies.image_data_due(screen) {
            return Advance::Step(Step::Wait);
        }
        let data = self.take_part(state);
        if data.is_empty() {
            return Advance::Step(Step::Again);
        }
        self.left = self.left.saturating_sub(data.len());
        if state.clients.images(client, self.epoch, data) {
            (self.ready, self.sent_at) = (false, Instant::now());
            Advance::Step(Step::Again)
        } else {
            // detached, or behind: its next snapshot has the images again
            Advance::Step(Step::Wait)
        }
    }

    /// The next rows of the image being read, or of the next one due.
    fn read_more(&mut self, state: &mut State, screen: usize) -> Advance {
        let stored = match &self.image {
            Some(image) => Some(image.stored),
            None => self.due[screen].pop_front(),
        };
        let graphics = state.terminal.kitty_graphics();
        let found = stored.and_then(|stored| Some((stored, graphics.as_ref()?.image(stored.id)?)));
        let Some((stored, found)) = found else {
            self.image = None;
            return Advance::Step(Step::Again);
        };
        let image = match self.image.take() {
            Some(image) if image.generation == found.generation => Some(image),
            Some(image) => image.again(&found),
            None => Some(Image::new(stored, screen, &found, 0)),
        };
        let Some(mut image) = image else {
            return Advance::Step(Step::Again);
        };
        let rows = image.read(&found);
        self.image = rows.is_some().then_some(image);
        rows.map_or(Advance::Step(Step::Again), Advance::Read)
    }

    /// The next commands, up to the size of a part; none for images that are gone. One whose pixels changed is the next to
    /// be read.
    fn take_part(&mut self, state: &mut State) -> Vec<u8> {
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
            image.take(self.part, &mut data);
            if !image.bands.is_empty() {
                self.held.push_front(image);
                break;
            }
        }
        data
    }

    /// The command of rows read before, made without the pane's lock.
    fn read(&mut self, command: Vec<u8>) {
        let left = self.left.saturating_sub(self.held_bytes());
        let Some(image) = &mut self.image else {
            return;
        };
        image.bytes += command.len();
        image.bands.push_back(command);
        let fits = image.bytes <= left || image.leave_out();
        if !fits {
            self.image = None;
        } else if image.row == image.height {
            self.held.extend(self.image.take());
        }
    }
}

enum Advance {
    Step(Step),
    Read(Rows),
}

impl Image {
    fn new(stored: Stored, screen: usize, found: &KittyImage<'_>, restarts: u32) -> Self {
        Self {
            stored,
            screen,
            generation: found.generation,
            height: found.height,
            row: 0,
            bands: VecDeque::new(),
            bytes: 0,
            restarts,
            left_out: false,
        }
    }

    /// The image read again after its pixels changed to those of `found`; `None` once it is given up.
    fn again(&self, found: &KittyImage<'_>) -> Option<Self> {
        (self.restarts < RESTARTS && !self.left_out)
            .then(|| Self::new(self.stored, self.screen, found, self.restarts + 1))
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

    /// Moves its next commands to `data` while that is at most `size` bytes, more for an image that had to be read again. At
    /// least one goes to an empty `data`.
    fn take(&mut self, size: usize, data: &mut Vec<u8>) {
        let size = size << (2 * self.restarts);
        while let Some(band) = self.bands.pop_front() {
            if !data.is_empty() && data.len() + band.len() > size {
                self.bands.push_front(band);
                return;
            }
            self.bytes = self.bytes.saturating_sub(band.len());
            data.extend(band);
        }
    }

    /// The image does not fit: what is left is to delete the transparent one. False when the program changed it since
    /// the snapshot, as the client may then have all of it.
    fn leave_out(&mut self) -> bool {
        if self.restarts > 0 || self.stored.generation.is_some_and(|stored| stored != self.generation) {
            return false;
        }
        self.row = self.height;
        let delete = format!("\x1b_Ga=d,d=I,q=2,i={}\x1b\\", self.stored.id).into_bytes();
        self.bytes = delete.len();
        self.bands = [delete].into();
        self.left_out = true;
        true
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
        Advance::Read(rows) => {
            sender.read(rows.command());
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
