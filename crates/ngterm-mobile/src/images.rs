//! The images of a shown pane, as the app draws them: which ones and where ([`section`], a part of the frame buffer
//! that [`crate::rows`] lays out), and the pixels of one ([`pixels`]), which the app asks for once for each key.
//!
//! A frame never carries pixels. The app keeps what it uploaded under the image's key (id and generation: new pixels
//! under an old id are a new key) and lets go of each key that a frame no longer lists.

use std::collections::HashMap;

use ngterm_term::{
    ImageMemory, KittyFormat, KittyImage, KittyImageKey, KittyLayer, KittyPlacement, KittyView, PaneConfig,
};

use crate::rows::Writer;

/// What the images of one screen of a pane may take: as much as the session's server keeps for them, so the phone
/// holds each image that the machine holds, and a screenshot of a 4K display (32 MiB) fits. The oldest go first, and
/// one image over the limit is not shown.
pub const STORAGE_LIMIT: u64 = 64 * 1024 * 1024;

/// The most placements in a frame: more than a phone has cells. Those on top stay.
pub const MAX_PLACEMENTS: usize = 8 * 1024;
/// The most that the placements of a frame cover together, in areas of the whole grid: each one costs its pixels to
/// draw, also under the others. Those on top stay.
pub const MAX_COVERED_GRIDS: u64 = 8;
/// The most images a frame lists, those on the screen first.
pub const MAX_IMAGES: usize = MAX_PLACEMENTS;
/// The longest side of the pixels handed out: the smallest texture limit of the devices the apps run on.
pub const MAX_SIDE: u32 = 4096;
/// The most pixels handed out for one image (16 MiB of them): more than a phone's screen has.
pub const MAX_PIXELS: u64 = 4 * 1024 * 1024;

/// An image's pixels, ready to upload: 8-bit RGBA in this byte order, the color premultiplied by the alpha, rows top
/// to bottom with no padding (`width * height * 4` bytes). An image larger than a phone can use comes scaled down, so
/// `width` and `height` can be smaller than the size its frame lists; the frame's source rectangles are in that size.
#[derive(Clone, PartialEq, Eq, uniffi::Record)]
pub struct PaneImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl std::fmt::Debug for PaneImage {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "PaneImage({} x {})", self.width, self.height)
    }
}

/// Turns the images on in the terminal of a pane.
pub(crate) fn show(config: &mut PaneConfig) {
    config.kitty_image_limit = STORAGE_LIMIT;
    config.kitty_image_memory = ImageMemory::Bounded;
}

/// Writes the images and placements of `view`, on a grid of `grid` columns and rows.
pub(crate) fn section(out: &mut Writer, view: &KittyView, grid: (usize, usize)) {
    let stored: HashMap<KittyImageKey, &KittyImage> = view.images.iter().map(|image| (image.key, &**image)).collect();
    let mut drawn: Vec<&KittyPlacement> = view
        .placements
        .iter()
        .filter(|placement| stored.contains_key(&placement.image) && shows(placement))
        .collect();
    drawn.sort_by_key(|placement| (layer(placement.layer), placement.z, placement.image.id));
    let drawn = &drawn[drawn.len().saturating_sub(MAX_PLACEMENTS)..];
    let mut room = area(view.cell, grid).saturating_mul(MAX_COVERED_GRIDS);
    let over = drawn.iter().rposition(|placement| {
        let left = room.checked_sub(covered(placement, view.cell, grid));
        room = left.unwrap_or(0);
        left.is_none()
    });
    let drawn = &drawn[over.map_or(0, |last| last + 1)..];

    let mut listed: Vec<&KittyImage> = Vec::new();
    let mut indexes: HashMap<KittyImageKey, u32> = HashMap::new();
    let keys = drawn.iter().map(|placement| placement.image);
    for key in keys.chain(view.images.iter().map(|image| image.key)) {
        if listed.len() == MAX_IMAGES {
            break;
        }
        indexes.entry(key).or_insert_with(|| {
            listed.push(stored[&key]);
            count(listed.len() - 1)
        });
    }

    out.u32(view.cell.0);
    out.u32(view.cell.1);
    out.u32(count(listed.len()));
    for image in listed {
        out.u32(image.key.id);
        out.u64(image.key.generation);
        out.u32(image.width);
        out.u32(image.height);
    }
    out.u32(count(drawn.len()));
    for placement in drawn {
        let rect = placement.rect;
        out.u32(indexes[&placement.image]);
        out.u8(layer(placement.layer));
        out.i32(rect.column);
        out.i32(rect.row);
        for value in [
            placement.x_offset,
            placement.y_offset,
            rect.pixel_width,
            rect.pixel_height,
            rect.source.x,
            rect.source.y,
            rect.source.width,
            rect.source.height,
        ] {
            out.u32(value);
        }
    }
}

/// Whether a placement covers any pixel.
fn shows(placement: &KittyPlacement) -> bool {
    let rect = placement.rect;
    [
        rect.pixel_width,
        rect.pixel_height,
        rect.source.width,
        rect.source.height,
    ]
    .iter()
    .all(|&side| side > 0)
}

/// The pixels of a grid.
fn area(cell: (u32, u32), (columns, rows): (usize, usize)) -> u64 {
    (u64::from(cell.0) * columns as u64).saturating_mul(u64::from(cell.1) * rows as u64)
}

/// The pixels of the grid that a placement covers.
fn covered(placement: &KittyPlacement, cell: (u32, u32), (columns, rows): (usize, usize)) -> u64 {
    let along = |first: i32, offset: u32, size: u32, cell: u32, cells: usize| {
        let start = i128::from(first) * i128::from(cell) + i128::from(offset);
        let end = (start + i128::from(size)).min(i128::from(cell) * cells as i128);
        u64::try_from(end - start.max(0)).unwrap_or(0)
    };
    let rect = placement.rect;
    let across = along(rect.column, placement.x_offset, rect.pixel_width, cell.0, columns);
    across.saturating_mul(along(rect.row, placement.y_offset, rect.pixel_height, cell.1, rows))
}

fn layer(layer: KittyLayer) -> u8 {
    match layer {
        KittyLayer::BelowBackground => 0,
        KittyLayer::BelowText => 1,
        KittyLayer::AboveText => 2,
    }
}

fn count(value: usize) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

/// The size handed out for a `width` x `height` image: within [`MAX_SIDE`] and [`MAX_PIXELS`], its shape kept.
fn fitted(width: u32, height: u32) -> (u32, u32) {
    let (wide, high) = (u64::from(width), u64::from(height));
    // the smallest whole divisor that fits: each pixel handed out is then the average of a block of nearly equal
    // size, whose sides differ by one pixel at most
    let mut divisor = 1;
    while wide.div_ceil(divisor) > u64::from(MAX_SIDE)
        || high.div_ceil(divisor) > u64::from(MAX_SIDE)
        || wide.div_ceil(divisor) * high.div_ceil(divisor) > MAX_PIXELS
    {
        divisor += 1;
    }
    let side = |value: u64| u32::try_from(value.div_ceil(divisor)).unwrap_or(MAX_SIDE);
    (side(wide), side(high))
}

/// The pixels of `image` as the app uploads them; `None` for an image whose bytes do not match its size.
pub(crate) fn pixels(image: &KittyImage) -> Option<PaneImage> {
    let (width, height) = (image.width as usize, image.height as usize);
    let channels = channels(image.format);
    let row_bytes = width.checked_mul(channels).filter(|&bytes| bytes > 0)?;
    if height == 0 || row_bytes.checked_mul(height)? != image.pixels.len() {
        return None;
    }
    let (to_width, to_height) = fitted(image.width, image.height);
    let mut pixels = Vec::with_capacity(to_width as usize * to_height as usize * 4);
    if (to_width, to_height) == (image.width, image.height) {
        for pixel in image.pixels.chunks_exact(channels) {
            pixels.extend_from_slice(&premultiplied(image.format, pixel));
        }
    } else {
        let mut sums = vec![[0_u64; 4]; to_width as usize];
        for row in 0..to_height as usize {
            let rows = span(row, height, to_height as usize);
            sums.fill([0; 4]);
            for source in image.pixels[rows.start * row_bytes..rows.end * row_bytes].chunks_exact(row_bytes) {
                add_row(&mut sums, source, image.format);
            }
            for (column, sum) in sums.iter().enumerate() {
                let area = (rows.len() * span(column, width, to_width as usize).len()) as u64;
                pixels.extend(sum.map(|sum| u8::try_from((sum + area / 2) / area).unwrap_or(u8::MAX)));
            }
        }
    }
    Some(PaneImage {
        width: to_width,
        height: to_height,
        pixels,
    })
}

/// Adds one row of pixels to the sums of the pixels handed out that it is a part of.
fn add_row(sums: &mut [[u64; 4]], row: &[u8], format: KittyFormat) {
    let channels = channels(format);
    let (width, to_width) = (row.len() / channels, sums.len());
    for (column, sum) in sums.iter_mut().enumerate() {
        let columns = span(column, width, to_width);
        for pixel in row[columns.start * channels..columns.end * channels].chunks_exact(channels) {
            let pixel = premultiplied(format, pixel);
            for (sum, value) in sum.iter_mut().zip(pixel) {
                *sum += u64::from(value);
            }
        }
    }
}

/// The pixels of a side of `from` that pixel `index` of a side of `to` averages: never none, as `to` is not longer.
fn span(index: usize, from: usize, to: usize) -> std::ops::Range<usize> {
    index * from / to..(index + 1) * from / to
}

fn channels(format: KittyFormat) -> usize {
    match format {
        KittyFormat::Gray => 1,
        KittyFormat::GrayAlpha => 2,
        KittyFormat::Rgb => 3,
        KittyFormat::Rgba => 4,
    }
}

fn premultiplied(format: KittyFormat, pixel: &[u8]) -> [u8; 4] {
    let [r, g, b, alpha] = match (format, pixel) {
        (KittyFormat::Rgba, &[r, g, b, a]) => [r, g, b, a],
        (KittyFormat::GrayAlpha, &[gray, a]) => [gray, gray, gray, a],
        (KittyFormat::Rgb, &[r, g, b]) => return [r, g, b, u8::MAX],
        (_, pixel) => {
            let gray = pixel.first().copied().unwrap_or(0);
            return [gray, gray, gray, u8::MAX];
        }
    };
    let scaled = |value: u8| {
        let product = u16::from(value) * u16::from(alpha);
        u8::try_from((product + 127) / 255).unwrap_or(u8::MAX)
    };
    [scaled(r), scaled(g), scaled(b), alpha]
}

#[cfg(test)]
mod tests;
