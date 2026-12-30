//! The pictures that programs show between their text.

use std::collections::HashMap;
use std::sync::Arc;

use egui::{Color32, Context, Painter, Rect, TextureHandle, vec2};

use super::Layout;
use crate::terminal::{Picture, Slice};
use crate::ui::picture::Decoding;

/// The longest side in pixels. It is enough to fill a pane.
const SIDE: u32 = 2_048;
/// How many bytes of the graphics card the pictures of one terminal take at most.
const ROOM: usize = 256 * 1024 * 1024;
/// How many of them there are at most. A tiny one takes far more than its pixels.
const MOST: usize = 512;

/// The pictures of one terminal that are ready to draw.
#[derive(Default)]
pub struct Textures {
    /// The newest one of each series. It stays on the screen until the next one is ready.
    ready: HashMap<u64, Ready>,
    /// One at a time, so that many of them do not take all processors.
    decoding: Option<(Arc<Picture>, Decoding<()>)>,
    passes: u64,
}

struct Ready {
    /// Which picture of the series it is.
    number: u64,
    /// Absent if there is nothing to draw, because the program sent something else.
    texture: Option<TextureHandle>,
    /// The last pass in which it was on the screen.
    seen: u64,
}

impl Textures {
    /// Gets ready what is on the screen now, and forgets what no longer is if it has to.
    pub fn keep_up(&mut self, ctx: &Context, slices: &[Slice]) {
        self.passes += 1;
        if let Some((picture, decoding)) = &self.decoding
            && let Some(done) = decoding.done(ctx)
        {
            let ready = Ready { number: picture.number, texture: done.ok(), seen: self.passes };
            self.ready.insert(picture.series, ready);
            self.decoding = None;
        }
        let (mut missing, mut outdated) = (None, None);
        for Slice { picture, .. } in slices {
            match self.ready.get_mut(&picture.series) {
                Some(ready) => {
                    ready.seen = self.passes;
                    if ready.number != picture.number {
                        outdated = outdated.or(Some(picture));
                    }
                }
                None => missing = missing.or(Some(picture)),
            }
        }
        self.make_room();
        if self.decoding.is_some() {
            return;
        }
        // One that changes all the time does not keep the others waiting.
        if let Some(picture) = missing.filter(|_| self.size() < ROOM).or(outdated) {
            let to_decode = picture.clone();
            let decode = move |side| to_decode.decode(side).ok_or(());
            self.decoding = Some((picture.clone(), Decoding::start(ctx, SIDE, decode)));
        }
    }

    fn size(&self) -> usize {
        let textures = self.ready.values().filter_map(|ready| ready.texture.as_ref());
        textures.map(TextureHandle::byte_size).sum()
    }

    /// Leaves room for one more, unless everything is on the screen.
    fn make_room(&mut self) {
        while self.size() >= ROOM || self.ready.len() >= MOST {
            let hidden = self.ready.iter().filter(|(_, ready)| ready.seen < self.passes);
            let Some((oldest, _)) = hidden.min_by_key(|(_, ready)| ready.seen) else { return };
            let oldest = *oldest;
            self.ready.remove(&oldest);
        }
    }

    pub fn draw(&self, painter: &Painter, layout: &Layout, slice: &Slice) {
        let ready = self.ready.get(&slice.picture.series);
        let Some(texture) = ready.and_then(|ready| ready.texture.as_ref()) else { return };
        let cell = layout.metrics.cell;
        let start = layout.cell(slice.column, slice.line);
        let cells = Rect::from_min_size(start, vec2(slice.columns as f32, 1.0) * cell);
        let [column, row] = slice.from.map(f32::from);
        let origin = start - vec2(column, row) * cell;
        let whole = Rect::from_min_max(
            origin + slice.area.min.to_vec2() * cell,
            origin + slice.area.max.to_vec2() * cell,
        );
        let shown = whole.intersect(cells);
        if !shown.is_positive() {
            return;
        }
        let part = |at: egui::Pos2| slice.part.lerp_inside((at - whole.min) / whole.size());
        let part = Rect::from_min_max(part(shown.min), part(shown.max));
        painter.image(texture.id(), shown, part, Color32::WHITE);
    }
}

#[cfg(test)]
mod tests {
    use egui::{ColorImage, TextureOptions};

    use super::*;
    use crate::terminal::{GridSize, Terminal};

    #[test]
    fn hidden_pictures_make_room_as_soon_as_all_of_it_is_taken() {
        let ctx = Context::default();
        let side = SIDE as usize;
        let largest = ColorImage::filled([side, side], Color32::RED);
        let texture = ctx.load_texture("largest", largest, TextureOptions::LINEAR);
        let mut textures = Textures::default();
        for number in 0..(ROOM / texture.byte_size()) as u64 {
            let ready = Ready { number, texture: Some(texture.clone()), seen: number };
            textures.ready.insert(1_000 + number, ready);
        }
        assert_eq!(textures.size(), ROOM);
        textures.passes = 100;
        let mut terminal = Terminal::new(GridSize::DEFAULT);
        // One red pixel.
        terminal.feed(b"\x1b_Ga=T,f=24,s=1,v=1,c=2,r=1;/wAA\x1b\\");
        textures.keep_up(&ctx, &terminal.screen().pictures);
        assert!(textures.decoding.is_some(), "the new one never gets its turn");
        assert!(!textures.ready.contains_key(&1_000), "the oldest one goes");
        assert!(textures.ready.contains_key(&1_001));
    }

    #[test]
    fn many_tiny_pictures_make_room_too() {
        let mut textures = Textures { passes: 10_000, ..Textures::default() };
        for number in 0..2_000 {
            textures.ready.insert(number, Ready { number, texture: None, seen: number });
        }
        textures.keep_up(&Context::default(), &[]);
        assert!(textures.ready.len() < MOST);
        assert!(textures.ready.contains_key(&1_999), "the newest ones stay");
    }
}
