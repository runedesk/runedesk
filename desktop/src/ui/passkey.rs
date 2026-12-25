//! Waiting for a security key or another passkey, in front of everything else.

use egui::{Context, Id, Key, Modifiers, Ui};
use fastframe_ui::{Button, Dialog, Input};
use tokio::task::AbortHandle;

use super::secret_field::SecretField;
use super::widgets::{self, field};
use super::{Action, Purpose, Scene};
use crate::model::Passkey;
use crate::platform::security_key::SecurityKeyError;
use crate::vault::Verified;

/// What the passkey is needed for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Task {
    Verify(Purpose),
    Add { name: String },
}

/// What came of it.
#[derive(Debug)]
pub enum Answer {
    Verified(Verified),
    Made(Passkey),
}

/// Something that is under way until it answers or this is dropped.
pub struct Work {
    /// Tells its answer apart from late ones.
    pub number: u64,
    pub handle: AbortHandle,
}

impl Drop for Work {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

enum Step {
    /// Asks what to call a new passkey.
    Name,
    Waiting(Work),
    /// Asks for the PIN, and says what was wrong with the last one.
    Pin(Option<String>),
    Failed(String),
}

pub struct PasskeyDialog {
    task: Task,
    step: Step,
    pin: SecretField,
    /// The field of this step, once it has the keyboard.
    field: Option<Id>,
}

impl PasskeyDialog {
    pub fn new(task: Task, work: Option<Work>) -> Self {
        let step = work.map_or(Step::Name, Step::Waiting);
        Self { task, step, pin: SecretField::default(), field: None }
    }

    pub fn task(&self) -> &Task {
        &self.task
    }

    pub fn into_task(self) -> Task {
        self.task
    }

    pub fn wait_for(&mut self, work: Work) {
        self.go_to(Step::Waiting(work));
    }

    pub fn is_waiting_for(&self, number: u64) -> bool {
        matches!(&self.step, Step::Waiting(work) if work.number == number)
    }

    pub fn failed(&mut self, problem: SecurityKeyError) {
        self.go_to(match problem {
            SecurityKeyError::PinNeeded => Step::Pin(None),
            wrong @ SecurityKeyError::WrongPin(_) => Step::Pin(Some(wrong.to_string())),
            other => Step::Failed(other.to_string()),
        });
    }

    fn go_to(&mut self, step: Step) {
        self.step = step;
        self.pin.clear();
        self.field = None;
    }

    pub fn mask_secrets(&mut self) {
        self.pin.mask();
    }

    pub fn show(&mut self, ctx: &Context, scene: &mut Scene) {
        let title = match &self.task {
            Task::Verify(purpose) => purpose.reason(),
            Task::Add { .. } => "Add a passkey or security key",
        };
        let instead = matches!(self.task, Task::Verify(_)) && scene.system_verifies;
        let complete = match (&self.step, &self.task) {
            (Step::Name, Task::Add { name }) => !name.trim().is_empty(),
            (Step::Pin(_), _) => !self.pin.is_empty(),
            _ => true,
        };
        let next = match self.step {
            Step::Name | Step::Pin(_) => Some("Continue"),
            Step::Failed(_) => Some("Try again"),
            Step::Waiting(_) => None,
        };
        let mut open = true;
        let (mut go_on, mut cancel, mut by_system) = (false, false, false);
        let buttons = |ui: &mut Ui| {
            // The footer runs from right to left.
            if let Some(next) = next {
                go_on = ui.add(Button::primary(next).disabled(!complete)).clicked();
            }
            cancel = ui.add(Button::new("Cancel")).clicked();
            if instead {
                let label =
                    if cfg!(windows) { "Use Windows Hello" } else { "Use the system password" };
                by_system = ui.add(Button::ghost(label)).clicked();
            }
        };
        let dialog = Dialog::new("passkey").title(title).width(460.0).footer(buttons);
        let mut entered = false;
        dialog.show(ctx, &mut open, |ui| entered = self.step(ui));
        if by_system {
            scene.actions.push(Action::VerifyBySystem);
        } else if cancel || !open {
            scene.actions.push(Action::ClosePasskeyDialog);
        } else if complete && (go_on || entered) {
            let pin = matches!(self.step, Step::Pin(_)).then(|| self.pin.secret());
            scene.actions.push(Action::AskPasskey(pin));
        }
    }

    /// Returns whether someone pressed Enter in its field.
    fn step(&mut self, ui: &mut Ui) -> bool {
        widgets::ignore_held_keys(ui);
        let focused = ui.memory(|memory| memory.focused());
        let entered = self.field.is_some()
            && self.field == focused
            && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Enter));
        let field = match (&self.step, &mut self.task) {
            (Step::Name, Task::Add { name }) => {
                let kinds = if cfg!(windows) {
                    "Use a security key such as a YubiKey, Windows Hello or your phone."
                } else {
                    "Use a security key such as a YubiKey."
                };
                widgets::note(ui, format!("It can then unlock RuneDesk. {kinds}"));
                let input = |ui: &mut Ui| {
                    let input = Input::new(name).accessibility_label("Passkey name");
                    input.placeholder("Such as: YubiKey on my key ring").show(ui).response
                };
                field(ui, "Name", None, input)
            }
            (Step::Pin(problem), _) => {
                if let Some(problem) = problem {
                    widgets::error(ui, problem.as_str());
                }
                let pin = &mut self.pin;
                field(ui, "PIN of the security key", None, |ui| pin.line(ui, "PIN", ""))
            }
            (Step::Failed(problem), _) => {
                widgets::error(ui, problem.as_str());
                return false;
            }
            (Step::Waiting(_) | Step::Name, _) => {
                widgets::note(ui, format!("Touch your security key. {}", waiting_hint()));
                return false;
            }
        };
        if self.field.is_none() {
            field.request_focus();
            self.field = widgets::is_on_top(ui).then_some(field.id);
        }
        entered
    }
}

/// How someone notices that a security key waits for them.
pub fn waiting_hint() -> &'static str {
    if cfg!(windows) {
        "Windows asks for it in a window of its own."
    } else {
        "It blinks while it waits."
    }
}
