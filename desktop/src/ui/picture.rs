//! Gets pictures ready to draw. That can take a second for a large one, so the window does
//! not wait for it.

use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;

use egui::{ColorImage, Context, TextureHandle, TextureOptions};

/// A picture that is on its way from its file to the graphics card.
pub struct Decoding<E>(Receiver<Result<ColorImage, E>>);

impl<E: Send + 'static> Decoding<E> {
    /// `decode` gets the longest side that the picture may have, at most `side`.
    pub fn start(
        ctx: &Context,
        side: u32,
        decode: impl FnOnce(u32) -> Result<ColorImage, E> + Send + 'static,
    ) -> Self {
        let (sender, receiver) = mpsc::channel();
        let side = ctx.input(|input| input.max_texture_side).min(side as usize) as u32;
        let (window, ctx) = (ctx.viewport_id(), ctx.clone());
        thread::spawn(move || {
            // Nobody may want it any more.
            let _ = sender.send(decode(side));
            ctx.request_repaint_of(window);
        });
        Self(receiver)
    }

    /// `None` as long as it takes. `Err(None)` if the decoder itself broke.
    pub fn done(&self, ctx: &Context) -> Option<Result<TextureHandle, Option<E>>> {
        let decoded = match self.0.try_recv() {
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err(None),
            Ok(decoded) => decoded.map_err(Some),
        };
        let load = |picture| ctx.load_texture("picture", picture, TextureOptions::LINEAR);
        Some(decoded.map(load))
    }
}
