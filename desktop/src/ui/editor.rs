//! The one form that creates and edits a session.

use egui::{Id, Key, Modifiers, Ui};
use fastframe_ui::{
    Button, Disclosure, Input, Menu, Picker, Textarea, Toggle, toggle_styles::Checkbox, tokens,
};

use super::icons::Icon;
use super::keys::{self, Command, Place};
use super::phone;
use super::secret_field::SecretField;
use super::widgets::{self, field};
use super::{Action, Scene};
use crate::librarian::{Request, SecretChange};
use crate::model::{
    AuthMethod, CredentialId, CredentialKind, Field, FieldError, Protocol, RdpOptions,
    SessionDraft, SessionFields, SessionId,
};
use crate::platform::files::Pick;
use crate::platform::shell;
use crate::probe::{Reachable, Unreachable};
use crate::screen::ScreenSize;
use crate::store::{Library, SecretLink, SecretOwner};

/// The sizes a desktop can keep, as profiles store them.
const DESKTOP_SIZES: [&str; 3] = ["1920x1080", "2560x1440", "3840x2160"];
/// What profiles store for a desktop that has no size of its own.
const FIT: &str = "fit";

/// Tells a test's answer apart from one that was asked before an edit, or in
/// an earlier form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ticket {
    form: u64,
    test: u32,
}

pub struct Editor {
    /// Different for every form, so none inherits what egui remembers of the
    /// fields of an earlier one.
    form: u64,
    /// Absent for a new session.
    id: Option<SessionId>,
    original: SessionDraft,
    draft: SessionDraft,
    tags: String,
    password: SecretInput,
    passphrase: SecretInput,
    errors: Vec<FieldError>,
    /// The library refused the last save, and why.
    failure: Option<String>,
    saving: bool,
    test: Test,
    /// Counts the tests and the edits that made one meaningless.
    tests: u32,
    confirm_discard: bool,
    focus: Option<Field>,
}

enum Test {
    None,
    Running,
    Done(Result<Reachable, Unreachable>),
}

/// A secret being typed. Blank keeps whatever is saved.
#[derive(Default)]
struct SecretInput {
    typed: SecretField,
    forget: bool,
}

impl SecretInput {
    fn change(&self) -> SecretChange {
        match self.typed.change() {
            SecretChange::Keep if self.forget => SecretChange::Forget,
            change => change,
        }
    }

    fn is_changed(&self) -> bool {
        self.change() != SecretChange::Keep
    }
}

impl Editor {
    pub fn create(form: u64, fields: Option<SessionFields>) -> Self {
        let draft = fields.map_or_else(SessionDraft::new, SessionDraft::from_fields);
        Self::new(form, None, draft)
    }

    pub fn edit(form: u64, id: SessionId, fields: SessionFields) -> Self {
        Self::new(form, Some(id), SessionDraft::from_fields(fields))
    }

    fn new(form: u64, id: Option<SessionId>, draft: SessionDraft) -> Self {
        Self {
            form,
            id,
            original: draft.clone(),
            tags: draft.fields.tags.join(", "),
            draft,
            password: SecretInput::default(),
            passphrase: SecretInput::default(),
            errors: Vec::new(),
            failure: None,
            saving: false,
            test: Test::None,
            tests: 0,
            confirm_discard: false,
            focus: Some(Field::Name),
        }
    }

    pub fn is_for(&self, id: &SessionId) -> bool {
        self.id.as_ref() == Some(id)
    }

    pub fn is_saving(&self) -> bool {
        self.saving
    }

    /// The save did not go through. Everything typed stays.
    pub fn save_failed(&mut self, reason: String) {
        self.saving = false;
        self.failure = Some(reason);
        // The fields could not keep the keyboard while they were disabled.
        self.focus = Some(Field::Name);
    }

    pub fn mask_secrets(&mut self) {
        self.password.typed.mask();
        self.passphrase.typed.mask();
    }

    /// Wipes typed secrets, because RuneDesk was locked.
    pub fn clear_secrets(&mut self) {
        if !self.saving {
            self.password.typed.clear();
            self.passphrase.typed.clear();
        }
    }

    pub fn is_asking(&self) -> bool {
        self.confirm_discard
    }

    /// Whether it has to stay when another form is wanted, because something
    /// would be lost. Then it asks about that first.
    pub fn has_to_stay(&mut self) -> bool {
        self.confirm_discard |= !self.saving && self.is_changed();
        self.saving || self.confirm_discard
    }

    pub fn tested(&mut self, ticket: Ticket, result: Result<Reachable, Unreachable>) {
        if ticket == self.ticket() {
            self.test = Test::Done(result);
        }
    }

    pub fn picked_key(&mut self, path: String) {
        self.draft.fields.ssh.get_or_insert_default().key_path = Some(path);
        self.errors.retain(|error| error.field != Field::KeyPath);
    }

    pub fn picked_folder(&mut self, path: String) {
        self.draft.fields.rdp.get_or_insert_default().shared_folder = Some(path);
    }

    pub fn picked_working_directory(&mut self, path: String) {
        if self.draft.fields.protocol == Protocol::Local {
            self.draft.fields.working_directory = Some(path);
            self.errors.retain(|error| error.field != Field::WorkingDirectory);
        }
    }

    /// Signs in with a shared login that was just saved, if that can work.
    pub fn use_login(&mut self, id: &CredentialId, kind: CredentialKind) {
        let fields = &mut self.draft.fields;
        if fields.auth_method == AuthMethod::Credential && fields.protocol.accepts(kind) {
            fields.credential_id = Some(id.clone());
            self.errors.retain(|error| error.field != Field::Credential);
        }
    }

    fn ticket(&self) -> Ticket {
        Ticket { form: self.form, test: self.tests }
    }

    fn is_changed(&self) -> bool {
        !self.current().is_same_as(&self.original)
            || self.password.is_changed()
            || self.passphrase.is_changed()
    }

    /// The draft with the tags as typed.
    fn current(&self) -> SessionDraft {
        let mut draft = self.draft.clone();
        if self.tags != self.original.fields.tags.join(", ") {
            draft.fields.tags = self.tags.split(',').map(|tag| tag.trim().to_owned()).collect();
        }
        draft
    }

    pub fn show(&mut self, ui: &mut Ui, scene: &mut Scene) {
        let has_keyboard = !scene.dialog && !self.saving;
        if has_keyboard {
            for command in keys::pressed(ui.ctx(), Place::Editor) {
                match command {
                    Command::Save => self.save(scene, false),
                    Command::SaveAndConnect => self.save(scene, true),
                    Command::Test => self.start_test(scene),
                    _ => {}
                }
            }
        }
        let title = match (&self.id, self.original.fields.name.as_str()) {
            (Some(_), name) => format!("Edit {name}"),
            (None, _) => "New session".to_owned(),
        };
        egui::Panel::bottom("editor-actions").resizable(false).show(ui, |ui| {
            ui.add_space(10.0);
            widgets::column(ui, 620.0, |ui| self.actions(ui, scene));
            ui.add_space(10.0);
        });
        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                widgets::column(ui, 620.0, |ui| {
                    ui.add_space(20.0);
                    widgets::heading(ui, &title);
                    ui.add_space(14.0);
                    ui.spacing_mut().item_spacing.y = 14.0;
                    ui.add_enabled_ui(!self.saving, |ui| {
                        ui.push_id(self.form, |ui| self.form(ui, scene));
                    });
                    ui.add_space(16.0);
                });
                phone::follow_field(ui);
            });
        });
        // Menus and pickers take Escape first, so what is left closes the form.
        if has_keyboard && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape)) {
            self.cancel(scene);
        }
    }

    /// Asks before throwing work away. Shown after everything else.
    pub fn dialogs(&mut self, ctx: &egui::Context, scene: &mut Scene) {
        if self.confirm_discard {
            widgets::ignore_stray_enter(ctx);
        }
        let answer = fastframe_ui::AlertDialog::new("discard-edits")
            .title("Discard your changes?")
            .description("What you typed in this form has not been saved.")
            .confirm()
            .destructive()
            .ok_text("Discard")
            .cancel_text("Keep editing")
            .show(ctx, &mut self.confirm_discard);
        if answer.action == Some(fastframe_ui::AlertDialogAction::Ok) {
            scene.actions.push(Action::CloseEditor);
        }
    }

    fn cancel(&mut self, scene: &mut Scene) {
        if self.is_changed() {
            self.confirm_discard = true;
        } else {
            scene.actions.push(Action::CloseEditor);
        }
    }

    fn save(&mut self, scene: &mut Scene, connect: bool) {
        if self.saving {
            return;
        }
        match self.current().validate(|id: &CredentialId| scene.library.kind_of(id)) {
            Ok(fields) => {
                self.errors.clear();
                self.failure = None;
                self.saving = true;
                scene.actions.push(Action::Library(Request::SaveSession {
                    id: self.id.clone(),
                    fields: Box::new(fields),
                    password: self.password.change(),
                    passphrase: self.passphrase.change(),
                    connect,
                }));
            }
            Err(errors) => self.point_out(errors),
        }
    }

    /// Whether this computer connects to the host itself. A jump host may reach another
    /// one under the same address, or be the only one that reaches it.
    fn can_test(&self) -> bool {
        self.draft.fields.protocol != Protocol::Local && self.draft.fields.through.is_none()
    }

    fn start_test(&mut self, scene: &mut Scene) {
        if !self.can_test() {
            return;
        }
        self.forget_test();
        match self.draft.address() {
            Ok((host, port)) => {
                self.test = Test::Running;
                scene.actions.push(Action::Test { ticket: self.ticket(), host, port });
            }
            Err(errors) => self.point_out(errors),
        }
    }

    fn point_out(&mut self, errors: Vec<FieldError>) {
        self.focus = errors.first().map(|error| error.field);
        self.errors = errors;
    }

    /// An edit makes an earlier answer meaningless.
    fn forget_test(&mut self) {
        self.tests += 1;
        self.test = Test::None;
    }

    fn problem(&self, field: Field) -> Option<&'static str> {
        self.errors.iter().find(|error| error.field == field).map(|error| error.message)
    }

    /// Whether to move the keyboard to this field now.
    fn takes_focus(&mut self, field: Field) -> bool {
        let takes = self.focus == Some(field);
        if takes {
            self.focus = None;
        }
        takes
    }

    fn text(&mut self, ui: &mut Ui, field: Field, value: impl Fn(&mut Self) -> &mut String) {
        let (label, hint) = match field {
            Field::Name => ("Name", "build server"),
            Field::Host => ("Host", "host name or address"),
            Field::Port => ("Port", ""),
            Field::Username => ("Username", "dev"),
            Field::KeyPath => ("Private key file", "~/.ssh/id_ed25519"),
            Field::WorkingDirectory => {
                let hint = match self.draft.fields.protocol {
                    Protocol::Ssh => "Home folder on the server",
                    _ => "Home folder on this computer",
                };
                ("Start in folder", hint)
            }
            Field::AuthMethod | Field::Credential => unreachable!("not text fields"),
        };
        let problem = self.problem(field);
        let id = Id::unique(("editor", self.form, label));
        let response = widgets::field(ui, label, problem, |ui| {
            Input::new(value(self))
                .id(id)
                .placeholder(hint)
                .accessibility_label(label)
                .invalid(problem.is_some())
                .show(ui)
                .response
        });
        if self.takes_focus(field) {
            Input::focus(ui.ctx(), id);
        }
        if response.changed() {
            self.errors.retain(|error| error.field != field);
            if matches!(field, Field::Host | Field::Port) {
                self.forget_test();
            }
        }
    }

    fn form(&mut self, ui: &mut Ui, scene: &mut Scene) {
        self.text(ui, Field::Name, |editor| &mut editor.draft.fields.name);

        let mut protocol = self.draft.fields.protocol;
        field(ui, "Protocol", None, |ui| {
            let protocols = scene.protocols();
            widgets::choices(ui, &mut protocol, &protocols, |protocol| protocol.as_str());
        });
        if protocol != self.draft.fields.protocol {
            self.draft.set_protocol(protocol);
            self.errors.clear();
            self.forget_test();
        }
        if protocol == Protocol::Local {
            optional_text(ui, "Program", shell::USUAL, &mut self.draft.fields.program);
            widgets::note(ui, shell::EXAMPLES);
        } else {
            self.server(ui, scene);
        }
        if protocol.has_terminal() {
            let mut folder = |ui: &mut Ui| {
                self.text(ui, Field::WorkingDirectory, |editor| {
                    editor.draft.fields.working_directory.get_or_insert_default()
                });
            };
            if protocol == Protocol::Local && !scene.is_phone {
                with_picker(ui, scene, Pick::WorkingDirectory, folder);
            } else {
                folder(ui);
            }
        }
        self.more_options(ui, scene);
    }

    /// Where it connects to, and how it signs in there.
    fn server(&mut self, ui: &mut Ui, scene: &mut Scene) {
        ui.horizontal_top(|ui| {
            let port = 96.0;
            let host = ui.available_width() - port - ui.spacing().item_spacing.x;
            ui.scope(|ui| {
                ui.set_width(host);
                self.text(ui, Field::Host, |editor| &mut editor.draft.fields.host);
            });
            ui.scope(|ui| {
                ui.set_width(port);
                self.text(ui, Field::Port, |editor| &mut editor.draft.port);
            });
        });
        self.jump_host(ui, scene.library);
        self.text(ui, Field::Username, |editor| {
            editor.draft.fields.username.get_or_insert_default()
        });

        let mut method = self.draft.fields.auth_method;
        field(ui, "Sign in with", self.problem(Field::AuthMethod), |ui| {
            widgets::choices(
                ui,
                &mut method,
                self.draft.fields.protocol.auth_methods(),
                |method| match method {
                    AuthMethod::Password => "Password",
                    AuthMethod::Key => "Key file",
                    AuthMethod::Credential => "Shared login",
                },
            );
        });
        if method != self.draft.fields.auth_method {
            self.draft.fields.auth_method = method;
            let secret = [Field::KeyPath, Field::Credential, Field::AuthMethod];
            self.errors.retain(|error| !secret.contains(&error.field));
        }
        match method {
            AuthMethod::Password => {
                let saved = self.saved(scene, SecretOwner::SessionPassword);
                self.password.show(ui, "Password", saved);
            }
            AuthMethod::Key => self.key_file(ui, scene),
            AuthMethod::Credential => self.credential(ui, scene),
        }
    }

    /// Not there while no other session could be one.
    fn jump_host(&mut self, ui: &mut Ui, library: &Library) {
        let usable = library.jump_hosts_for(self.id.as_ref());
        let chosen = self.draft.fields.through.clone();
        // One that does not work any more still shows, or nobody would know what is wrong.
        let current = chosen.as_ref().and_then(|id| library.session(id));
        let broken = current.filter(|it| usable.iter().all(|usable| usable.id != it.id));
        if usable.is_empty() && broken.is_none() {
            return;
        }
        let named = usable.into_iter().chain(broken);
        let named = named.map(|it| (Some(it.id.clone()), it.fields.name.clone()));
        let options = std::iter::once((None, "No jump host".to_owned())).chain(named);
        field(ui, "Connect through", None, |ui| {
            let picker = Picker::new("editor-jump-host", &mut self.draft.fields.through)
                .label("Connect through")
                .items(options)
                .width(ui.available_width());
            ui.add(picker);
        });
        if self.draft.fields.through.is_some() {
            widgets::note(
                ui,
                "RuneDesk signs in there first, and that server connects to the host.",
            );
        }
        if chosen != self.draft.fields.through {
            self.forget_test();
        }
    }

    fn saved(&self, scene: &Scene, owner: impl Fn(SessionId) -> SecretOwner) -> Option<SecretLink> {
        scene.library.secrets.get(&owner(self.id.clone()?)).cloned()
    }

    fn key_file(&mut self, ui: &mut Ui, scene: &mut Scene) {
        with_picker(ui, scene, Pick::KeyFile, |ui| {
            self.text(ui, Field::KeyPath, |editor| {
                let ssh = editor.draft.fields.ssh.get_or_insert_default();
                ssh.key_path.get_or_insert_default()
            });
        });
        widgets::note(
            ui,
            "This can also be the file of a key on a security key, like id_ed25519_sk.",
        );
        let saved = self.saved(scene, SecretOwner::SessionPassphrase);
        self.passphrase.show(ui, "Passphrase, if the key has one", saved);
    }

    fn credential(&mut self, ui: &mut Ui, scene: &mut Scene) {
        let protocol = self.draft.fields.protocol;
        let usable: Vec<_> = scene
            .library
            .credentials
            .iter()
            .filter(|credential| protocol.accepts(credential.fields.kind))
            .collect();
        let problem = self.problem(Field::Credential);
        field(ui, "Shared login", problem, |ui| {
            if usable.is_empty() {
                widgets::note(
                    ui,
                    "There is none yet. It keeps one password or key for several sessions.",
                );
                return;
            }
            let before = self.draft.fields.credential_id.clone();
            let options = usable.iter().map(|it| (Some(it.id.clone()), it.fields.name.clone()));
            let picker = Picker::new("editor-credential", &mut self.draft.fields.credential_id)
                .label("Shared login")
                .placeholder("Choose one")
                .items(options)
                .width(ui.available_width());
            let response = ui.add(picker);
            if self.takes_focus(Field::Credential) {
                response.request_focus();
            }
            if before != self.draft.fields.credential_id {
                self.errors.retain(|error| error.field != Field::Credential);
            }
        });
        ui.horizontal(|ui| {
            let chosen = self.draft.fields.credential_id.clone();
            let chosen = chosen.filter(|id| usable.iter().any(|login| login.id == *id));
            if chosen.is_some() && ui.add(Button::new("Edit it…").small()).clicked() {
                scene.actions.push(Action::EditLogin(chosen));
            }
            if ui.add(Button::new("Add a shared login…").small()).clicked() {
                scene.actions.push(Action::EditLogin(None));
            }
        });
    }

    fn more_options(&mut self, ui: &mut Ui, scene: &mut Scene) {
        Disclosure::new("More options").gap(12.0).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 14.0;
            self.option_fields(ui, scene);
        });
    }

    fn option_fields(&mut self, ui: &mut Ui, scene: &mut Scene) {
        let fields = &mut self.draft.fields;
        ui.columns(if scene.is_narrow { 1 } else { 2 }, |columns| {
            folder_field(&mut columns[0], scene.library, &mut fields.folder);
            field(columns.last_mut().unwrap(), "Tags, separated by commas", None, |ui| {
                Input::new(&mut self.tags).accessibility_label("Tags").show(ui);
            });
        });
        if fields.protocol == Protocol::Ssh {
            let ssh = fields.ssh.get_or_insert_default();
            optional_text(ui, "Command to run after connecting", "", &mut ssh.startup_command);
            // Older profiles do not say, and then the files are there too.
            let mut files = ssh.sftp_enabled != Some(false);
            let label = "Offer the files on the server (SFTP)";
            if ui.add(Toggle::new(&mut files, label).style(&Checkbox)).changed() {
                ssh.sftp_enabled = Some(files);
            }
        }
        if fields.protocol == Protocol::Rdp {
            let rdp = fields.rdp.get_or_insert_default();
            optional_text(ui, "Domain", "Empty for an account on that computer", &mut rdp.domain);
            desktop_size(ui, rdp);
            let mut clipboard = rdp.clipboard != Some(false);
            let label = "Share the clipboard, so text and pictures copied on one side can be pasted on the other";
            if ui.add(Toggle::new(&mut clipboard, label).style(&Checkbox)).changed() {
                rdp.clipboard = Some(clipboard);
            }
            let mut sound = rdp.audio == Some(true);
            let label = "Play the sound of the desktop on this computer";
            if ui.add(Toggle::new(&mut sound, label).style(&Checkbox)).changed() {
                rdp.audio = Some(sound);
            }
            if !scene.is_phone {
                with_picker(ui, scene, Pick::SharedFolder, |ui| {
                    let label = "Folder to share with the desktop";
                    optional_text(ui, label, "None", &mut rdp.shared_folder);
                });
                let about = "The server can read, change and delete everything in this folder.";
                widgets::note(ui, about);
            }
        }
        field(ui, "Notes", None, |ui| {
            let mut notes = fields.notes.take().unwrap_or_default();
            ui.add(Textarea::new(&mut notes).rows(3).accessibility_label("Notes"));
            fields.notes = Some(notes).filter(|notes| !notes.is_empty());
        });
    }

    fn actions(&mut self, ui: &mut Ui, scene: &mut Scene) {
        if let Some(failure) = &self.failure {
            widgets::error(ui, failure);
        }
        self.test_result(ui);
        ui.horizontal(|ui| {
            let is_local = self.draft.fields.protocol == Protocol::Local;
            if self.can_test() {
                let test = if scene.is_narrow {
                    let icon = widgets::icon(ui, Icon::Activity);
                    Button::icon_only(icon).accessibility_label("Test")
                } else {
                    Button::new("Test")
                };
                let test = ui.add(test.loading(matches!(self.test, Test::Running)));
                let hint = "Check that the host answers. Nothing is saved and nobody signs in.";
                if fastframe_ui::Tooltip::new(hint).show(test).clicked() {
                    self.start_test(scene);
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let primary = if is_local { "Save & open" } else { "Save & connect" };
                let primary = Button::primary(primary).loading(self.saving);
                if ui.add(primary).clicked() {
                    self.save(scene, true);
                }
                if ui.add(Button::new("Save").disabled(self.saving)).clicked() {
                    self.save(scene, false);
                }
                if ui.add(Button::ghost("Cancel").disabled(self.saving)).clicked() {
                    self.cancel(scene);
                }
            });
        });
    }

    fn test_result(&self, ui: &mut Ui) {
        match &self.test {
            Test::None => {}
            Test::Running => {
                widgets::note(ui, "Looking for the host…");
            }
            Test::Done(Ok(found)) => {
                let color = tokens(ui.ctx()).success.background;
                let banner = found.banner.as_ref().map(|banner| format!(" · {banner}"));
                let text = format!(
                    "{} answered in {} ms (name lookup {} ms){}",
                    found.address,
                    found.connect_time.as_millis(),
                    found.resolve_time.as_millis(),
                    banner.unwrap_or_default(),
                );
                ui.colored_label(color, text);
            }
            Test::Done(Err(problem)) => {
                widgets::error(ui, problem.to_string());
            }
        }
    }
}

impl SecretInput {
    fn show(&mut self, ui: &mut Ui, label: &str, saved: Option<SecretLink>) {
        let stored = matches!(saved, Some(SecretLink::Stored(_)));
        let hint = match (&saved, self.forget) {
            (Some(SecretLink::Stored(_)), false) => "Saved. Type to replace it",
            (Some(SecretLink::NeedsInput), _) => "Enter it again",
            _ => "Leave empty to be asked when connecting",
        };
        field(ui, label, None, |ui| self.typed.line(ui, label, hint));
        if !stored || !self.typed.is_empty() {
            return;
        }
        if self.forget {
            ui.horizontal(|ui| {
                widgets::note(ui, "The saved value is removed when you save.");
                if ui.add(Button::ghost("Keep it").small()).clicked() {
                    self.forget = false;
                }
            });
        } else if ui.add(Button::ghost("Forget the saved value").small()).clicked() {
            self.forget = true;
        }
    }
}

/// Whether the desktop fills its tab or keeps one size.
fn desktop_size(ui: &mut Ui, rdp: &mut RdpOptions) {
    let fixed = rdp.screen.clone().filter(|size| ScreenSize::parse(size).is_some());
    let mut chosen = fixed.clone();
    let mut sizes = DESKTOP_SIZES.map(str::to_owned).to_vec();
    // Another one can come from a profile of RuneDesk 0.1.
    sizes.extend(fixed.clone().filter(|size| !DESKTOP_SIZES.contains(&size.as_str())));
    let named = |size: String| (Some(size.clone()), size.replace('x', " × "));
    let options = std::iter::once((None, "Fit to the tab".to_owned()));
    let options = options.chain(sizes.into_iter().map(named));
    field(ui, "Desktop size", None, |ui| {
        let picker = Picker::new("editor-desktop-size", &mut chosen)
            .label("Desktop size")
            .items(options)
            .width(ui.available_width());
        ui.add(picker);
    });
    if chosen != fixed {
        rdp.screen = Some(chosen.unwrap_or_else(|| FIT.to_owned()));
    }
}

/// A field for a path, with a button beside it that opens the system's picker.
fn with_picker(ui: &mut Ui, scene: &mut Scene, what: Pick, field: impl FnOnce(&mut Ui)) {
    ui.horizontal_top(|ui| {
        let button = 100.0;
        ui.scope(|ui| {
            ui.set_width(ui.available_width() - button - ui.spacing().item_spacing.x);
            field(ui);
        });
        ui.vertical(|ui| {
            ui.add_space(22.0);
            if ui.add(Button::new("Browse…").min_width(button)).clicked() {
                scene.actions.push(Action::Pick(what));
            }
        });
    });
}

/// Any name will do. The menu has the folders that are there.
fn folder_field(ui: &mut Ui, library: &Library, folder: &mut Option<String>) {
    if library.folders.is_empty() {
        return optional_text(ui, "Folder", "None", folder);
    }
    field(ui, "Folder", None, |ui| {
        ui.horizontal(|ui| {
            let mut text = folder.take().unwrap_or_default();
            let width = widgets::width_before_buttons(ui);
            let input = Input::new(&mut text).placeholder("None").accessibility_label("Folder");
            input.width(width).show(ui);
            let choose = ui.scope(|ui| {
                let choose = widgets::icon_button(ui, Icon::ChevronDown, "Choose a folder", None);
                Menu::new().show(&choose, |menu| {
                    for folder in &library.folders {
                        if menu.item(folder.name.as_str()).clicked() {
                            text.clone_from(&folder.name);
                        }
                    }
                });
            });
            widgets::remember_buttons(ui, choose.response.rect.width());
            *folder = Some(text).filter(|text| !text.is_empty());
        });
    });
}

fn optional_text(ui: &mut Ui, label: &str, hint: &str, value: &mut Option<String>) {
    field(ui, label, None, |ui| {
        let mut text = value.take().unwrap_or_default();
        Input::new(&mut text).placeholder(hint).accessibility_label(label).show(ui);
        *value = Some(text).filter(|text| !text.is_empty());
    });
}
