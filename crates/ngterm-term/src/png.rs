//! The PNG decoder libghostty-vt calls for Kitty graphics PNG transmissions (`f=100`), on the `png` crate.

use std::io::Cursor;

use ngterm_ghostty_vt::sys::PngOutput;
use png::{InterlaceInfo, Transformations};

/// The largest image decoded (pixels); the library also caps what it stores.
const MAX_PIXELS: u64 = 64 * 1024 * 1024;
/// The longest side the library stores; it looks only after the decode.
const MAX_SIDE: u32 = 10_000;

/// Decode `data` to 8-bit RGBA into `output`; false when it is not a PNG this decoder handles, or `output` has no room.
pub(crate) fn decode(data: &[u8], output: &mut PngOutput) -> bool {
    Png::open(data)
        .is_some_and(|png| output.start(png.width, png.height) && png.read(|rgba| output.push(rgba)).is_some())
}

/// A PNG whose header is read. Its pixels come row by row, so the work is what the data holds and not what its header
/// claims.
struct Png<'a> {
    reader: png::Reader<Cursor<&'a [u8]>>,
    width: u32,
    height: u32,
}

impl<'a> Png<'a> {
    fn open(data: &'a [u8]) -> Option<Self> {
        let mut decoder = png::Decoder::new(Cursor::new(data));
        // palette → RGB, 16-bit → 8-bit, sub-byte gray → 8-bit, tRNS → alpha
        decoder.set_transformations(Transformations::normalize_to_color8());
        // unused here, and a profile would be inflated before the size is known
        decoder.set_ignore_iccp_chunk(true);
        decoder.set_ignore_text_chunk(true);
        let reader = decoder.read_info().ok()?;
        let (width, height) = reader.info().size();
        let fits = width.max(height) <= MAX_SIDE && u64::from(width) * u64::from(height) <= MAX_PIXELS;
        fits.then_some(Self { reader, width, height })
    }

    /// Gives `push` the pixels, top to bottom, until it takes no more; `None` unless it took them all.
    fn read(mut self, mut push: impl FnMut(&[u8]) -> bool) -> Option<()> {
        let channels = self.reader.output_color_type().0.samples();
        let mut rgba = Vec::new();
        let mut push = |row: &[u8]| push(as_rgba(row, channels, &mut rgba));
        // zeroed by the system page by page, as rows come
        let mut row = vec![0; self.reader.output_line_size(self.width)?];
        if !self.reader.info().interlaced {
            while self.reader.read_row(&mut row).ok()?.is_some() {
                push(&row).then_some(())?;
            }
            return Some(());
        }
        let bits = u8::try_from(channels * 8).ok()?;
        let mut whole = vec![0; self.reader.output_buffer_size()?];
        while let Some(InterlaceInfo::Adam7(pass)) = self.reader.read_row(&mut row).ok()? {
            png::expand_interlaced_row(&mut whole, row.len(), &row, &pass, bits);
        }
        whole.chunks_exact(row.len()).all(push).then_some(())
    }
}

/// A row of pixels of `channels` bytes each as RGBA, in `rgba` unless it is that already.
fn as_rgba<'a>(row: &'a [u8], channels: usize, rgba: &'a mut Vec<u8>) -> &'a [u8] {
    if channels == 4 {
        return row;
    }
    rgba.clear();
    for pixel in row.chunks_exact(channels) {
        rgba.extend_from_slice(&match *pixel {
            [gray, alpha] => [gray, gray, gray, alpha],
            [r, g, b] => [r, g, b, 0xff],
            _ => [pixel[0], pixel[0], pixel[0], 0xff],
        });
    }
    rgba
}

#[cfg(test)]
mod tests {
    use png::ColorType;

    use super::*;

    fn decode(data: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
        let png = Png::open(data)?;
        let (width, height, mut pixels) = (png.width, png.height, Vec::new());
        png.read(|rgba| {
            pixels.extend_from_slice(rgba);
            true
        })?;
        Some((width, height, pixels))
    }

    fn encode(color: ColorType, width: u32, height: u32, pixels: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(color);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(pixels).unwrap();
        writer.finish().unwrap();
        out
    }

    #[test]
    fn every_color_type_comes_out_as_rgba() {
        let rgba = decode(&encode(ColorType::Rgba, 1, 1, &[1, 2, 3, 4])).unwrap();
        assert_eq!(rgba, (1, 1, vec![1, 2, 3, 4]));
        let rgb = decode(&encode(ColorType::Rgb, 2, 1, &[1, 2, 3, 4, 5, 6])).unwrap();
        assert_eq!(rgb.2, [1, 2, 3, 255, 4, 5, 6, 255]);
        let gray = decode(&encode(ColorType::Grayscale, 3, 1, &[7, 8, 9])).unwrap();
        assert_eq!(gray.2, [7, 7, 7, 255, 8, 8, 8, 255, 9, 9, 9, 255]);
        let gray_alpha = decode(&encode(ColorType::GrayscaleAlpha, 1, 2, &[7, 8, 9, 10])).unwrap();
        assert_eq!(gray_alpha, (1, 2, vec![7, 7, 7, 8, 9, 9, 9, 10]));
    }

    /// 3 x 3 gray pixels, `10 * row + column`, interlaced.
    #[rustfmt::skip]
    const INTERLACED: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00,
        0x00, 0x03, 0x00, 0x00, 0x00, 0x03, 0x08, 0x00, 0x00, 0x00, 0x01, 0x04, 0x44, 0xda, 0xf5, 0x00, 0x00, 0x00,
        0x17, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x60, 0x60, 0x60, 0x62, 0x10, 0x11, 0x63, 0x60, 0x64, 0x10,
        0x65, 0xe0, 0xe2, 0xe6, 0x01, 0x00, 0x02, 0x65, 0x00, 0x64, 0x64, 0x87, 0xe5, 0xed, 0x00, 0x00, 0x00, 0x00,
        0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];

    #[test]
    fn an_interlaced_image_comes_out_in_order() {
        let (width, height, rgba) = decode(INTERLACED).unwrap();
        assert_eq!((width, height), (3, 3));
        let gray: Vec<u8> = rgba.chunks(4).map(|pixel| pixel[0]).collect();
        assert_eq!(gray, [0, 1, 2, 10, 11, 12, 20, 21, 22]);
        assert!(decode(&INTERLACED[..INTERLACED.len() - 24]).is_none(), "cut short");
    }

    #[test]
    fn no_row_comes_after_one_that_does_not_fit() {
        let mut rows = 0;
        let png = encode(ColorType::Rgba, 1, 2, &[1; 8]);
        let read = Png::open(&png).unwrap().read(|_| {
            rows += 1;
            false
        });
        assert_eq!((read, rows), (None, 1));
    }

    #[test]
    fn an_image_cut_short_is_refused() {
        let pixels: Vec<u8> = (0..64 * 64 * 4_u32).map(|i| (i * i % 251) as u8).collect();
        let png = encode(ColorType::Rgba, 64, 64, &pixels);
        assert!(decode(&png).is_some());
        assert!(decode(&png[..png.len() / 2]).is_none());
    }

    #[test]
    fn a_color_profile_and_a_text_are_not_unpacked() {
        let mut info = png::Info::with_size(1, 1);
        info.icc_profile = Some(vec![0; 1000].into());
        let mut png = Vec::new();
        let mut encoder = png::Encoder::with_info(&mut png, info).unwrap();
        encoder.add_ztxt_chunk("Comment".into(), "text".into()).unwrap();
        encoder.write_header().unwrap().write_image_data(&[1]).unwrap();
        let opened = Png::open(&png).unwrap();
        let info = opened.reader.info();
        assert!(info.icc_profile.is_none() && info.compressed_latin1_text.is_empty());
        assert!(decode(&png).is_some());
    }

    #[test]
    fn a_side_longer_than_the_library_stores_is_refused_before_the_first_row() {
        let line = |width, height| {
            encode(
                ColorType::Grayscale,
                width,
                height,
                &[1; 10_001][..(width * height) as usize],
            )
        };
        assert!(Png::open(&line(1, 10_000)).is_some());
        assert!(Png::open(&line(1, 10_001)).is_none());
        assert!(Png::open(&line(10_001, 1)).is_none());
    }

    #[test]
    fn garbage_is_refused() {
        assert!(decode(b"not a png").is_none());
        assert!(decode(&[]).is_none());
    }
}
