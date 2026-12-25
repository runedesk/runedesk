//! What RuneDesk shows while it is locked, until someone has shown that it is them. It names
//! no session, no server and nothing else from the library.

use egui::{Align, Context, Layout, RichText, Ui};
use fastframe_ui::{AlertDialog, AlertDialogAction, Button, TextRole, tokens};

use super::icons::Icon;
use super::widgets;
use super::{Action, Scene};

/// When it asks without anyone clicking.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum AsksItself {
    #[default]
    Never,
    /// The prompt of the system belongs to a window, so that has to be there first.
    OnceShown,
    Now,
}

#[derive(Default)]
pub struct LockScreen {
    asks_itself: AsksItself,
    /// Whether the system's own prompt is open.
    is_asking: bool,
    /// Why it did not open the last time.
    problem: Option<String>,
    confirm_start_over: bool,
    /// Whether the library is forgetting its secrets.
    is_starting_over: bool,
}

impl LockScreen {
    /// For when RuneDesk opens. It asks once by itself, and after that only when
    /// someone wants it to.
    pub fn at_start() -> Self {
        Self { asks_itself: AsksItself::OnceShown, ..Self::default() }
    }

    /// Whether it is time to ask by itself. It says so once.
    pub fn takes_its_turn(&mut self) -> bool {
        let is_time = self.asks_itself == AsksItself::Now;
        if is_time {
            self.asks_itself = AsksItself::Never;
        }
        is_time
    }

    pub fn asking(&mut self) {
        self.is_asking = true;
        self.problem = None;
    }

    pub fn answered(&mut self) {
        self.is_asking = false;
    }

    pub fn failed(&mut self, problem: String) {
        self.problem = Some(problem);
    }

    /// Whether the way out was what failed.
    pub fn start_over_failed(&mut self, problem: &str) -> bool {
        let is_ours = std::mem::take(&mut self.is_starting_over);
        if is_ours {
            self.failed(problem.to_owned());
        }
        is_ours
    }

    /// `is_covered` says whether a dialog is in front of it.
    pub fn show(&mut self, ui: &mut Ui, scene: &mut Scene, is_covered: bool) {
        egui::CentralPanel::default().show(ui, |ui| {
            widgets::ignore_held_keys(ui);
            ui.add_space((ui.available_height() * 0.28).min(180.0));
            widgets::column(ui, 420.0, |ui| {
                ui.with_layout(Layout::top_down(Align::Center), |ui| {
                    self.content(ui, scene, is_covered);
                });
            });
        });
        if self.asks_itself == AsksItself::OnceShown {
            self.asks_itself = AsksItself::Now;
            ui.ctx().request_repaint();
        }
    }

    fn content(&mut self, ui: &mut Ui, scene: &mut Scene, is_covered: bool) {
        ui.spacing_mut().item_spacing.y = 10.0;
        ui.add(Icon::Lock.image(tokens(ui.ctx()).muted_foreground, 36.0));
        let font = TextRole::Title2.font_id(ui.ctx());
        ui.label(RichText::new("RuneDesk is locked").font(font));
        if scene.workspace.tabs().iter().any(|tab| tab.state.is_live()) {
            widgets::note(ui, "Open connections keep running.");
        }
        ui.add_space(6.0);
        let unlock = ui.add(Button::primary("Unlock").disabled(self.is_asking));
        if unlock.clicked() {
            scene.actions.push(Action::Unlock);
        }
        if !is_covered && ui.memory(|memory| memory.focused().is_none()) {
            unlock.request_focus();
        }
        // The way out says why nothing can unlock it.
        if let Some(problem) = &self.problem
            && scene.system_problem != Some(problem)
        {
            widgets::error(ui, problem.as_str());
        }
        if let Some(reason) = scene.system_problem {
            ui.add_space(10.0);
            let what = if scene.library.passkeys.is_empty() {
                "Nothing can unlock it for now."
            } else {
                "Only a passkey can unlock it for now."
            };
            widgets::note(ui, format!("{what} {reason}"));
            if ui.add(Button::new("Forget all secrets…").small()).clicked() {
                self.confirm_start_over = true;
            }
        }
    }

    /// Comes after everything else, so focus returns where it was.
    pub fn dialogs(&mut self, ctx: &Context, scene: &mut Scene) {
        let answer = AlertDialog::new("forget-secrets")
            .title("Forget every saved secret?")
            .description(
                "This is for when nothing can unlock RuneDesk any more, such as after losing \
                 your only passkey. It deletes all saved passwords, passphrases and private \
                 keys, and the list of passkeys. It also ends every open session and turns this \
                 lock off. Your sessions stay in the list, and ask for their secrets again. This \
                 cannot be undone.",
            )
            .confirm()
            .destructive()
            .ok_text("Forget all secrets")
            .show(ctx, &mut self.confirm_start_over);
        if answer.action == Some(AlertDialogAction::Ok) {
            self.is_starting_over = true;
            scene.actions.push(Action::ForgetSecrets);
        }
    }

    pub fn has_dialog(&self) -> bool {
        self.confirm_start_over
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_asks_by_itself_only_once_there_is_a_window_to_ask_in() {
        assert!(!LockScreen::at_start().takes_its_turn(), "nothing is drawn yet");
        let mut drawn = LockScreen { asks_itself: AsksItself::Now, ..LockScreen::default() };
        assert!(drawn.takes_its_turn() && !drawn.takes_its_turn());
    }
}
