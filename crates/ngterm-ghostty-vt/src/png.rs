//! The PNG decoder libghostty-vt calls for Kitty graphics PNG transmissions (`f=100`), on the `png` crate. It is here,
//! under every terminal of ngterm, so a session's server decodes the pictures that its viewers decode.

use std::io::Cursor;
use std::iter::StepBy;
use std::ops::Range;

use png::Transformations;

use crate::sys::PngOutput;

/// The largest image decoded (pixels); the library also caps what it stores.
const MAX_PIXELS: u64 = 64 * 1024 * 1024;
/// The longest side the library stores; it looks only after this decoder.
const MAX_SIDE: u32 = 10_000;

/// Decode `data` to 8-bit RGBA into `output`; false when it is not a PNG this decoder handles, or `output` has no room.
pub(crate) fn decode(data: &[u8], output: &mut PngOutput) -> bool {
    let Some(png) = Png::open(data) else {
        return false;
    };
    if png.width.max(png.height) > MAX_SIDE {
        return output.oversized(png.width, png.height);
    }
    png.start(output) && png.read(output).is_some()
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
        let fits = u64::from(width) * u64::from(height) <= MAX_PIXELS;
        fits.then_some(Self { reader, width, height })
    }

    /// Starts its image in `output`; whether that has room for it.
    fn start(&self, output: &mut PngOutput) -> bool {
        if self.reader.info().interlaced {
            output.start_interlaced(self.width, self.height)
        } else {
            output.start(self.width, self.height)
        }
    }

    /// Writes the pixels into the image that `output` started, until it takes no more; `None` unless it took them all.
    fn read(mut self, output: &mut PngOutput) -> Option<()> {
        let channels = self.reader.output_color_type().0.samples();
        let mut rgba = Vec::new();
        while let Some(row) = self.reader.next_interlaced_row().ok()? {
            output.push(as_rgba(row.data(), channels, &mut rgba)).then_some(())?;
        }
        Some(())
    }
}

/// The rows of an interlaced image in the order of its data, each as the indexes of its pixels in the image. They hold
/// every pixel once.
#[derive(Debug)]
pub(crate) struct Adam7 {
    width: usize,
    height: usize,
    pass: usize,
    line: usize,
}

impl Adam7 {
    /// For an image whose pixels `usize` can count.
    pub(crate) fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            pass: 0,
            line: 0,
        }
    }
}

impl Iterator for Adam7 {
    type Item = StepBy<Range<usize>>;

    fn next(&mut self) -> Option<Self::Item> {
        /// The first column and row of each pass, and the steps to the next ones.
        const PASSES: [(usize, usize, usize, usize); 7] = [
            (0, 0, 8, 8),
            (4, 0, 8, 8),
            (0, 4, 4, 8),
            (2, 0, 4, 4),
            (0, 2, 2, 4),
            (1, 0, 2, 2),
            (0, 1, 1, 2),
        ];
        loop {
            let &(left, top, across, down) = PASSES.get(self.pass)?;
            let row = top + self.line * down;
            if left < self.width && row < self.height {
                self.line += 1;
                let start = row * self.width;
                return Some((start + left..start + self.width).step_by(across));
            }
            self.pass += 1;
            self.line = 0;
        }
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
        let (width, height) = (png.width, png.height);
        let mut output = PngOutput::new(std::ptr::null());
        assert!(png.start(&mut output));
        png.read(&mut output)?;
        Some((width, height, output.pixels()?.to_vec()))
    }

    fn encode(color: ColorType, width: u32, height: u32, pixels: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(color);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_filter(png::Filter::NoFilter);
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

    /// `width` x `height` gray pixels, each its own index, interlaced as the PNG specification draws it.
    fn interlaced(width: u8, height: u8) -> Vec<u8> {
        const PASS_OF: [&[u8; 8]; 8] = [
            b"16462646",
            b"77777777",
            b"56565656",
            b"77777777",
            b"36463646",
            b"77777777",
            b"56565656",
            b"77777777",
        ];
        let mut rows = Vec::new();
        for pass in b'1'..=b'7' {
            for y in 0..height {
                let row = (0..width).filter(|x| PASS_OF[usize::from(y % 8)][usize::from(x % 8)] == pass);
                let row: Vec<u8> = row.map(|x| y * width + x).collect();
                if !row.is_empty() {
                    rows.push(0); // no filter
                    rows.extend(row);
                }
            }
        }
        // a row without a filter has the same bytes, and the encoder writes no passes
        let donor = encode(
            ColorType::Grayscale,
            u32::try_from(rows.len() - 1).unwrap(),
            1,
            &rows[1..],
        );
        let (idat, end) = (8 + 25 + 8, 4 + 12);
        let mut info = png::Info::with_size(width.into(), height.into());
        info.interlaced = true;
        let mut png = Vec::new();
        let mut writer = png::Encoder::with_info(&mut png, info).unwrap().write_header().unwrap();
        writer
            .write_chunk(png::chunk::IDAT, &donor[idat..donor.len() - end])
            .unwrap();
        drop(writer);
        png
    }

    #[test]
    fn each_pixel_of_an_interlaced_image_of_any_size_is_in_its_place() {
        for (width, height) in (1..=9).flat_map(|width| (1..=9).map(move |height| (width, height))) {
            let (_, _, rgba) = decode(&interlaced(width, height)).unwrap();
            let gray: Vec<u8> = rgba.chunks(4).map(|pixel| pixel[0]).collect();
            assert!(
                gray.iter().copied().eq(0..width * height),
                "{width} x {height}: {gray:?}"
            );
        }
    }

    #[test]
    fn no_row_comes_after_one_that_does_not_fit() {
        let png = encode(ColorType::Rgba, 1, 3, &[1; 12]);
        let mut output = PngOutput::new(std::ptr::null());
        assert!(output.start(1, 1));
        assert!(Png::open(&png).unwrap().read(&mut output).is_none());
        assert_eq!(output.pixels().unwrap(), [1; 4]);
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
    fn garbage_is_refused() {
        assert!(decode(b"not a png").is_none());
        assert!(decode(&[]).is_none());
    }
}
