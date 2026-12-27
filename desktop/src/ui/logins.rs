//! Logins that several sessions share: what they are, who uses them, and their secrets
//! on request. The settings list them, and the form of a session can add one.

use std::time::{Duration, Instant};

use egui::{Context, RichText, ScrollArea, Ui};
use fastframe_ui::{AlertDialog, AlertDialogAction, Button, Dialog, Input, Picker, Textarea};

use super::icons::Icon;
use super::secret_field::SecretField;
use super::widgets::{self, count, field};
use super::{Action, Scene};
use crate::librarian::Request;
use crate::model::{Credential, CredentialFields, CredentialId, CredentialKind};
use crate::store::{SecretLink, SecretOwner};
use crate::vault::Secret;

/// How long a revealed secret stays readable.
pub const REVEAL: Duration = Duration::from_secs(30);

#[derive(Default)]
pub struct Logins {
    /// The one in the list that shows everything about it.
    opened: Option<CredentialId>,
    revealed: Option<(CredentialId, Secret, Instant)>,
    /// The reveal that waits for the system prompt or the store. An answer to
    /// any other, such as one from before RuneDesk was locked, is not used.
    revealing: Option<u64>,
    /// How many reveals were asked for, to tell them apart.
    reveals: u64,
    form: Option<Form>,
    /// How many forms were opened, to tell them apart.
    forms: u64,
    deleting: Option<CredentialId>,
}

/// Adding a login, or changing one.
struct Form {
    /// Different for every form, so none inherits what egui remembers of the
    /// fields of an earlier one.
    serial: u64,
    id: Option<CredentialId>,
    fields: CredentialFields,
    secret: SecretField,
    problem: Option<String>,
    saving: bool,
}

impl Logins {
    /// Drops everything readable, and what is being typed.
    pub fn hide_secrets(&mut self) {
        self.hide_revealed();
        if !self.is_saving() {
            self.form = None;
        }
    }

    /// Hides what someone looked at, and does not wait for another look.
    pub fn hide_revealed(&mut self) {
        self.revealed = None;
        self.revealing = None;
    }

    /// Whether a form or a question is in front of everything else.
    pub fn has_dialog(&self) -> bool {
        self.form.is_some() || self.deleting.is_some()
    }

    /// Opens the form for a saved login, or for a new one.
    pub fn edit(&mut self, saved: Option<&Credential>) {
        let id = saved.map(|login| login.id.clone());
        let new = || CredentialFields::new(CredentialKind::Password);
        let fields = saved.map_or_else(new, |login| login.fields.clone());
        self.forms += 1;
        let secret = SecretField::default();
        let form = Form { serial: self.forms, id, fields, secret, problem: None, saving: false };
        self.form = Some(form);
    }

    /// Hides what is readable and keeps a form that is being filled in, which
    /// may be waiting for something copied from another window.
    pub fn mask_secrets(&mut self) {
        self.revealed = None;
        if let Some(form) = &mut self.form {
            form.secret.mask();
        }
    }

    pub fn is_revealing(&self, ticket: u64) -> bool {
        self.revealing == Some(ticket)
    }

    pub fn stop_revealing(&mut self) {
        self.revealing = None;
    }

    /// Shows an answer, unless nobody is waiting for it any more.
    pub fn show_secret(&mut self, ticket: u64, id: CredentialId, secret: Secret, now: Instant) {
        if !self.is_revealing(ticket) {
            return;
        }
        self.revealing = None;
        if self.opened.as_ref() == Some(&id) {
            self.revealed = Some((id, secret, now + REVEAL));
        }
    }

    pub fn saved(&mut self, id: CredentialId) {
        if self.is_saving() {
            self.form = None;
        }
        self.revealed = None;
        self.opened = Some(id);
    }

    pub fn is_saving(&self) -> bool {
        self.form.as_ref().is_some_and(|form| form.saving)
    }

    pub fn save_failed(&mut self, reason: String) {
        self.stop_saving();
        if let Some(form) = &mut self.form {
            form.problem = Some(reason);
        }
    }

    pub fn stop_saving(&mut self) {
        if let Some(form) = &mut self.form {
            form.saving = false;
        }
    }

    /// The list, with everything about the one that is open.
    pub fn show(&mut self, ui: &mut Ui, scene: &mut Scene) {
        self.hide_expired(ui.ctx(), scene);
        widgets::subheading(ui, "Shared logins");
        let library = scene.library;
        if library.credentials.is_empty() {
            widgets::note(
                ui,
                "None yet. A session keeps its own password. Save one here to use it in several \
                 sessions.",
            );
        }
        for login in &library.credentials {
            let is_open = self.opened.as_ref() == Some(&login.id);
            let uses = match library.users_of(&login.id).len() {
                0 => "not used".to_owned(),
                uses => format!("used by {}", count(uses, "session")),
            };
            let (kind, state) = (kind_name(login.fields.kind), secret_state(scene, &login.id));
            let about = format!("{kind} · {state} · {uses}");
            let button = if is_open { "Close" } else { "Open" };
            let name = login.fields.name.as_str().into();
            if widgets::entry(ui, name, about, button, true).1 {
                self.opened = (!is_open).then(|| login.id.clone());
                self.hide_revealed();
            } else if is_open {
                let frame = egui::Frame::new().inner_margin(egui::Margin::symmetric(14, 6));
                frame.show(ui, |ui| self.details(ui, scene, login));
            }
        }
        if ui.add(Button::new("Add a shared login…").small()).clicked() {
            scene.actions.push(Action::EditLogin(None));
        }
        ui.add_space(14.0);
    }

    /// Comes after everything else, so focus returns where it was.
    pub fn dialogs(&mut self, ctx: &Context, scene: &mut Scene) {
        if let Some(form) = &mut self.form
            && !form.show(ctx, scene)
        {
            self.form = None;
        }
        self.confirm_delete(ctx, scene);
    }

    fn hide_expired(&mut self, ctx: &Context, scene: &Scene) {
        if let Some((_, _, until)) = &self.revealed {
            match until.checked_duration_since(scene.instant) {
                Some(left) if !left.is_zero() => ctx.request_repaint_after(left),
                _ => self.revealed = None,
            }
        }
    }

    fn details(&mut self, ui: &mut Ui, scene: &mut Scene, login: &Credential) {
        ui.spacing_mut().item_spacing.y = 8.0;
        let (id, fields) = (&login.id, &login.fields);
        if let Some(identifier) = &fields.identifier {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(identifier).monospace());
                if widgets::icon_button(ui, Icon::Copy, "Copy identifier", None).clicked() {
                    scene.actions.push(Action::Copy(identifier.clone()));
                }
            });
        }
        self.secret(ui, scene, id);
        if let Some(notes) = &fields.notes {
            ui.label(notes);
        }
        let users = scene.library.users_of(id);
        if !users.is_empty() {
            let users: Vec<_> = users.iter().map(|it| it.fields.name.as_str()).collect();
            widgets::note(ui, format!("Used by {}.", users.join(", ")));
        }
        ui.horizontal(|ui| {
            if ui.add(Button::new("Edit or replace").small()).clicked() {
                scene.actions.push(Action::EditLogin(Some(id.clone())));
            }
            if ui.add(Button::destructive("Delete").small()).clicked() {
                self.deleting = Some(id.clone());
            }
        });
    }

    fn secret(&mut self, ui: &mut Ui, scene: &mut Scene, id: &CredentialId) {
        let owner = SecretOwner::Credential(id.clone());
        match scene.library.secrets.get(&owner) {
            Some(SecretLink::Stored(_)) if scene.vault.missing.contains(&owner) => {
                widgets::error(
                    ui,
                    "The system's protected storage no longer has this secret. Enter it again.",
                );
                return;
            }
            Some(SecretLink::Stored(_)) => {}
            Some(SecretLink::NeedsInput) => {
                widgets::note(ui, "This secret is not saved here. Enter it again.");
                return;
            }
            None => {
                widgets::note(ui, "No secret is saved for this login.");
                return;
            }
        }
        if let Some((_, secret, _)) = &self.revealed {
            let value = RichText::new(secret.expose()).monospace();
            ScrollArea::vertical().max_height(140.0).show(ui, |ui| ui.label(value));
            ui.horizontal(|ui| {
                if ui.add(Button::new("Hide").small()).clicked() {
                    self.revealed = None;
                }
                widgets::note(ui, "Hidden again within 30 seconds.");
            });
        } else {
            ui.horizontal(|ui| {
                ui.label(RichText::new("••••••••••••").monospace());
                let reveal = Button::new("Reveal")
                    .small()
                    .icon(widgets::icon(ui, Icon::Eye))
                    .loading(self.revealing.is_some());
                if ui.add(reveal).clicked() {
                    self.reveals += 1;
                    self.revealing = Some(self.reveals);
                    scene.actions.push(Action::Reveal { id: id.clone(), ticket: self.reveals });
                }
            });
        }
    }

    fn confirm_delete(&mut self, ctx: &Context, scene: &mut Scene) {
        let Some(id) = self.deleting.clone() else { return };
        let Some(credential) = scene.library.credential(&id) else {
            self.deleting = None;
            return;
        };
        let users: Vec<_> =
            scene.library.users_of(&id).iter().map(|it| it.fields.name.clone()).collect();
        let mut open = true;
        let dialog = AlertDialog::new("delete-credential");
        let answer = if users.is_empty() {
            dialog
                .title(format!("Delete {}?", credential.fields.name))
                .description("The login and its saved secret are removed. This cannot be undone.")
                .confirm()
                .destructive()
                .ok_text("Delete login")
        } else {
            dialog.title("This login is in use").description(format!(
                "Choose another way to sign in for {} first.",
                users.join(", ")
            ))
        }
        .show(ctx, &mut open);
        if answer.action == Some(AlertDialogAction::Ok) && users.is_empty() {
            scene.actions.push(Action::Library(Request::DeleteCredential(id)));
            self.opened = None;
            self.hide_revealed();
        }
        if !open {
            self.deleting = None;
        }
    }
}

impl Form {
    /// Returns whether it stays open.
    fn show(&mut self, ctx: &Context, scene: &mut Scene) -> bool {
        let title = if self.id.is_some() { "Edit shared login" } else { "New shared login" };
        let mut open = true;
        let (mut save, mut cancel) = (false, false);
        let saving = self.saving;
        let buttons = |ui: &mut Ui| {
            // The footer runs from right to left.
            save = ui.add(Button::primary("Save login").loading(saving)).clicked();
            cancel = ui.add(Button::new("Cancel").disabled(saving)).clicked();
        };
        let dialog = Dialog::new("credential-form").title(title).width(480.0).footer(buttons);
        dialog.show(ctx, &mut open, |ui| {
            if saving {
                ui.disable();
            }
            ui.push_id(self.serial, |ui| self.fields(ui));
            if let Some(problem) = &self.problem {
                widgets::error(ui, problem.as_str());
            }
        });
        if save && !self.saving {
            self.save(scene);
        }
        self.saving || (open && !cancel)
    }

    fn fields(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.y = 12.0;
        field(ui, "Name", None, |ui| {
            Input::new(&mut self.fields.name).accessibility_label("Login name").show(ui);
        });
        field(ui, "Type", None, |ui| {
            let kinds = CredentialKind::ALL.iter().map(|kind| (*kind, kind_name(*kind)));
            ui.add(
                Picker::new("credential-kind", &mut self.fields.kind)
                    .label("Type")
                    .items(kinds)
                    .width(ui.available_width()),
            );
        });
        field(ui, "Public identifier, such as a username or fingerprint", None, |ui| {
            let identifier = self.fields.identifier.get_or_insert_default();
            Input::new(identifier).accessibility_label("Public identifier").show(ui);
        });
        self.secret_field(ui);
        field(ui, "Notes", None, |ui| {
            let notes = self.fields.notes.get_or_insert_default();
            ui.add(Textarea::new(notes).rows(2).accessibility_label("Notes"));
        });
    }

    fn secret_field(&mut self, ui: &mut Ui) {
        let label = match self.fields.kind {
            CredentialKind::Key => "Private key",
            CredentialKind::Token => "Token",
            CredentialKind::Password | CredentialKind::Windows => "Password",
        };
        let hint = if self.id.is_some() { "Leave empty to keep the saved one" } else { "" };
        field(ui, label, None, |ui| {
            if self.fields.kind == CredentialKind::Key {
                // A key has many lines, which a masked single-line field would drop.
                self.secret.lines(ui, label, hint);
            } else {
                self.secret.line(ui, label, hint);
            }
        });
    }

    fn save(&mut self, scene: &mut Scene) {
        let fields = match self.fields.clone().validated() {
            Ok(fields) => fields,
            Err(problem) => {
                self.problem = Some(problem.to_owned());
                return;
            }
        };
        self.problem = None;
        self.saving = true;
        let (id, secret) = (self.id.clone(), self.secret.change());
        scene.actions.push(Action::Library(Request::SaveCredential { id, fields, secret }));
    }
}

fn kind_name(kind: CredentialKind) -> &'static str {
    match kind {
        CredentialKind::Password => "Password",
        CredentialKind::Key => "SSH key",
        CredentialKind::Windows => "Windows account",
        CredentialKind::Token => "Token",
    }
}

fn secret_state(scene: &Scene, id: &CredentialId) -> &'static str {
    let owner = SecretOwner::Credential(id.clone());
    match scene.library.secrets.get(&owner) {
        Some(SecretLink::Stored(_)) if scene.vault.missing.contains(&owner) => "Enter again",
        Some(SecretLink::Stored(_)) => "Saved",
        Some(SecretLink::NeedsInput) => "Enter again",
        None => "No secret",
    }
}
