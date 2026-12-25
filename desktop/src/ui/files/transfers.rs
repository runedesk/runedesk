//! Files on their way to a server or from it.

use std::path::Path;

use egui::{Align, Context, Label, Layout, RichText, ScrollArea, Ui, vec2};
use fastframe_ui::{Button, Progress, tokens};

use super::Remote;
use crate::files::{Answer, FileName, Order, RemotePath, Ticket, Transfer, Work, size};
use crate::runtime::Input;
use crate::ui::icons::Icon;
use crate::ui::{Action, Scene, inform, widgets};
use crate::workspace::Tab;

const ROW: f32 = 40.0;
/// How high the bar at the bottom of a row is.
const BAR: f32 = 3.0;
/// More of them scroll.
const MOST_ROWS: usize = 3;

#[derive(Default)]
pub struct Transfers(Vec<Running>);

/// What an answer means for everything around the transfers.
#[derive(Default)]
pub struct News {
    /// The folder on the server that is not what it was.
    pub changed: Option<RemotePath>,
    pub failure: Option<String>,
    /// What someone has to decide in the row of the transfer.
    pub question: Option<String>,
}

struct Running {
    ticket: Ticket,
    transfer: Transfer,
    /// What it is called on the server.
    name: String,
    done: u64,
    total: u64,
    stage: Stage,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Moving,
    /// There already is a file with that name, so someone has to decide. The
    /// question waits in its row: it comes whenever the server likes, and must
    /// not take the keys of someone who is typing.
    Asking,
    Stopping,
}

/// What someone does with a transfer.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Decision {
    Stop,
    Replace,
    /// Leaves the file on the server as it is.
    Keep,
}

impl Transfers {
    /// Returns what the connection has to do. There is nothing to do with a
    /// path that does not lead to a file.
    pub fn start(&mut self, ticket: Ticket, remote: Remote, local: &Path) -> Option<Order> {
        let local = local.to_owned();
        let (name, transfer) = match remote {
            Remote::UploadTo(folder) => {
                let name = FileName::new(local.file_name()?.as_encoded_bytes())?;
                let to = folder.join(&name);
                (name, Transfer::Upload { from: local, to, replace: false })
            }
            Remote::Download(from) => (from.name()?, Transfer::Download { from, to: local }),
        };
        let order = Order::Start(ticket, Work::Transfer(transfer.clone()));
        let name = name.to_string();
        let stage = Stage::Moving;
        self.0.push(Running { ticket, transfer, name, done: 0, total: 0, stage });
        Some(order)
    }

    /// Forgets all of them, and returns how many there were.
    pub fn drop_all(&mut self) -> usize {
        self.0.drain(..).count()
    }

    /// Takes in an answer.
    pub fn receive(&mut self, ctx: &Context, ticket: Ticket, answer: Answer) -> News {
        let Some(place) = self.0.iter().position(|running| running.ticket == ticket) else {
            return News::default();
        };
        let running = &mut self.0[place];
        match answer {
            Answer::Moved { done, total } => {
                (running.done, running.total) = (done, total);
                return News::default();
            }
            // Whoever has stopped it is not asked any more.
            Answer::Exists if running.stage != Stage::Stopping => {
                running.stage = Stage::Asking;
                let name = &running.name;
                let question = format!(
                    "{name} is already on the server. Open the files to say whether to replace it.",
                );
                return News { question: Some(question), ..News::default() };
            }
            _ => {}
        }
        let Running { name, transfer, .. } = self.0.remove(place);
        let (done, folder) = match transfer {
            Transfer::Upload { to, .. } => (format!("Uploaded {name}."), to.parent()),
            Transfer::Download { .. } => (format!("Downloaded {name}."), None),
        };
        match answer {
            Answer::Done => {
                inform(ctx, done);
                News { changed: folder, ..News::default() }
            }
            // It may have left something behind, or half of what was there.
            Answer::Failed(reason) => {
                News { changed: folder, failure: Some(reason), ..News::default() }
            }
            _ => News::default(),
        }
    }

    pub fn height(&self) -> f32 {
        self.0.len().min(MOST_ROWS) as f32 * ROW
    }

    pub fn show(&mut self, ui: &mut Ui, scene: &mut Scene, tab: &Tab) {
        if self.0.is_empty() {
            return;
        }
        let height = self.height();
        let mut decided = None;
        ScrollArea::vertical().id_salt("transfers").max_height(height).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            // A question is never scrolled out of sight.
            let (asking, others): (Vec<_>, Vec<_>) =
                self.0.iter().partition(|running| running.stage == Stage::Asking);
            for running in asking.into_iter().chain(others) {
                if let Some(decision) = running.show(ui) {
                    decided = Some((running.ticket, decision));
                }
            }
        });
        if let Some((ticket, decision)) = decided {
            self.decide(scene, tab, ticket, decision);
        }
    }

    fn decide(&mut self, scene: &mut Scene, tab: &Tab, ticket: Ticket, decision: Decision) {
        let Some(running) = self.0.iter_mut().find(|running| running.ticket == ticket) else {
            return;
        };
        let order = match decision {
            Decision::Keep => return self.0.retain(|running| running.ticket != ticket),
            Decision::Stop => {
                running.stage = Stage::Stopping;
                Order::Stop(ticket)
            }
            Decision::Replace => {
                running.stage = Stage::Moving;
                if let Transfer::Upload { replace, .. } = &mut running.transfer {
                    *replace = true;
                }
                Order::Start(ticket, Work::Transfer(running.transfer.clone()))
            }
        };
        scene.actions.push(Action::Send(tab.connection, Input::Files(order)));
    }
}

impl Running {
    fn show(&self, ui: &mut Ui) -> Option<Decision> {
        let area = vec2(ui.available_width(), ROW);
        ui.spacing_mut().item_spacing.y = 0.0;
        let add = |ui: &mut Ui| match &self.transfer {
            Transfer::Upload { to, .. } if self.stage == Stage::Asking => self.question(ui, to),
            _ => self.progress(ui),
        };
        ui.allocate_ui_with_layout(area, Layout::top_down(Align::Min), add).inner
    }

    /// Asks whether to replace a file on the server.
    fn question(&self, ui: &mut Ui, to: &RemotePath) -> Option<Decision> {
        let name = &self.name;
        let warning = "Replacing writes over it in place. If the upload does not finish, it is \
                       incomplete.";
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let keep = ui.add(Button::ghost("Cancel").small());
            let keep = widgets::named(keep, &format!("Keep {name}")).clicked();
            let replace = ui.add(Button::destructive("Replace").small()).on_hover_text(warning);
            let replace = widgets::named(replace, &format!("Replace {name}")).clicked();
            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let color = tokens(ui.ctx()).muted_foreground;
                let name = RichText::new(name).size(12.5);
                ui.add(Label::new(name).truncate()).on_hover_text(to.to_string());
                // A long name must not push this out of sight.
                let question = RichText::new("Already on the server").size(11.5).color(color);
                ui.add(Label::new(question).truncate());
            });
            match (replace, keep) {
                (true, _) => Some(Decision::Replace),
                (_, true) => Some(Decision::Keep),
                _ => None,
            }
        })
        .inner
    }

    fn progress(&self, ui: &mut Ui) -> Option<Decision> {
        let Self { name, done, total, .. } = self;
        let is_moving = self.stage == Stage::Moving;
        let what = match &self.transfer {
            _ if !is_moving => format!("Stopping {name}…"),
            Transfer::Download { .. } => format!("Downloading {name}"),
            Transfer::Upload { .. } => format!("Uploading {name}"),
        };
        let line = vec2(ui.available_width(), ROW - BAR);
        let stop = ui.allocate_ui_with_layout(line, Layout::right_to_left(Align::Center), |ui| {
            let stop = is_moving
                && widgets::icon_button(ui, Icon::Close, &format!("Stop {name}"), None).clicked();
            let color = tokens(ui.ctx()).muted_foreground;
            let far = match (done, total) {
                _ if !is_moving => String::new(),
                (0, 0) => "Starting…".to_owned(),
                // Not every server says how large a file is.
                (_, 0) => size(*done),
                _ => format!("{} of {}", size(*done), size(*total)),
            };
            ui.label(RichText::new(far).size(12.0).color(color));
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.add(Label::new(RichText::new(what.as_str()).size(12.5)).truncate());
            });
            stop
        });
        let percent = if *total == 0 { 0.0 } else { *done as f32 / *total as f32 * 100.0 };
        ui.add(Progress::new().value(percent).small().label(what));
        stop.inner.then_some(Decision::Stop)
    }
}
