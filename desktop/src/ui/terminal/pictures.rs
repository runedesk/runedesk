//! The pictures that programs show between their text.

use std::collections::HashMap;

use egui::{Color32, Context, Painter, Rect, TextureHandle, vec2};

use super::Layout;
use crate::terminal::Slice;
use crate::ui::picture::Decoding;

/// The longest side in pixels. It is enough to fill a pane.
const SIDE: u32 = 2_048;
/// How many bytes of the graphics card the pictures of one terminal take at most.
const ROOM: usize = 256 * 1024 * 1024;

/// The pictures of one terminal that are ready to draw.
#[derive(Default)]
pub struct Textures {
    ready: HashMap<u64, Ready>,
    /// One at a time, so that many of them do not take all processors.
    decoding: Option<(u64, Decoding<()>)>,
    passes: u64,
}

struct Ready {
    /// Absent if there is nothing to draw, because the program sent something else.
    texture: Option<TextureHandle>,
    /// The last pass in which it was on the screen.
    seen: u64,
}

impl Textures {
    /// Gets ready what is on the screen now, and forgets what no longer is if it has to.
    pub fn keep_up(&mut self, ctx: &Context, slices: &[Slice]) {
        self.passes += 1;
        if let Some((number, decoding)) = &self.decoding
            && let Some(done) = decoding.done(ctx)
        {
            let ready = Ready { texture: done.ok(), seen: self.passes };
            self.ready.insert(*number, ready);
            self.decoding = None;
        }
        let mut next = None;
        for slice in slices {
            match self.ready.get_mut(&slice.picture.number) {
                Some(ready) => ready.seen = self.passes,
                None => next = next.or(Some(&slice.picture)),
            }
        }
        self.make_room();
        if let Some(picture) = next.filter(|_| self.decoding.is_none() && self.size() < ROOM) {
            let (number, picture) = (picture.number, picture.clone());
            let decode = move |side| picture.decode(side).ok_or(());
            self.decoding = Some((number, Decoding::start(ctx, SIDE, decode)));
        }
    }

    fn size(&self) -> usize {
        let textures = self.ready.values().filter_map(|ready| ready.texture.as_ref());
        textures.map(TextureHandle::byte_size).sum()
    }

    fn make_room(&mut self) {
        while self.size() > ROOM {
            let hidden = self.ready.iter().filter(|(_, ready)| ready.seen < self.passes);
            let Some((oldest, _)) = hidden.min_by_key(|(_, ready)| ready.seen) else { return };
            let oldest = *oldest;
            self.ready.remove(&oldest);
        }
    }

    pub fn draw(&self, painter: &Painter, layout: &Layout, slice: &Slice) {
        let ready = self.ready.get(&slice.picture.number);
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
