//! The PNG decoder libghostty-vt calls for Kitty graphics PNG transmissions (`f=100`), on the `png` crate.

use ngterm_ghostty_vt::sys::PngOutput;
use png::Transformations;

/// The largest image decoded (pixels); the library also caps what it stores.
const MAX_PIXELS: u64 = 64 * 1024 * 1024;

/// Decode `data` to 8-bit RGBA into `output`; false when it is not a PNG this decoder handles, or `output` has no room.
pub(crate) fn decode(data: &[u8], output: &mut PngOutput) -> bool {
    decode_into(data, |width, height| output.image(width, height)).is_some()
}

fn decode_into<'a>(data: &[u8], image: impl FnOnce(u32, u32) -> Option<&'a mut [u8]>) -> Option<()> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(data));
    // palette → RGB, 16-bit → 8-bit, sub-byte gray → 8-bit, tRNS → alpha
    decoder.set_transformations(Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let (width, height) = {
        let info = reader.info();
        (info.width, info.height)
    };
    if u64::from(width) * u64::from(height) > MAX_PIXELS {
        return None;
    }
    let channels = reader.output_color_type().0.samples();
    let rgba = image(width, height)?;
    // The decoded pixels go to the end of the buffer and spread from its start: each one is read before the write
    // reaches it, so no second buffer is necessary.
    let start = rgba.len().checked_sub(reader.output_buffer_size()?)?;
    let frame = reader.next_frame(rgba.get_mut(start..)?).ok()?;
    if frame.buffer_size() != rgba.len() - start || channels > 4 {
        return None;
    }
    if channels < 4 {
        for to in 0..rgba.len() / 4 {
            let mut pixel = [0; 4];
            let from = start + to * channels;
            pixel[..channels].copy_from_slice(&rgba[from..from + channels]);
            let [a, b, c, _] = pixel;
            let spread = match channels {
                1 => [a, a, a, 0xff],
                2 => [a, a, a, b],
                _ => [a, b, c, 0xff],
            };
            rgba[to * 4..to * 4 + 4].copy_from_slice(&spread);
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use png::ColorType;

    use super::*;

    fn decode(data: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
        let (mut size, mut rgba) = ((0, 0), Vec::new());
        decode_into(data, |width, height| {
            size = (width, height);
            rgba = vec![0; width as usize * height as usize * 4];
            Some(&mut rgba)
        })?;
        Some((size.0, size.1, rgba))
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

    #[test]
    fn an_image_with_no_room_is_not_decoded() {
        let png = encode(ColorType::Rgba, 1, 1, &[1, 2, 3, 4]);
        assert!(decode_into(&png, |_, _| None).is_none());
    }

    #[test]
    fn an_image_cut_short_is_refused() {
        let pixels: Vec<u8> = (0..64 * 64 * 4_u32).map(|i| (i * i % 251) as u8).collect();
        let png = encode(ColorType::Rgba, 64, 64, &pixels);
        assert!(decode(&png).is_some());
        assert!(decode(&png[..png.len() / 2]).is_none());
    }

    #[test]
    fn garbage_is_refused() {
        assert!(decode(b"not a png").is_none());
        assert!(decode(&[]).is_none());
    }
}
