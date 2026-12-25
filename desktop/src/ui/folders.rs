//! What someone is asked about a folder in the list of sessions: its name, or whether it
//! can go.

use egui::Context;
use fastframe_ui::{AlertDialog, AlertDialogAction};

use super::naming::{Answer, NameForm, Question};
use super::sessions::show_folders;
use super::widgets::count;
use super::{Action, Scene};
use crate::librarian::Request;
use crate::model::SessionId;

pub enum FolderDialog {
    Name(FolderName),
    Delete(String),
}

impl FolderDialog {
    /// For a new folder. The session goes into it.
    pub fn create(session: Option<SessionId>) -> Self {
        Self::Name(FolderName { what: Naming::New(session), form: NameForm::default() })
    }

    pub fn rename(folder: String) -> Self {
        let form = NameForm::new(folder.clone());
        Self::Name(FolderName { what: Naming::Again(folder), form })
    }

    /// Returns whether it stays open.
    pub fn show(&mut self, ctx: &Context, scene: &mut Scene) -> bool {
        match self {
            Self::Name(form) => form.show(ctx, scene),
            Self::Delete(folder) => confirm_delete(ctx, scene, folder),
        }
    }
}

enum Naming {
    New(Option<SessionId>),
    /// The folder that gets another name.
    Again(String),
}

pub struct FolderName {
    what: Naming,
    form: NameForm,
}

impl FolderName {
    /// Returns whether it stays open.
    fn show(&mut self, ctx: &Context, scene: &mut Scene) -> bool {
        let (title, save) = match &self.what {
            Naming::New(_) => ("New folder".to_owned(), "Create folder"),
            Naming::Again(folder) => (format!("Rename {folder}"), "Rename"),
        };
        match self.form.show(ctx, Question { title, save, label: "Folder name", hint: "" }) {
            Answer::Waiting => true,
            Answer::Canceled => false,
            Answer::Named(name) => match self.problem(scene, &name) {
                Some(problem) => {
                    self.form.reject(problem);
                    true
                }
                None => {
                    self.save(scene, name);
                    false
                }
            },
        }
    }

    fn problem(&self, scene: &Scene, name: &str) -> Option<&'static str> {
        let is_same = matches!(&self.what, Naming::Again(folder) if folder == name);
        if name.is_empty() {
            Some("Enter a name.")
        } else if !is_same && scene.library.folder(name).is_some() {
            Some("There is already a folder with this name.")
        } else {
            None
        }
    }

    fn save(&self, scene: &mut Scene, name: String) {
        if matches!(self.what, Naming::New(None)) && !scene.library.settings.show_folders {
            // Otherwise nobody would see the new one.
            show_folders(scene, true);
        }
        scene.actions.push(Action::Library(match &self.what {
            Naming::New(None) => Request::CreateFolder(name),
            Naming::New(Some(session)) => {
                Request::Place { session: session.clone(), folder: Some(name), before: None }
            }
            Naming::Again(folder) => Request::RenameFolder { from: folder.clone(), to: name },
        }));
    }
}

fn confirm_delete(ctx: &Context, scene: &mut Scene, folder: &str) -> bool {
    let mut open = true;
    let sessions = count(scene.library.sessions_in(Some(folder)).count(), "session");
    let answer = AlertDialog::new("delete-folder")
        .title(format!("Delete the folder {folder}?"))
        .description(format!("The {sessions} in it will stay in the list, without a folder."))
        .confirm()
        .destructive()
        .ok_text("Delete folder")
        .show(ctx, &mut open);
    if answer.action == Some(AlertDialogAction::Ok) {
        scene.actions.push(Action::Library(Request::DeleteFolder(folder.to_owned())));
    }
    open
}
