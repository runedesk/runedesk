//! Pictures from files and from programs in a terminal. Most of them come from a server, and
//! a few bytes can claim to be a picture of any size, so that is looked at first.

use std::io::Cursor;

use egui::ColorImage;
use image::imageops::FilterType;
use image::{DynamicImage, ImageDecoder, ImageReader, Limits};

/// The most memory that the pixels of one may take, in bytes. The largest photos of a phone
/// fit, which have 48 million of them.
pub const LARGEST: u64 = 192 * 1024 * 1024;
const TOO_LARGE: &str = "The picture has too many pixels to show it here.";
const UNKNOWN: &str = "This is not a picture that RuneDesk can show.";

/// Whether this is what the name of a picture looks like.
pub fn is_name_of_one(name: &str) -> bool {
    const ENDS: [&str; 6] = ["png", "jpg", "jpeg", "gif", "webp", "bmp"];
    let name = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let is_known = |end: &str| ENDS.iter().any(|known| end.eq_ignore_ascii_case(known));
    name.rsplit_once('.').is_some_and(|(before, end)| !before.is_empty() && is_known(end))
}

/// What is in the file of a picture, no wider or higher than `side`. An animation stands
/// still.
pub fn decode(file: &[u8], side: u32) -> Result<ColorImage, &'static str> {
    let mut reader =
        ImageReader::new(Cursor::new(file)).with_guessed_format().map_err(|_| UNKNOWN)?;
    let mut limits = Limits::default();
    limits.max_alloc = Some(LARGEST);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(|_| UNKNOWN)?;
    if decoder.total_bytes() > LARGEST {
        return Err(TOO_LARGE);
    }
    // Phones save photos the way they were held, and note how to turn them.
    let orientation = decoder.orientation();
    let mut picture = DynamicImage::from_decoder(decoder).map_err(|_| UNKNOWN)?;
    if let Ok(orientation) = orientation {
        picture.apply_orientation(orientation);
    }
    fit(picture, side).ok_or(UNKNOWN)
}

/// Makes a picture smaller if it has to be. `None` if there is nothing in it.
pub fn fit(picture: DynamicImage, side: u32) -> Option<ColorImage> {
    let (width, height) = (picture.width(), picture.height());
    if width == 0 || height == 0 {
        return None;
    }
    let longest = width.max(height);
    // It gets as low as it should be first, and has 16 bytes for each pixel until it is as
    // narrow, too. That can be far more than the picture itself takes, if that is wide.
    let low = (u64::from(height) * u64::from(side) / u64::from(longest)).max(1);
    let picture = if longest <= side {
        picture
    } else if u64::from(width) * low * 16 <= LARGEST {
        picture.resize(side, side, FilterType::Triangle)
    } else {
        // Not as smooth, but this needs nothing beside the result.
        picture.thumbnail(side, side)
    };
    let picture = picture.into_rgba8();
    let size = [picture.width(), picture.height()].map(|side| side as usize);
    Some(ColorImage::from_rgba_unmultiplied(size, picture.as_raw()))
}

#[cfg(test)]
mod tests {
    use egui::Color32;
    use image::{ImageFormat, RgbaImage};

    use super::*;

    fn file(size: [u32; 2], format: ImageFormat) -> Vec<u8> {
        let picture = RgbaImage::from_pixel(size[0], size[1], image::Rgba([200, 30, 30, 255]));
        let mut file = Cursor::new(Vec::new());
        DynamicImage::from(picture).into_rgb8().write_to(&mut file, format).unwrap();
        file.into_inner()
    }

    #[test]
    fn every_kind_that_is_offered_can_be_read() {
        use ImageFormat::{Bmp, Gif, Jpeg, Png, WebP};
        for format in [Png, Jpeg, Gif, WebP, Bmp] {
            let picture = decode(&file([6, 4], format), 100).unwrap();
            assert_eq!(picture.resolution(), [6, 4], "{format:?}");
            let [red, green, ..] = picture.pixels()[0].to_array();
            assert!(red > 180 && green < 60, "{format:?}: {:?}", picture.pixels()[0]);
            assert!(format.extensions_str().iter().any(|end| is_name_of_one(&format!("a.{end}"))));
        }
    }

    #[test]
    fn a_large_picture_keeps_its_shape_when_it_shrinks() {
        let picture = decode(&file([400, 100], ImageFormat::Png), 200).unwrap();
        assert_eq!(picture.resolution(), [200, 50]);
        assert_ne!(picture.pixels()[0], Color32::BLACK);
    }

    #[test]
    fn a_picture_that_would_need_much_memory_to_shrink_looks_the_same() {
        // Half of it is red, and half of it is blue.
        let half = |x: u32, width: u32| {
            image::Rgb(if x < width / 2 { [200, 30, 30] } else { [30, 30, 200] })
        };
        for (size, side, small) in [
            ([20_000_000, 1], 100, [100, 1]),
            ([6_000, 4_000], 3_000, [3_000, 2_000]),
            ([5_000, 4_000], 4_999, [4_999, 3_999]),
        ] {
            let [width, height] = size;
            let picture = image::RgbImage::from_fn(width, height, |x, _| half(x, width));
            let picture = fit(picture.into(), side).unwrap();
            assert_eq!(picture.resolution(), small, "{size:?}");
            let row = &picture.pixels()[picture.pixels().len() - small[0]..];
            assert_eq!(row[0], Color32::from_rgb(200, 30, 30), "{size:?}");
            assert_eq!(row[small[0] - 1], Color32::from_rgb(30, 30, 200), "{size:?}");
        }
    }

    #[test]
    fn what_is_no_picture_or_claims_to_be_huge_is_refused() {
        let mut huge = file([1, 1], ImageFormat::Bmp);
        // Its width and height.
        huge[18..22].copy_from_slice(&60_000_u32.to_le_bytes());
        huge[22..26].copy_from_slice(&60_000_u32.to_le_bytes());
        assert!(decode(&huge, 100).is_err());
        let whole = file([50, 50], ImageFormat::Png);
        for bad in [&b""[..], b"hello", b"\x89PNG\r\n\x1a\n", &whole[..whole.len() / 2]] {
            assert!(decode(bad, 100).is_err());
        }
    }

    #[test]
    fn only_names_of_pictures_look_like_one() {
        for name in ["a.png", "/srv/B.JPG", r"C:\x\y.webp", "~/a b.jpeg"] {
            assert!(is_name_of_one(name), "{name}");
        }
        for name in ["png", ".png", "a.png/", "a.svg", "a.png.txt", ""] {
            assert!(!is_name_of_one(name), "{name}");
        }
    }
}
