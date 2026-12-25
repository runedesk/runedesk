//! A dialog that asks for one name.

use egui::{Context, Id, Key, Modifiers, Ui};
use fastframe_ui::{Button, Dialog, Input};

use super::widgets::{self, field};

/// What a dialog says that asks for a name.
pub struct Question<'a> {
    pub title: String,
    pub save: &'a str,
    /// What the field is called for a screen reader.
    pub label: &'a str,
    /// Shown while the field is empty.
    pub hint: &'a str,
}

pub enum Answer {
    Waiting,
    Canceled,
    /// What was typed, without spaces around it.
    Named(String),
}

#[derive(Default)]
pub struct NameForm {
    name: String,
    problem: Option<&'static str>,
    /// The field for the name, once it has the keyboard.
    field: Option<Id>,
}

impl NameForm {
    pub fn new(name: String) -> Self {
        Self { name, ..Self::default() }
    }

    /// Says why the name cannot be used. The dialog has to stay open.
    pub fn reject(&mut self, problem: &'static str) {
        self.problem = Some(problem);
    }

    pub fn show(&mut self, ctx: &Context, question: Question) -> Answer {
        let mut open = true;
        let (mut go, mut cancel, mut entered) = (false, false, false);
        let buttons = |ui: &mut Ui| {
            // The footer runs from right to left.
            go = ui.add(Button::primary(question.save)).clicked();
            cancel = ui.add(Button::new("Cancel")).clicked();
        };
        let dialog = Dialog::new("name").title(question.title).width(420.0).footer(buttons);
        dialog.show(ctx, &mut open, |ui| {
            widgets::ignore_held_keys(ui);
            entered = self.field.is_some_and(|field| ui.memory(|memory| memory.has_focus(field)))
                && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Enter));
            let name = field(ui, "Name", self.problem, |ui| {
                Input::new(&mut self.name)
                    .accessibility_label(question.label)
                    .placeholder(question.hint)
                    .select_all(self.field.is_none())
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
        if go || entered {
            Answer::Named(self.name.trim().to_owned())
        } else if cancel || !open {
            Answer::Canceled
        } else {
            Answer::Waiting
        }
    }
}
