//! The picture of a remote desktop, and the sizes it can have.

use std::sync::Arc;

use egui::{Color32, ColorImage, Pos2, Rect, Vec2};
use parking_lot::Mutex;

use crate::vault::Secret;

/// Something that was copied. It can be a password or a picture of one, so it never says
/// what it holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Clip {
    Text(Secret),
    Picture(Arc<ColorImage>),
}

/// The connection draws on it, and the window shows it.
pub type SharedScreen = Arc<Mutex<Screen>>;

/// A pane with a shorter side than this is not there to be looked at. Its window is
/// being minimized.
const SHORTEST: f32 = 50.0;
/// Servers accept no smaller and no larger sides.
const SIDES: std::ops::RangeInclusive<u16> = 200..=8192;

/// Pixels as the server counts them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScreenSize {
    pub width: u16,
    pub height: u16,
}

impl ScreenSize {
    /// The size of a desktop that fills this many pixels, or the nearest one
    /// that servers accept. `None` if there is nothing to fill.
    pub fn filling(pixels: Vec2) -> Option<Self> {
        if !(pixels.x >= SHORTEST && pixels.y >= SHORTEST) {
            return None;
        }
        // Conversions from floating point stop at the ends of the range.
        let side = |length: f32| (length as u16).clamp(*SIDES.start(), *SIDES.end());
        // Servers refuse an odd width.
        Some(Self { width: side(pixels.x) & !1, height: side(pixels.y) })
    }

    /// Reads a size such as `1920x1080`, the way profiles store it.
    pub fn parse(text: &str) -> Option<Self> {
        let (width, height) = text.split_once('x')?;
        let size = Self { width: width.parse().ok()?, height: height.parse().ok()? };
        let fits = SIDES.contains(&size.width) && SIDES.contains(&size.height);
        (fits && size.width.is_multiple_of(2)).then_some(size)
    }

    fn pixels(self) -> [usize; 2] {
        [self.width.into(), self.height.into()]
    }

    /// Whether no window can show it, or only a part.
    pub fn is_too_large(self) -> bool {
        self.width.max(self.height) > *SIDES.end()
    }

    /// Where a desktop of this size goes in `area`: in the middle, as large as
    /// possible, and never larger than its own pixels.
    pub fn place(self, area: Rect, pixels_per_point: f32) -> Rect {
        let own = Vec2::new(self.width.into(), self.height.into()) / pixels_per_point;
        let scale = (area.size() / own).min_elem().clamp(0.0, 1.0);
        let size = own * scale;
        // On whole pixels, or a desktop that fits exactly would still be blurred.
        let corner = (area.center() - size / 2.0).to_vec2() * pixels_per_point;
        Rect::from_min_size((corner.round() / pixels_per_point).to_pos2(), size)
    }

    /// The pixel under a point of the window, when the desktop is shown at
    /// `place`. A point beside it counts as the nearest pixel.
    pub fn pixel_at(self, point: Pos2, place: Rect) -> (u16, u16) {
        let part = (point - place.min) / place.size().max(Vec2::splat(f32::EPSILON));
        let pixel =
            |part: f32, length: u16| (part * f32::from(length)).min(f32::from(length) - 1.0);
        (pixel(part.x, self.width) as u16, pixel(part.y, self.height) as u16)
    }
}

/// How a desktop should look.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    pub size: ScreenSize,
    /// How large everything on it is drawn, in percent.
    pub scale: u32,
}

/// What people can choose, in percent. The server accepts nothing larger.
const SCALES: [u32; 9] = [100, 125, 150, 175, 200, 250, 300, 400, 500];

impl Layout {
    /// How large a desktop is drawn in a window with this scale: the same, so that
    /// text is as large as it is here, or `zoom` steps from there.
    pub fn scale(pixels_per_point: f32, zoom: i8) -> u32 {
        let step = Self::same_scale(pixels_per_point).saturating_add_signed(zoom.into());
        SCALES[step.min(SCALES.len() - 1)]
    }

    /// How far a desktop in such a window can be zoomed until nothing changes.
    pub fn zooms(pixels_per_point: f32) -> std::ops::RangeInclusive<i8> {
        let same = Self::same_scale(pixels_per_point) as i8;
        -same..=SCALES.len() as i8 - 1 - same
    }

    /// Where the scale of a window is among [`SCALES`], or the nearest one.
    fn same_scale(pixels_per_point: f32) -> usize {
        let distance = |scale: &u32| (*scale as f32 - pixels_per_point * 100.0).abs();
        let nearest = (0..SCALES.len())
            .min_by(|a, b| distance(&SCALES[*a]).total_cmp(&distance(&SCALES[*b])));
        nearest.unwrap_or(0)
    }
}

impl Default for Layout {
    /// For a desktop that starts although its pane was never drawn.
    fn default() -> Self {
        Self { size: ScreenSize { width: 1280, height: 800 }, scale: 100 }
    }
}

/// What the mouse looks like above the desktop.
#[derive(Clone, Default)]
pub enum Pointer {
    #[default]
    Default,
    Hidden,
    /// `tip` is the pixel that points.
    Picture {
        image: Arc<ColorImage>,
        tip: [u16; 2],
    },
}

/// A part of the picture. The last column and row belong to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    pub left: u16,
    pub top: u16,
    pub right: u16,
    pub bottom: u16,
}

impl Region {
    fn all_of(size: ScreenSize) -> Self {
        Self { left: 0, top: 0, right: size.width - 1, bottom: size.height - 1 }
    }

    fn is_in(self, size: ScreenSize) -> bool {
        self.left <= self.right
            && self.top <= self.bottom
            && self.right < size.width
            && self.bottom < size.height
    }

    fn with(self, other: Self) -> Self {
        Self {
            left: self.left.min(other.left),
            top: self.top.min(other.top),
            right: self.right.max(other.right),
            bottom: self.bottom.max(other.bottom),
        }
    }

    fn columns(self) -> std::ops::RangeInclusive<usize> {
        self.left.into()..=self.right.into()
    }

    fn rows(self) -> std::ops::RangeInclusive<usize> {
        self.top.into()..=self.bottom.into()
    }

    fn width(self) -> usize {
        usize::from(self.right - self.left) + 1
    }

    fn height(self) -> usize {
        usize::from(self.bottom - self.top) + 1
    }
}

/// What has to be done to show the newest picture.
pub enum Change {
    /// Its size is another one, or everything is new.
    All(ColorImage),
    /// These pixels go to that column and row.
    Part([usize; 2], ColorImage),
}

/// What a server has drawn so far.
#[derive(Default)]
pub struct Screen {
    /// `None` until the first picture, and again when the session is over.
    size: Option<ScreenSize>,
    pixels: Vec<Color32>,
    /// What nobody has seen yet.
    changed: Option<Region>,
    /// Whether the window has been told about a change it has not seen yet.
    announced: bool,
    pointer: Pointer,
    /// What the window has room for. `None` until it was measured.
    wanted: Option<Layout>,
    /// How large everything is drawn, on a server that cannot change it.
    fixed_scale: Option<u32>,
    /// What somebody copied over there and the window has not taken yet.
    copied: Option<Clip>,
}

/// An update that does not fit the desktop. Nothing of it was drawn.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("The server sent a picture that does not fit its own desktop.")]
pub struct DoesNotFit;

impl Screen {
    /// An empty one for a new attempt. It goes where `last` was, so its size is
    /// known.
    pub fn after(last: Option<&SharedScreen>) -> SharedScreen {
        let wanted = last.and_then(|last| last.lock().wanted());
        Arc::new(Mutex::new(Self { wanted, ..Self::default() }))
    }

    pub fn size(&self) -> Option<ScreenSize> {
        self.size
    }

    /// Draws a part of a desktop of this size. `pixels` holds its rows, each as
    /// `0x00RRGGBB`.
    pub fn draw(
        &mut self,
        size: ScreenSize,
        region: Region,
        pixels: &[u32],
    ) -> Result<(), DoesNotFit> {
        if size.is_too_large()
            || !region.is_in(size)
            || pixels.len() != region.width() * region.height()
        {
            return Err(DoesNotFit);
        }
        let [width, height] = size.pixels();
        if self.size != Some(size) {
            self.size = Some(size);
            self.pixels.clear();
            self.pixels.resize(width * height, Color32::BLACK);
            self.changed = Some(Region::all_of(size));
        }
        for (row, drawn) in region.rows().zip(pixels.chunks_exact(region.width())) {
            let place = &mut self.pixels[row * width..][region.columns()];
            for (pixel, drawn) in place.iter_mut().zip(drawn) {
                let [_, red, green, blue] = drawn.to_be_bytes();
                *pixel = Color32::from_rgb(red, green, blue);
            }
        }
        self.changed = Some(self.changed.map_or(region, |changed| changed.with(region)));
        Ok(())
    }

    /// Forgets the picture, so nobody takes it for a session that still runs.
    pub fn clear(&mut self) {
        *self = Self { wanted: self.wanted, ..Self::default() };
    }

    pub fn pointer(&self) -> &Pointer {
        &self.pointer
    }

    pub fn set_pointer(&mut self, pointer: Pointer) {
        self.pointer = pointer;
    }

    pub fn wanted(&self) -> Option<Layout> {
        self.wanted
    }

    /// Returns whether that is something new.
    pub fn want(&mut self, layout: Layout) -> bool {
        self.wanted.replace(layout) != Some(layout)
    }

    /// `None` as long as the scale follows the window.
    pub fn fixed_scale(&self) -> Option<u32> {
        self.fixed_scale
    }

    /// Notes that the server cannot change its desktop any more, and how large it
    /// draws everything.
    pub fn fix_scale(&mut self, scale: u32) {
        self.fixed_scale = Some(scale);
    }

    /// Notes that there is something new to show. Returns whether the window
    /// still has to be told.
    pub fn announce(&mut self) -> bool {
        !std::mem::replace(&mut self.announced, true)
    }

    /// Keeps what somebody copied last. Returns whether the window has to be
    /// told. A server that copies all the time gets no further than that.
    pub fn copy(&mut self, clip: Clip) -> bool {
        self.copied.replace(clip).is_none()
    }

    pub fn take_copied(&mut self) -> Option<Clip> {
        self.copied.take()
    }

    /// What is new since the last time.
    pub fn take_change(&mut self) -> Option<Change> {
        self.announced = false;
        let (size, region) = (self.size?, self.changed.take()?);
        let width = usize::from(size.width);
        if region == Region::all_of(size) {
            return Some(Change::All(ColorImage::new(size.pixels(), self.pixels.clone())));
        }
        let rows = region.rows().flat_map(|row| &self.pixels[row * width..][region.columns()]);
        let part = ColorImage::new([region.width(), region.height()], rows.copied().collect());
        Some(Change::Part([region.left.into(), region.top.into()], part))
    }

    /// Makes the next [`Self::take_change`] return everything, for a window that
    /// does not have the picture any more.
    pub fn show_again(&mut self) {
        self.announced = false;
        self.changed = self.size.map(Region::all_of);
    }
}

#[cfg(test)]
mod tests {
    use egui::{pos2, vec2};

    use super::*;

    const SMALL: ScreenSize = ScreenSize { width: 4, height: 3 };

    fn region(left: u16, top: u16, right: u16, bottom: u16) -> Region {
        Region { left, top, right, bottom }
    }

    /// The change as text, with one letter for each pixel.
    fn shown(change: Option<Change>) -> Option<([usize; 2], String)> {
        let (place, image) = match change? {
            Change::All(image) => ([0, 0], image),
            Change::Part(place, image) => (place, image),
        };
        let letter = |pixel: &Color32| match *pixel {
            Color32::BLACK => '.',
            Color32::RED => 'r',
            Color32::GREEN => 'g',
            Color32::BLUE => 'b',
            other => panic!("nobody drew {other:?}"),
        };
        let rows = image
            .pixels()
            .chunks(image.resolution()[0])
            .map(|row| row.iter().map(letter).collect());
        Some((place, rows.collect::<Vec<String>>().join(" ")))
    }

    #[test]
    fn regions_include_their_last_row_and_column() {
        let mut screen = Screen::default();
        assert!(shown(screen.take_change()).is_none());
        screen.draw(SMALL, region(1, 1, 2, 2), &[0xFF_0000, 0x00_FF00, 0x00_00FF, 0]).unwrap();
        assert_eq!(shown(screen.take_change()), Some(([0, 0], ".... .rg. .b..".into())));
        assert!(shown(screen.take_change()).is_none(), "everything was seen");
        // The corner that is furthest away.
        screen.draw(SMALL, region(3, 2, 3, 2), &[0xFF_0000]).unwrap();
        assert_eq!(shown(screen.take_change()), Some(([3, 2], "r".into())));
    }

    #[test]
    fn changes_add_up_in_order_until_someone_looks() {
        let mut screen = Screen::default();
        screen.draw(SMALL, region(0, 0, 3, 2), &[0; 12]).unwrap();
        screen.take_change();
        screen.draw(SMALL, region(1, 0, 1, 0), &[0xFF_0000]).unwrap();
        screen.draw(SMALL, region(2, 1, 2, 1), &[0x00_FF00]).unwrap();
        screen.draw(SMALL, region(1, 0, 1, 0), &[0x00_00FF]).unwrap();
        assert_eq!(shown(screen.take_change()), Some(([1, 0], "b. .g".into())));
        screen.show_again();
        assert_eq!(shown(screen.take_change()), Some(([0, 0], ".b.. ..g. ....".into())));
    }

    #[test]
    fn a_new_size_starts_with_an_empty_picture() {
        let mut screen = Screen::default();
        screen.draw(SMALL, region(0, 0, 3, 2), &[0xFF_0000; 12]).unwrap();
        screen.take_change();
        let larger = ScreenSize { width: 6, height: 2 };
        screen.draw(larger, region(5, 1, 5, 1), &[0x00_FF00]).unwrap();
        assert_eq!(screen.size(), Some(larger));
        assert_eq!(shown(screen.take_change()), Some(([0, 0], "...... .....g".into())));
        screen.clear();
        assert_eq!(screen.size(), None);
        assert!(shown(screen.take_change()).is_none());
        screen.show_again();
        assert!(shown(screen.take_change()).is_none());
    }

    #[test]
    fn what_does_not_fit_is_not_drawn() {
        let mut screen = Screen::default();
        screen.draw(SMALL, region(0, 0, 3, 2), &[0; 12]).unwrap();
        screen.take_change();
        let wrong: [(Region, &[u32]); 6] = [
            (region(0, 0, 4, 0), &[1; 5]),
            (region(0, 3, 0, 3), &[1]),
            (region(2, 0, 1, 0), &[]),
            (region(0, 2, 0, 1), &[]),
            (region(0, 0, 1, 1), &[1; 3]),
            (region(0, 0, 1, 1), &[1; 5]),
        ];
        for (region, pixels) in wrong {
            assert_eq!(screen.draw(SMALL, region, pixels), Err(DoesNotFit), "{region:?}");
        }
        assert!(shown(screen.take_change()).is_none());
    }

    #[test]
    fn the_window_is_told_once_until_it_looks() {
        let mut screen = Screen::default();
        assert!(screen.announce());
        assert!(!screen.announce());
        screen.take_change();
        assert!(screen.announce());
        // One that has no use for this picture may have some for the next.
        screen.show_again();
        assert!(screen.announce());
    }

    #[test]
    fn a_desktop_that_fills_the_window_has_a_size_that_servers_accept() {
        let filling = |width, height| {
            ScreenSize::filling(vec2(width, height)).map(|size| (size.width, size.height))
        };
        assert_eq!(filling(1280.0, 719.6), Some((1280, 719)));
        assert_eq!(filling(1281.0, 720.0), Some((1280, 720)), "an even width");
        assert_eq!(filling(199.0, 50.0), Some((200, 200)));
        assert_eq!(filling(20_000.0, 90_000.0), Some((8192, 8192)));
        for (width, height) in [(0.0, 700.0), (700.0, 49.0), (-5.0, 700.0), (f32::NAN, 700.0)] {
            assert_eq!(filling(width, height), None, "{width} x {height}");
        }
    }

    #[test]
    fn a_fixed_size_is_two_numbers() {
        assert_eq!(ScreenSize::parse("1920x1080"), Some(ScreenSize { width: 1920, height: 1080 }));
        for text in ["fit", "", "1920", "1920x", "x1080", "1921x1080", "100x100", "9000x9000"] {
            assert_eq!(ScreenSize::parse(text), None, "{text}");
        }
    }

    #[test]
    fn a_desktop_keeps_its_proportions_and_sits_in_the_middle() {
        let size = ScreenSize { width: 1600, height: 900 };
        let area = Rect::from_min_size(pos2(10.0, 40.0), vec2(800.0, 800.0));
        assert_eq!(
            size.place(area, 1.0),
            Rect::from_min_size(pos2(10.0, 215.0), vec2(800.0, 450.0))
        );
        // Larger would only be blurred.
        let large = Rect::from_min_size(pos2(0.0, 0.0), vec2(2000.0, 1000.0));
        assert_eq!(size.place(large, 1.0).size(), vec2(1600.0, 900.0));
        assert_eq!(size.place(large, 2.0).size(), vec2(800.0, 450.0), "at 200% scaling");
    }

    #[test]
    fn each_corner_of_the_window_is_a_corner_of_the_desktop() {
        let size = ScreenSize { width: 1366, height: 768 };
        for scale in [1.0, 1.25, 1.5, 2.0] {
            let area = Rect::from_min_size(pos2(7.0, 81.0), vec2(913.0, 611.0));
            let place = size.place(area, scale);
            let half = place.size() / vec2(1366.0, 768.0) / 2.0;
            let inside = place.shrink2(half);
            assert_eq!(size.pixel_at(inside.left_top(), place), (0, 0));
            assert_eq!(size.pixel_at(inside.right_top(), place), (1365, 0));
            assert_eq!(size.pixel_at(inside.left_bottom(), place), (0, 767));
            assert_eq!(size.pixel_at(inside.right_bottom(), place), (1365, 767));
            // Also where a drag leaves the desktop.
            assert_eq!(size.pixel_at(pos2(-500.0, -500.0), place), (0, 0));
            assert_eq!(size.pixel_at(pos2(5_000.0, 5_000.0), place), (1365, 767));
        }
    }
}
