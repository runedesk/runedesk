//! A picture on the computer of a session.

use egui::{Context, Image, Vec2, vec2};
use fastframe_ui::{Button, Dialog as Window};

use super::dialogs::Wish;
use crate::files::{Answer, Contents, Ticket};
use crate::picture;
use crate::ui::picture::Decoding;
use crate::ui::widgets;

/// The longest side in pixels. It is enough to fill a screen.
const SIDE: u32 = 4_096;
/// What the window needs for everything but the picture.
const AROUND: Vec2 = vec2(48.0, 190.0);
/// Buttons and messages need this, however small the picture is.
const NARROW: f32 = 420.0;

pub struct PictureForm {
    name: String,
    state: State,
}

enum State {
    /// The file is on its way.
    Opening(Ticket),
    Arrived(Contents),
    Decoding(Decoding<&'static str>),
    Shown(egui::TextureHandle),
    Failed(String),
}

impl PictureForm {
    pub fn opening(name: String, ticket: Ticket) -> Self {
        Self { name, state: State::Opening(ticket) }
    }

    pub fn new(name: String, file: Contents) -> Self {
        Self { name, state: State::Arrived(file) }
    }

    /// The work that has not been answered yet.
    pub fn waits_for(&self) -> Option<Ticket> {
        match self.state {
            State::Opening(ticket) => Some(ticket),
            _ => None,
        }
    }

    pub fn arrived(&mut self, answer: Answer) {
        self.state = match answer {
            Answer::Picture(file) => State::Arrived(file),
            Answer::Failed(reason) => State::Failed(reason),
            _ => return,
        };
    }

    pub fn show(&mut self, ctx: &Context) -> Wish {
        self.keep_up(ctx);
        let room = (ctx.content_rect().size() - AROUND - Vec2::splat(32.0)).max(Vec2::splat(80.0));
        let size = match &self.state {
            State::Shown(texture) => {
                let size = texture.resolution_vec2() / ctx.pixels_per_point();
                size * (room / size).min_elem().min(1.0)
            }
            _ => Vec2::ZERO,
        };
        let (mut open, mut close) = (true, false);
        let window = Window::new("picture")
            .title(self.name.as_str())
            .width((size.x + AROUND.x).max(NARROW.min(room.x + AROUND.x)))
            .footer(|ui| close = ui.add(Button::new("Close")).clicked());
        window.show(ctx, &mut open, |ui| match &self.state {
            State::Shown(texture) => {
                let picture = Image::new(texture).fit_to_exact_size(size);
                ui.vertical_centered(|ui| ui.add(picture.alt_text(self.name.as_str())));
            }
            State::Failed(reason) => _ = widgets::error(ui, reason.as_str()),
            _ => _ = widgets::note(ui, "Opening the picture…"),
        });
        if close || !open { Wish::Close } else { Wish::Stay }
    }

    fn keep_up(&mut self, ctx: &Context) {
        if let State::Arrived(Contents(file)) = &mut self.state {
            let file = std::mem::take(file);
            let decode = move |side| picture::decode(&file, side);
            self.state = State::Decoding(Decoding::start(ctx, SIDE, decode));
        }
        if let State::Decoding(decoding) = &self.state
            && let Some(done) = decoding.done(ctx)
        {
            self.state = match done {
                Ok(texture) => State::Shown(texture),
                Err(reason) => {
                    let reason = reason.unwrap_or("The picture could not be read.");
                    State::Failed(reason.to_owned())
                }
            };
        }
    }
}
