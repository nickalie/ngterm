//! The images of a screen in the snapshot of a client that shows images: each stored and placed image as a transparent
//! one of its size, with its placements at their cells. The client's terminal then moves, clips and deletes each one as
//! the output says, as the session's does, and the pixels can follow the text (`server/pane/images.rs`).
//!
//! Left out: a placement whose cell a client cannot be sure of (a client of another grid, a row of the history that is
//! the rest of a wrapped line, a placement relative to another one, whose parent the library does not tell), an image
//! without a placement (the library lists none), and the oldest images once the rest would take more than the session's
//! terminal may hold, as each pixel takes four bytes here.
//!
//! An image that the program sent only the first parts of is not in the terminal yet, and the client gets only its last
//! parts. [`LOAD`] stands for the first ones, so the client's terminal takes the last parts, and all else that the
//! program sends, as the session's does, but makes no image of them. When the session's terminal has the image, the
//! client gets it too ([`late_image`]). Until then both show the image whose id the program uses again. It goes at the
//! client too when the parts make no image, or when the session's terminal drops them ([`no_image`]).

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::sync::LazyLock;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use flate2::{Compress, Compression, FlushCompress};
use ngterm_ghostty_vt::{FormatExtras, KittyOrigin, Point, PointTag, Terminal, kitty_key};

use super::{SnapshotError, active, failed, format};
use crate::protocol::GridSize;
use crate::server::replies::KITTY_STORAGE_LIMIT;

/// The character whose cells show a virtual placement (Ghostty's `kitty/graphics_unicode.zig`).
const PLACEHOLDER: char = '\u{10EEEE}';

/// The first part of an image that no last part makes whole: a PNG that does not start as one. Quiet, as the terminal of a
/// client must not answer the program for it.
pub const LOAD: &[u8] = b"\x1b_Ga=t,q=2,f=100,m=1;AAAA\x1b\\";

/// Ends [`LOAD`], or the parts of an image of the program: a deletion that names no image, and each one ends them.
pub const LOAD_END: &[u8] = b"\x1b_Ga=d,d=i,q=2\x1b\\";

/// The keys of a command that say where and how it shows an image.
const DISPLAY_KEYS: &[u8] = b"pcrxywhXYzCUPQHV";

/// The transparent images that a snapshot has, for each screen, in the order to send their pixels in: those on the
/// visible rows first, the newest first, then those of the history.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listed {
    pub primary: Vec<Stored>,
    pub alternate: Vec<Stored>,
}

impl Listed {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.primary.is_empty() && self.alternate.is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stored {
    pub id: u32,
    /// The generation of its pixels, or a later one: that of a copy of the terminal, if the image was read from one.
    /// Ghostty counts generations up for all terminals of the process, so the image has a higher one only if the program
    /// changed it since the snapshot.
    pub generation: u64,
}

/// What a snapshot writes for the images of one screen.
#[derive(Debug, Default)]
pub(super) struct Images {
    /// The transparent images and their virtual placements, ahead of the history.
    pub stored: Vec<u8>,
    /// The placements of each row of the history that has one, for a cursor at the start of that row.
    pub history: Vec<(usize, Vec<u8>)>,
    /// The placements on the visible rows, for a blank screen with the cursor home, which they leave there.
    pub visible: Vec<u8>,
    pub listed: Vec<Stored>,
}

struct Image {
    stored: Stored,
    width: u32,
    height: u32,
    shown: bool,
}

impl Image {
    fn size(&self) -> usize {
        self.width as usize * self.height as usize * 4
    }
}

impl Images {
    /// The images of the screen `terminal` shows, for a client of the grid `client`.
    pub(super) fn read(terminal: &mut Terminal, client: GridSize) -> Result<Self, SnapshotError> {
        if terminal.kitty_placements() == 0 || (client.cols, client.rows) != (terminal.cols(), terminal.rows()) {
            return Ok(Self::default());
        }
        let above = terminal.total_rows().saturating_sub(usize::from(terminal.rows()));
        let origins = origins(terminal, above)?;
        let held = origins.iter().any(|origin| origin.placement.is_virtual) && shows_placeholder(terminal)?;
        let images = images(terminal, &origins, |origin| match origin.at {
            Some(at) => {
                let rows = origin.placement.render.map_or(1, |render| render.grid_rows.max(1));
                at.y as usize + rows as usize > above
            }
            None => held,
        });
        Ok(Self::write(&images, &origins, above))
    }

    fn write(images: &[Image], origins: &[KittyOrigin], above: usize) -> Self {
        let mut out = Self {
            listed: images.iter().map(|image| image.stored).collect(),
            ..Self::default()
        };
        // the oldest first, as a terminal that needs room drops the image that came first
        for image in images.iter().rev() {
            out.stored.extend(transparent(image));
        }
        let listed: HashSet<u32> = images.iter().map(|image| image.stored.id).collect();
        let mut named = HashSet::new();
        for origin in origins
            .iter()
            .filter(|origin| listed.contains(&origin.placement.image_id))
        {
            let id = origin.placement.placement_id;
            let name = id != 0 && named.insert((origin.placement.image_id, id));
            let place = place(origin, name);
            match origin.at {
                None => out.stored.extend(place),
                Some(at) if (at.y as usize) < above => {
                    let placed = [format!("\x1b[{}G", at.x + 1).as_bytes(), &place, b"\r"].concat();
                    let row = at.y as usize;
                    match out.history.last_mut() {
                        Some((last, bytes)) if *last == row => bytes.extend(placed),
                        _ => out.history.push((row, placed)),
                    }
                }
                Some(at) => {
                    let row = at.y as usize - above;
                    out.visible
                        .extend(format!("\x1b[{};{}H", row + 1, at.x + 1).into_bytes());
                    out.visible.extend(place);
                }
            }
        }
        if !out.visible.is_empty() {
            out.visible.extend_from_slice(b"\x1b[H");
        }
        out
    }
}

/// The placements that a client can have at their cells, by row, then as they were made.
fn origins(terminal: &mut Terminal, above: usize) -> Result<Vec<KittyOrigin>, SnapshotError> {
    let Some(graphics) = terminal.kitty_graphics() else {
        return Ok(Vec::new());
    };
    let mut origins = graphics.origins().map_err(failed)?;
    origins.retain(|origin| {
        let starts_line = |row: u32| {
            row as usize >= above
                || row == 0
                || terminal
                    .row_wraps(Point::new(PointTag::Screen, 0, row - 1))
                    .is_ok_and(|wraps| !wraps)
        };
        origin.at.map_or(origin.placement.is_virtual, |at| starts_line(at.y))
    });
    origins.sort_by_key(|origin| (origin.at.map(|at| at.y), origin.placement.placement_id));
    Ok(origins)
}

fn shows_placeholder(terminal: &mut Terminal) -> Result<bool, SnapshotError> {
    let rows = active(terminal);
    let text = format(terminal, rows, FormatExtras::empty(), false)?;
    Ok(String::from_utf8_lossy(&text).contains(PLACEHOLDER))
}

/// The images of `origins` in the order of [`Listed`], `shown` when one of their placements is, as many as fit.
fn images(terminal: &mut Terminal, origins: &[KittyOrigin], shown: impl Fn(&KittyOrigin) -> bool) -> Vec<Image> {
    let Some(graphics) = terminal.kitty_graphics() else {
        return Vec::new();
    };
    let mut images: HashMap<u32, Image> = HashMap::new();
    for origin in origins {
        let id = origin.placement.image_id;
        if let Some(image) = images.get_mut(&id) {
            image.shown |= shown(origin);
        } else if let Some(stored) = graphics.image(id) {
            let image = Image {
                stored: Stored {
                    id,
                    generation: stored.generation,
                },
                width: stored.width,
                height: stored.height,
                shown: shown(origin),
            };
            images.insert(id, image);
        }
    }
    let mut images: Vec<_> = images.into_values().collect();
    images.sort_by_key(|image| std::cmp::Reverse((image.shown, image.stored.generation)));
    let mut room = usize::try_from(KITTY_STORAGE_LIMIT).unwrap_or(usize::MAX);
    images
        .into_iter()
        .take_while(|image| {
            let left = room.checked_sub(image.size());
            room = left.unwrap_or(0);
            left.is_some()
        })
        .collect()
}

/// For a client that did not get the first parts of an image: what puts it into the client's terminal as its last part
/// put it into `terminal`, but transparent, and moves the cursor as far. `head` is the control data of the first part, and
/// `generation` that of the images before the last one. `None` when the parts made no image, or a frame.
pub fn late_image(terminal: &mut Terminal, head: &[u8], generation: u64) -> Option<(Stored, Vec<u8>)> {
    let shows = match kitty_key(head, b'a') {
        Some(b"T") => true,
        Some(b"f") => return None,
        _ => false,
    };
    let graphics = terminal.kitty_graphics()?;
    let found = if let Some(id) = image_id(head) {
        graphics.image(id)
    } else {
        let placements = graphics.placements().ok()?;
        let images = placements.iter().filter_map(|shown| graphics.image(shown.image_id));
        images.max_by_key(|image| image.generation)
    };
    let found = found.filter(|image| image.generation > generation)?;
    let image = Image {
        stored: Stored {
            id: found.id,
            generation: found.generation,
        },
        width: found.width,
        height: found.height,
        shown: shows,
    };
    let mut data = transparent(&image);
    if shows {
        data.extend(format!("\x1b_Ga=p,q=2,i={}", found.id).into_bytes());
        for pair in head.split(|byte| *byte == b',') {
            if matches!(pair, [key, b'=', ..] if DISPLAY_KEYS.contains(key)) {
                data.push(b',');
                data.extend_from_slice(pair);
            }
        }
        data.extend_from_slice(b"\x1b\\");
    }
    Some((image.stored, data))
}

/// As [`late_image`], for parts that made no image: it ends them at the client, if the last command did not, and deletes
/// the image that they `replaced`, as Ghostty does then. `last` is the control data of the command that ended them, empty
/// for none: an image from a file shows at a client alone, whose terminal can read it, and can have taken that id.
#[must_use]
pub fn no_image(replaced: Option<u32>, last: &[u8]) -> Vec<u8> {
    let file = matches!(kitty_key(last, b'a'), None | Some(b"t" | b"T"))
        && matches!(kitty_key(last, b't'), Some(b"f" | b"t" | b"s"));
    let taken = image_id(last).filter(|_| file);
    match replaced.filter(|id| taken != Some(*id)) {
        Some(id) => format!("\x1b_Ga=d,d=I,q=2,i={id}\x1b\\").into_bytes(),
        None => LOAD_END.to_vec(),
    }
}

/// The id whose image the parts replace that start with the control data `head`. A frame replaces none.
#[must_use]
pub fn replaced_id(head: &[u8]) -> Option<u32> {
    image_id(head).filter(|_| kitty_key(head, b'a') != Some(b"f"))
}

/// `data` for the screen that a client's terminal does not show, where `alternate` is the one that it shows. The cursor
/// of the hidden screen becomes a copy of the one that shows, also its shape. An open link and the selection end, and
/// mode 47 changes. At the start of a snapshot this has no effect, as the snapshot then writes the state of the session.
///
/// An accepted limit: when a flood drops the parts on the hidden screen, this goes into the middle of the output. Until
/// its next snapshot, the client can then show the shell with the shape of the program's cursor. Its rows can also move
/// when the window changes its size before the program ends.
#[must_use]
pub fn on_hidden_screen(alternate: bool, data: &[u8]) -> Vec<u8> {
    const SHOW: &[u8] = b"\x1b[?47h";
    const HIDE: &[u8] = b"\x1b[?47l";
    let (away, back) = if alternate { (HIDE, SHOW) } else { (SHOW, HIDE) };
    [away, data, back].concat()
}

/// The id that the program gives an image in the control data `head`.
fn image_id(head: &[u8]) -> Option<u32> {
    let id = std::str::from_utf8(kitty_key(head, b'i')?).ok()?.parse().ok()?;
    (id != 0).then_some(id)
}

/// The command that stores a transparent image of the size of `image` under its id.
fn transparent(image: &Image) -> Vec<u8> {
    let Image { width, height, .. } = image;
    let data = STANDARD.encode(zeros(image.size()));
    format!(
        "\x1b_Ga=t,q=2,i={},f=32,s={width},v={height},o=z;{data}\x1b\\",
        image.stored.id
    )
    .into_bytes()
}

/// `len` zero bytes in zlib, put together from blocks that are compressed once: a snapshot must not wait for it.
fn zeros(len: usize) -> Vec<u8> {
    static BLOCKS: LazyLock<[(usize, Vec<u8>); 5]> =
        LazyLock::new(|| [1 << 20, 1 << 16, 1 << 12, 1 << 8, 4].map(|len| (len, zero_block(len))));
    let mut out = b"\x78\x01".to_vec();
    let mut left = len;
    for (len, block) in BLOCKS.iter() {
        for _ in 0..left / len {
            out.extend_from_slice(block);
        }
        left %= len;
    }
    debug_assert_eq!(left, 0, "pixels of four bytes");
    // an empty last block, then the Adler-32 of zeros
    out.extend_from_slice(b"\x03\x00");
    let sum = (len % 65521) << 16 | 1;
    out.extend_from_slice(&u32::try_from(sum).unwrap_or_default().to_be_bytes());
    out
}

/// `len` zero bytes in deflate, which end at a byte and look back at nothing before them.
fn zero_block(len: usize) -> Vec<u8> {
    let mut deflate = Compress::new(Compression::fast(), false);
    // a match of 258 zeros takes two bytes at most
    let mut out = Vec::with_capacity(len / 64 + 64);
    let done = deflate.compress_vec(&vec![0; len], &mut out, FlushCompress::Full);
    debug_assert!(done.is_ok() && deflate.total_in() == len as u64 && out.len() < out.capacity());
    out
}

/// The command that places an image at the cursor as `origin` is placed, under its placement id when `named`.
fn place(origin: &KittyOrigin, named: bool) -> Vec<u8> {
    let KittyOrigin { placement, source, .. } = origin;
    let mut command = format!("\x1b_Ga=p,q=2,C=1,i={}", placement.image_id);
    if placement.is_virtual {
        command.push_str(",U=1");
    }
    let id = if named { placement.placement_id } else { 0 };
    for (key, value) in [
        ('p', id),
        ('c', placement.columns),
        ('r', placement.rows),
        ('x', source.x),
        ('y', source.y),
        ('w', source.width),
        ('h', source.height),
        ('X', placement.x_offset),
        ('Y', placement.y_offset),
    ] {
        if value != 0 {
            let _ = write!(command, ",{key}={value}");
        }
    }
    if placement.z != 0 {
        let _ = write!(command, ",z={}", placement.z);
    }
    command.push_str("\x1b\\");
    command.into_bytes()
}

#[cfg(test)]
mod tests {
    use std::io::Read as _;

    use super::*;

    #[test]
    fn a_transparent_image_of_each_size_is_stored() {
        for side in [1_u32, 100, 127, 128, 129, 150, 256, 511, 513, 1024, 1500] {
            let len = side as usize * side as usize * 4;
            let mut inflated = Vec::new();
            flate2::read::ZlibDecoder::new(&zeros(len)[..])
                .read_to_end(&mut inflated)
                .unwrap();
            assert!(
                inflated.len() == len && inflated.iter().all(|byte| *byte == 0),
                "{side}"
            );

            let mut terminal = Terminal::bounded(80, 24, KITTY_STORAGE_LIMIT).unwrap();
            let image = Image {
                stored: Stored { id: 5, generation: 0 },
                width: side,
                height: side,
                shown: true,
            };
            terminal.vt_write(&transparent(&image));
            let stored = terminal.kitty_graphics().unwrap().image(5).map(|image| image.width);
            assert_eq!(stored, Some(side));
        }
    }
}
