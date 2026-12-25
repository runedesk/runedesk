//! Typing a secret without leaving copies of it behind.

use egui::{Id, Response, TextEdit, Ui};
use fastframe_ui::{Button, Input};
use zeroize::Zeroizing;

use super::icons::Icon;
use super::widgets;
use crate::librarian::SecretChange;
use crate::vault::Secret;

/// A secret being typed. It is wiped when it is cleared or dropped.
#[derive(Default)]
pub struct SecretField {
    typed: Zeroizing<String>,
    /// Whether a key's lines are readable.
    shown: bool,
    /// Whether the eye of a single line may still be open. egui remembers that
    /// for the place on the screen, whatever is typed there next.
    may_show: bool,
}

impl SecretField {
    pub fn is_empty(&self) -> bool {
        self.typed.is_empty()
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Hides what was typed, in case someone was looking at it.
    pub fn mask(&mut self) {
        (self.shown, self.may_show) = (false, false);
    }

    /// What saving it changes. Blank keeps whatever is saved.
    pub fn change(&self) -> SecretChange {
        if self.is_empty() { SecretChange::Keep } else { SecretChange::Set(self.secret()) }
    }

    pub fn secret(&self) -> Secret {
        Secret::new(self.typed.to_string())
    }

    /// A field for something a server says may be seen.
    pub fn visible_line(&mut self, ui: &mut Ui, label: &str) -> Response {
        let input = Input::new(&mut self.typed).accessibility_label(label);
        let response = input.show(ui).response;
        forget_history(ui, response.id);
        response
    }

    /// A masked field for one line, with an eye to look at it.
    pub fn line(&mut self, ui: &mut Ui, label: &str, hint: &str) -> Response {
        let id = ui.scope_id().with(label);
        if !std::mem::replace(&mut self.may_show, true) {
            // Where the field keeps it. There is no function for that.
            ui.data_mut(|data| data.remove_temp::<bool>(id.with("revealed")));
        }
        let input = Input::new(&mut self.typed).id(id).password().mask_toggle();
        let response = input.placeholder(hint).accessibility_label(label).show(ui).response;
        forget_history(ui, response.id);
        response
    }

    /// A masked field that keeps line breaks, for a private key.
    pub fn lines(&mut self, ui: &mut Ui, label: &str, hint: &str) -> Response {
        let field = TextEdit::multiline(&mut *self.typed)
            .password(!self.shown)
            .desired_rows(4)
            .desired_width(f32::INFINITY)
            .hint_text(hint);
        let response = ui.add(field);
        widgets::set_name(&response, label);
        forget_history(ui, response.id);
        if !self.is_empty() {
            let name = if self.shown { "Hide the key" } else { "Show the key" };
            let button = Button::ghost(name).small().icon(widgets::icon(ui, Icon::Eye));
            if ui.add(button).clicked() {
                self.shown = !self.shown;
            }
        }
        response
    }
}

/// egui remembers what a field held so Ctrl+Z can bring it back, also in the
/// next form that has a field in the same place.
fn forget_history(ui: &Ui, field: Id) {
    if let Some(mut state) = TextEdit::load_state(ui.ctx(), field) {
        state.clear_undoer();
        TextEdit::store_state(ui.ctx(), field, state);
    }
}
