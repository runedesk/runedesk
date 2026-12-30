//! What is asked before something changes on the server.

use egui::{Context, Id, Key, Modifiers, RichText, Ui};
use fastframe_ui::{AlertDialog, AlertDialogAction, Button, Dialog as Window, Input};

use super::picture::PictureForm;
use super::text::TextForm;
use crate::files::{FileName, Kind, RemotePath, Ticket, Work};
use crate::ui::widgets::{self, field};
use crate::workspace::TabId;

pub enum Dialog {
    Name(NameForm),
    Delete {
        path: RemotePath,
        /// What it was when someone looked at it.
        kind: Kind,
    },
    Text(TextForm),
    Picture(PictureForm),
}

/// What a dialog leads to.
pub enum Wish {
    Stay,
    Close,
    /// Changes something, and then selects what has this name.
    Change(Work, Option<FileName>),
}

/// Names a new folder, or gives something another name.
pub struct NameForm {
    folder: RemotePath,
    /// What gets the name. `None` is a new folder.
    of: Option<RemotePath>,
    text: String,
    problem: Option<String>,
    /// The work that has to answer before this closes.
    waiting: Option<Ticket>,
    /// The field, once it was given the keyboard.
    field: Option<Id>,
}

impl Dialog {
    pub fn new_folder(folder: RemotePath) -> Self {
        Self::Name(NameForm::new(folder, None))
    }

    pub fn rename(path: RemotePath) -> Self {
        let folder = path.parent().unwrap_or_else(|| path.clone());
        Self::Name(NameForm::new(folder, Some(path)))
    }

    pub fn is_waiting_for(&self, ticket: Ticket) -> bool {
        match self {
            Self::Name(form) => form.waiting == Some(ticket),
            Self::Text(text) => text.is_waiting_for(ticket),
            Self::Delete { .. } | Self::Picture(_) => false,
        }
    }

    /// Stays open until the work is done, if someone may have to correct it.
    pub fn wait_for(self, ticket: Ticket) -> Option<Self> {
        match self {
            Self::Name(form) => Some(Self::Name(NameForm { waiting: Some(ticket), ..form })),
            Self::Text(mut text) => {
                text.wait_for(ticket);
                Some(Self::Text(text))
            }
            Self::Delete { .. } | Self::Picture(_) => None,
        }
    }

    /// The work it waited for did not work.
    pub fn failed(&mut self, reason: String) {
        match self {
            Self::Name(form) => form.failed(reason),
            Self::Text(text) => text.failed(reason),
            Self::Delete { .. } | Self::Picture(_) => {}
        }
    }

    pub fn moved(&mut self) {
        match self {
            Self::Text(text) => text.take_keyboard(),
            Self::Name(form) => form.field = None,
            Self::Delete { .. } | Self::Picture(_) => {}
        }
    }

    pub fn show(&mut self, ctx: &Context, tab: TabId) -> Wish {
        match self {
            Self::Name(form) => form.show(ctx, tab),
            Self::Delete { path, kind } => confirm_delete(ctx, path, *kind),
            Self::Text(text) => text.show(ctx, tab),
            Self::Picture(picture) => picture.show(ctx),
        }
    }
}

impl NameForm {
    fn new(folder: RemotePath, of: Option<RemotePath>) -> Self {
        // Nobody should edit what only stands for a part of the name.
        let name = of.as_ref().and_then(RemotePath::name).filter(FileName::is_shown_exactly);
        let text = name.map(|name| name.to_string()).unwrap_or_default();
        Self { folder, of, text, problem: None, waiting: None, field: None }
    }

    fn failed(&mut self, reason: String) {
        self.problem = Some(reason);
        // While it waited, the field could not have the keyboard.
        (self.waiting, self.field) = (None, None);
    }

    fn show(&mut self, ctx: &Context, tab: TabId) -> Wish {
        let (title, save) = match self.of.as_ref().and_then(RemotePath::name) {
            Some(name) => (format!("Rename {name}"), "Rename"),
            None => (format!("New folder in {}", self.folder), "Create folder"),
        };
        let mut open = true;
        let (mut go, mut cancel) = (false, false);
        let waiting = self.waiting.is_some();
        let buttons = |ui: &mut Ui| {
            // The footer runs from right to left.
            go = ui.add(Button::primary(save).loading(waiting)).clicked();
            cancel = ui.add(Button::new("Cancel")).clicked();
        };
        let window = Window::new("file-name").title(title).width(420.0).footer(buttons);
        let mut entered = false;
        window.show(ctx, &mut open, |ui| {
            widgets::ignore_held_keys(ui);
            if waiting {
                ui.disable();
            }
            let old = self.of.as_ref().and_then(RemotePath::name);
            if old.is_some_and(|old| !old.is_shown_exactly()) {
                widgets::note(
                    ui,
                    "Parts of the old name cannot be shown as they are. Type all of the new one.",
                );
            }
            entered = self.field.is_some_and(|field| ui.memory(|memory| memory.has_focus(field)))
                && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Enter));
            let name = field(ui, "Name", self.problem.as_deref(), |ui| {
                Input::new(&mut self.text)
                    .id(Id::unique("file-name").with(tab))
                    .accessibility_label("Name")
                    .select_all(self.field.is_none() && self.problem.is_none())
                    .show(ui)
                    .response
            });
            if self.field.is_none() {
                name.request_focus();
                self.field = widgets::is_on_top(ui).then_some(name.id);
            }
            if name.changed() {
                self.problem = None;
            }
        });
        if cancel || !open {
            return Wish::Close;
        }
        if waiting || !(go || entered) {
            return Wish::Stay;
        }
        self.save()
    }

    fn save(&mut self) -> Wish {
        // What is on the screen can stand for bytes that it cannot show.
        let before = self.of.as_ref().and_then(RemotePath::name);
        if before.is_some_and(|before| before.to_string() == self.text) {
            return Wish::Close;
        }
        let name = match FileName::typed(&self.text) {
            Ok(name) => name,
            Err(problem) => {
                self.problem = Some(problem.to_owned());
                return Wish::Stay;
            }
        };
        let to = self.folder.join(&name);
        let work = match self.of.clone() {
            Some(from) => Work::Rename { from, to },
            None => Work::CreateFolder(to),
        };
        self.problem = None;
        Wish::Change(work, Some(name))
    }
}

fn confirm_delete(ctx: &Context, path: &RemotePath, kind: Kind) -> Wish {
    let name = path.name().map_or_else(|| path.to_string(), |name| name.to_string());
    let (button, description) = match kind {
        Kind::Folder => (
            "Delete folder",
            "It is removed from the server, but only if it is empty. This cannot be undone.",
        ),
        Kind::File => ("Delete file", "It is removed from the server. This cannot be undone."),
        Kind::Link => ("Delete link", "What the link leads to stays. This cannot be undone."),
        Kind::Other => (
            "Delete special file",
            "It stands for a device or a program on the server. This cannot be undone.",
        ),
    };
    let mut open = true;
    let answer = AlertDialog::new("delete-file")
        .title(format!("Delete {name}?"))
        .description(description)
        .confirm()
        .destructive()
        .ok_text(button)
        .show_with_body(ctx, &mut open, |ui| {
            ui.label(RichText::new(path.to_string()).monospace().size(12.5));
        });
    match answer.action {
        Some(AlertDialogAction::Ok) => {
            Wish::Change(Work::Remove { path: path.clone(), kind }, None)
        }
        _ if open => Wish::Stay,
        _ => Wish::Close,
    }
}
