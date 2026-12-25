//! Pictures as the clipboard of Windows has them: a BMP file without its first header.

use std::io::Cursor;

use egui::ColorImage;
use image::codecs::bmp::{BmpDecoder, BmpEncoder};
use image::{DynamicImage, ExtendedColorType, ImageDecoder};

/// The most memory that the pixels may take, in bytes. A few bytes from a server can claim
/// to be a picture of any size. Three screens in 4K fit.
const LARGEST: usize = 128 * 1024 * 1024;
/// The part of a BMP file that is not on the clipboard.
const FILE_HEADER: usize = 14;

/// Whatever shines through becomes white, because few programs over there know about it.
/// `None` if the picture is empty or too large.
pub fn encoded(picture: &ColorImage) -> Option<Vec<u8>> {
    let size = picture.pixels().len() * 3;
    if size == 0 || size > LARGEST {
        return None;
    }
    let mut colors = Vec::with_capacity(size);
    for pixel in picture.pixels() {
        let [red, green, blue, alpha] = pixel.to_array();
        colors.extend([red, green, blue].map(|color| color.saturating_add(u8::MAX - alpha)));
    }
    let [width, height] = picture.resolution().map(|side| side as u32);
    let mut file = Vec::new();
    BmpEncoder::new(&mut file).encode(&colors, width, height, ExtendedColorType::Rgb8).ok()?;
    file.drain(..FILE_HEADER);
    Some(file)
}

/// `None` if this is no picture, or one that is too large.
pub fn decoded(data: &[u8]) -> Option<ColorImage> {
    let decoder = BmpDecoder::new_without_file_header(Cursor::new(data)).ok()?;
    if decoder.total_bytes() == 0 || decoder.total_bytes() > LARGEST as u64 {
        return None;
    }
    let picture = DynamicImage::from_decoder(decoder).ok()?.into_rgba8();
    let size = [picture.width(), picture.height()].map(|side| side as usize);
    Some(ColorImage::from_rgba_unmultiplied(size, picture.as_raw()))
}

#[cfg(test)]
mod tests {
    use egui::Color32;

    use super::*;

    const RED: Color32 = Color32::from_rgb(255, 0, 0);
    const TEAL: Color32 = Color32::from_rgb(1, 128, 130);
    const PLAIN: u32 = 0;
    const MASKS: u32 = 3;

    /// One as other programs make it. Its rows come from the bottom up.
    fn dib(size: [i32; 2], bits: u16, compression: u32, rest: &[u8]) -> Vec<u8> {
        let mut data = 40_u32.to_le_bytes().to_vec();
        data.extend(size.iter().flat_map(|side| side.to_le_bytes()));
        data.extend(1_u16.to_le_bytes());
        data.extend(bits.to_le_bytes());
        data.extend(compression.to_le_bytes());
        data.extend([0; 20]);
        data.extend(rest);
        data
    }

    #[test]
    fn a_picture_gets_across() {
        // Rows of three pixels are filled up to four bytes.
        let picture = ColorImage::new([3, 2], vec![RED, TEAL, RED, TEAL, TEAL, Color32::BLACK]);
        let data = encoded(&picture).unwrap();
        assert_eq!(data[..4], 40_u32.to_le_bytes(), "nothing stands before the header");
        let last_row = [130, 128, 1, 130, 128, 1, 0, 0, 0, 0, 0, 0];
        assert_eq!(data[40..52], last_row, "blue comes first");
        assert_eq!(decoded(&data), Some(picture));
    }

    #[test]
    fn what_shines_through_becomes_white() {
        let half = Color32::from_rgba_unmultiplied(255, 0, 0, 128);
        let picture = ColorImage::new([2, 1], vec![Color32::TRANSPARENT, half]);
        let sent = decoded(&encoded(&picture).unwrap()).unwrap();
        assert_eq!(sent.pixels()[0], Color32::WHITE);
        let [red, green, blue, alpha] = sent.pixels()[1].to_array();
        assert_eq!((red, alpha), (255, 255));
        assert!(green.abs_diff(127) < 3 && blue == green, "{:?}", sent.pixels());
    }

    #[test]
    fn pictures_of_other_programs_can_be_read() {
        // The fourth byte means nothing, and most programs leave a zero there.
        let pixels = [130, 128, 1, 0, 0, 0, 255, 0];
        let expected = Some(ColorImage::new([1, 2], vec![RED, TEAL]));
        assert_eq!(decoded(&dib([1, 2], 32, PLAIN, &pixels)), expected);
        let from_the_top = [0, 0, 255, 0, 130, 128, 1, 0];
        assert_eq!(decoded(&dib([1, -2], 32, PLAIN, &from_the_top)), expected);
        // As the key for screenshots makes them.
        let masks = [0xFF_0000_u32, 0xFF00, 0xFF].map(u32::to_le_bytes).concat();
        let screenshot = [masks, pixels.to_vec()].concat();
        assert_eq!(decoded(&dib([1, 2], 32, MASKS, &screenshot)), expected);
    }

    #[test]
    fn a_server_can_claim_anything() {
        assert_eq!(decoded(&[]), None);
        assert_eq!(decoded(&[0xFF; 200]), None);
        assert_eq!(decoded(&dib([2, 2], 24, PLAIN, &[0; 9])), None, "the end is missing");
        for size in [[0, 0], [-1, 1], [60_000, 60_000], [i32::MAX, i32::MIN]] {
            assert_eq!(decoded(&dib(size, 24, PLAIN, &[0; 64])), None, "{size:?}");
        }
    }
}
