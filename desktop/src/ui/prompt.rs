//! What a connection asks before it goes on: whether to trust a server, and
//! the secrets nobody saved.

use egui::{Id, Key, Modifiers, RichText, Ui};
use fastframe_ui::{Alert, Button, Toggle, toggle_styles::Checkbox};

use super::passkey::waiting_hint;
use super::secret_field::SecretField;
use super::widgets::{self, field};
use super::{Action, Scene};
use crate::librarian::Request;
use crate::model::{Session, host_port};
use crate::runtime::{self, SecretAnswer};
use crate::trust::CERTIFICATE;
use crate::workspace::{HostKeyOffer, Question, SecretKind, SecretRequest, Standing, Tab};

/// The answer someone is working on. A new question starts with a new one.
#[derive(Default)]
pub struct Prompt {
    question: Option<Question>,
    /// Whether someone has looked at a key that changed.
    reviewed: bool,
    /// One field for each thing that was asked for, and where it is.
    fields: Vec<(SecretField, Option<Id>)>,
    /// The field that had the keyboard last.
    current: usize,
    /// Whether it had the keyboard in the last pass.
    ready: bool,
    /// Whether what was typed is gone, so the first field has to come first.
    wiped: bool,
    remember: bool,
}

impl Prompt {
    pub fn clear_secrets(&mut self) {
        for (field, _) in &mut self.fields {
            self.wiped |= !field.is_empty();
            field.clear();
        }
    }

    pub fn mask_secrets(&mut self) {
        for (field, _) in &mut self.fields {
            field.mask();
        }
    }

    /// A question that moved to another window needs focus there too.
    pub fn moved(&mut self) {
        self.ready = false;
    }

    /// It is out of sight, and takes the keyboard again when it returns.
    pub fn leave(&mut self) {
        self.clear_secrets();
        self.ready = false;
    }

    /// `keyboard` is whether it goes to this question, rather than to a dialog,
    /// the search bar or the other half of a split.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        scene: &mut Scene,
        tab: &Tab,
        question: &Question,
        keyboard: bool,
    ) {
        if self.question.as_ref() != Some(question) {
            let remember = match question {
                Question::Secret(request) => request.remember.unwrap_or(false),
                Question::Trust(_) | Question::Touch { .. } => false,
            };
            *self = Self { question: Some(question.clone()), remember, ..Self::default() };
        }
        if std::mem::take(&mut self.wiped) {
            if let Some((_, Some(id))) = self.focused(ui).map(|at| &self.fields[at]) {
                ui.memory_mut(|memory| memory.surrender_focus(*id));
            }
            (self.current, self.ready) = (0, false);
        }
        if keyboard {
            widgets::ignore_held_keys(ui);
        }
        let arrived = !std::mem::replace(&mut self.ready, keyboard) && keyboard;
        let canceled =
            keyboard && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape));
        let answer = match question {
            Question::Touch { key, jump_host } => {
                if touch(ui, key, jump_host.as_deref(), tab) || canceled {
                    scene.actions.push(Action::StopConnecting(tab.connection));
                }
                return;
            }
            Question::Trust(offer) => self
                .trust(ui, scene, tab, offer, arrived)
                .or(canceled.then_some(false))
                .map(runtime::Input::Trust),
            // RuneDesk was locked when it was needed, and nobody sees this while it is.
            Question::Secret(request) if request.saved_but_locked => {
                Some(runtime::Input::Secret(SecretAnswer::UseSaved))
            }
            Question::Secret(request) => self
                .secret(ui, scene, tab, request, (arrived, keyboard))
                .or(canceled.then_some(SecretAnswer::Cancel))
                .map(runtime::Input::Secret),
        };
        if let Some(answer) = answer {
            *self = Self::default();
            scene.actions.push(Action::Send(tab.connection, answer));
        }
    }

    fn trust(
        &mut self,
        ui: &mut Ui,
        scene: &mut Scene,
        tab: &Tab,
        offer: &HostKeyOffer,
        focus: bool,
    ) -> Option<bool> {
        let address = host_port(&offer.key.host, offer.key.port);
        let is_certificate = offer.key.algorithm == CERTIFICATE;
        let key = if is_certificate { "certificate" } else { "key" };
        let known = match &offer.standing {
            Standing::Changed(known) => {
                widgets::heading(ui, &format!("The {key} of {address} has changed"));
                Alert::error(
                    "Someone may be intercepting this connection. It can also mean that the \
                     server was reinstalled. Do not go on unless you know why it changed.",
                )
                .show(ui);
                known.as_slice()
            }
            Standing::New => {
                widgets::heading(ui, &format!("Is this really {address}?"));
                let reason = if is_certificate {
                    "Nobody this computer trusts vouches for the certificate of this server."
                } else {
                    "RuneDesk has not seen this server before."
                };
                let advice = "Compare the fingerprint with one you got from whoever runs it.";
                widgets::note(ui, format!("{reason} {advice}"));
                &[]
            }
            Standing::Unverified => {
                widgets::heading(ui, &format!("Is this really {address}?"));
                widgets::note(
                    ui,
                    "RuneDesk 0.1 knew this server, but did not keep enough of its key to check \
                     it. Compare the fingerprint once more.",
                );
                &[]
            }
        };
        let target = &tab.session.fields;
        if !(offer.key.host.eq_ignore_ascii_case(&target.host) && offer.key.port == target.port) {
            on_the_way(ui, "This server", tab);
        }
        ui.add_space(4.0);
        for known in known {
            fingerprint(ui, "Trusted until now", known);
        }
        let label = if known.is_empty() { "Fingerprint" } else { "Shown now" };
        fingerprint(ui, &format!("{label} ({})", offer.key.algorithm), &offer.fingerprint);
        ui.add_space(4.0);

        let changed = !known.is_empty();
        if changed {
            let reviewed =
                format!("I know why the {key} changed, and the new fingerprint is right");
            ui.add(Toggle::new(&mut self.reviewed, reviewed).style(&Checkbox));
        }
        let mut answer = None;
        ui.horizontal_wrapped(|ui| {
            let trust = if changed {
                let blocked = !self.reviewed;
                let replace = format!("Replace the {key} and connect");
                ui.add(Button::destructive(replace).disabled(blocked))
            } else {
                ui.add(Button::primary("Trust and connect"))
            };
            if trust.clicked() {
                scene.actions.push(Action::Library(Request::TrustHost(offer.key.clone())));
                answer = Some(true);
            }
            if !changed && ui.add(Button::new("Connect once")).clicked() {
                answer = Some(true);
            }
            let cancel = ui.add(Button::new("Cancel"));
            if focus {
                // Nobody trusts a server by pressing Enter too early.
                cancel.request_focus();
            }
            if cancel.clicked() {
                answer = Some(false);
            }
        });
        answer
    }

    fn secret(
        &mut self,
        ui: &mut Ui,
        scene: &mut Scene,
        tab: &Tab,
        request: &SecretRequest,
        (arrived, keyboard): (bool, bool),
    ) -> Option<SecretAnswer> {
        let labels = labels(&request.kind);
        self.fields.resize_with(labels.len(), Default::default);
        let is_key = matches!(request.kind, SecretKind::PrivateKey { .. });
        let mut send = keyboard && !is_key && self.enter(ui);

        let session = request.jump_host.as_deref().unwrap_or(&tab.session);
        widgets::heading(ui, &title(session, &request.kind));
        if let Some(jump_host) = &request.jump_host {
            on_the_way(ui, &jump_host.fields.name, tab);
        }
        if let SecretKind::Prompts { instructions, .. } = &request.kind
            && !instructions.is_empty()
        {
            widgets::note(ui, instructions.clone());
        }
        if let Some(problem) = &request.problem {
            widgets::error(ui, problem.clone());
        }
        let mut answer = None;
        for (index, ((typed, id), (label, visible))) in
            self.fields.iter_mut().zip(&labels).enumerate()
        {
            // A server can ask for two things in the same words.
            let response = ui.push_id(index, |ui| {
                field(ui, label, None, |ui| match (is_key, visible) {
                    (true, _) => typed.lines(ui, label, "Paste the private key"),
                    (false, true) => typed.visible_line(ui, label),
                    (false, false) => typed.line(ui, label, ""),
                })
            });
            *id = Some(response.inner.id);
        }
        let focused = self.focused(ui);
        self.current = focused.unwrap_or(self.current);
        if arrived
            && focused.is_none()
            && let Some((_, Some(id))) = self.fields.get(self.current)
        {
            ui.memory_mut(|memory| memory.request_focus(*id));
        }
        // Only for the session as it is saved now.
        let saved = scene.library.session(&session.id);
        let can_save = scene.vault.unavailable.is_none()
            && saved.is_some_and(|saved| saved.fields.signs_in_like(&session.fields));
        if request.remember.is_some() && can_save {
            let label = match &request.kind {
                SecretKind::Password { credential: Some(name) }
                | SecretKind::PrivateKey { credential: name } => {
                    format!("Save it in the shared login {name}")
                }
                _ => "Remember it on this computer".to_owned(),
            };
            ui.add(Toggle::new(&mut self.remember, label).style(&Checkbox));
        }
        ui.add_space(4.0);
        // A server may well ask for something that can stay empty.
        let optional = matches!(request.kind, SecretKind::Prompts { .. });
        let complete = optional || self.fields.iter().all(|(field, _)| !field.is_empty());
        ui.horizontal_wrapped(|ui| {
            send |= ui.add(Button::primary("Continue").disabled(!complete)).clicked();
            if ui.add(Button::new("Cancel")).clicked() {
                answer = Some(SecretAnswer::Cancel);
            }
        });
        if send && complete {
            let values = self.fields.iter().map(|(field, _)| field.secret()).collect();
            let remember = request.remember.is_some() && can_save && self.remember;
            answer = Some(SecretAnswer::Given { values, remember });
        }
        answer
    }

    /// Which field has the keyboard.
    fn focused(&self, ui: &Ui) -> Option<usize> {
        let focused = ui.memory(|memory| memory.focused())?;
        self.fields.iter().position(|(_, id)| *id == Some(focused))
    }

    /// Enter goes to the next field, and sends the answer from the last one.
    fn enter(&self, ui: &Ui) -> bool {
        let Some(current) = self.focused(ui) else { return false };
        if !ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Enter)) {
            return false;
        }
        match self.fields.get(current + 1) {
            Some((_, Some(next))) => {
                ui.memory_mut(|memory| memory.request_focus(*next));
                false
            }
            _ => true,
        }
    }
}

/// Waits for the device. Returns whether someone gave up.
fn touch(ui: &mut Ui, key: &str, jump_host: Option<&str>, tab: &Tab) -> bool {
    widgets::heading(ui, "Touch your security key");
    if let Some(jump_host) = jump_host {
        on_the_way(ui, jump_host, tab);
    }
    widgets::note(ui, format!("{key} is on a security key. {}", waiting_hint()));
    ui.add_space(4.0);
    ui.add(Button::new("Cancel")).clicked()
}

/// Explains why a question is about another server than the one of the session.
fn on_the_way(ui: &mut Ui, jump_host: &str, tab: &Tab) {
    let target = &tab.session.fields.name;
    widgets::note(ui, format!("{jump_host} is a jump host on the way to {target}."));
}

fn fingerprint(ui: &mut Ui, label: &str, fingerprint: &str) {
    widgets::note(ui, label);
    ui.label(RichText::new(fingerprint).monospace());
}

fn title(session: &Session, kind: &SecretKind) -> String {
    let target = session.fields.target();
    match kind {
        SecretKind::Password { credential: None } => format!("Password for {target}"),
        SecretKind::Password { credential: Some(name) } => format!("Password of {name}"),
        SecretKind::PrivateKey { credential } => format!("Private key of {credential}"),
        SecretKind::Passphrase { key } => format!("Passphrase of {key}"),
        SecretKind::Pin { key } => format!("PIN of the security key for {key}"),
        SecretKind::Prompts { .. } => format!("{} asks", session.fields.host),
    }
}

/// A label for each field, and whether what is typed there may be seen.
fn labels(kind: &SecretKind) -> Vec<(String, bool)> {
    let hidden = |label: &str| vec![(label.to_owned(), false)];
    match kind {
        SecretKind::Password { .. } => hidden("Password"),
        SecretKind::PrivateKey { .. } => hidden("Private key"),
        SecretKind::Passphrase { .. } => hidden("Passphrase"),
        SecretKind::Pin { .. } => hidden("PIN"),
        SecretKind::Prompts { prompts, .. } => {
            let named = |(label, visible): &(String, bool)| {
                let label = if label.is_empty() { "Answer" } else { label.as_str() };
                (label.to_owned(), *visible)
            };
            prompts.iter().map(named).collect()
        }
    }
}
