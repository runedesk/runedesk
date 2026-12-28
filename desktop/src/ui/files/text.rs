//! The text of a file on a server, to read it, change it and save it there.

use egui::text::{CCursor, CCursorRange};
use egui::text_edit::TextEditState;
use egui::{Context, Frame, Margin, RichText, ScrollArea, Stroke, TextEdit, Ui};
use fastframe_ui::{AlertDialog, AlertDialogAction, Button, Dialog as Window, tokens};

use super::dialogs::Wish;
use super::markdown::{self, Page};
use crate::files::{Contents, Preview, RemotePath, Ticket, Work};
use crate::ui::keys::{self, Command, Place};
use crate::ui::widgets;
use crate::workspace::TabId;

/// How wide it is on a large window.
const WIDE: f32 = 1000.0;
/// What the window needs for everything but the text.
const AROUND: f32 = 230.0;
/// What the buttons above a Markdown file need.
const SWITCH: f32 = 36.0;

pub struct TextForm {
    file: RemotePath,
    /// What the file has in it on the server, as far as RuneDesk knows.
    saved: Contents,
    text: String,
    style: Style,
    /// Whether the file may be on another server than the one that is connected now.
    is_from_elsewhere: bool,
    /// How a Markdown file looks.
    page: Option<Page>,
    /// Why nobody can change it here.
    read_only: Option<&'static str>,
    is_changed: bool,
    was_saved: bool,
    problem: Option<String>,
    question: Option<Question>,
    /// What is on its way to the server.
    sent: Option<(Ticket, Contents)>,
    /// Whether it has not been drawn yet.
    is_new: bool,
    wants_keyboard: bool,
}

/// What someone has to answer before this goes on.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Question {
    Discard,
    /// The file is not what it was when it was opened.
    Replace,
    /// Whether it belongs on this server at all.
    SaveHere,
}

/// What the text of a file does not show, but has to keep.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Style {
    /// Some programs on Windows start a file with it.
    has_mark: bool,
    /// Whether each line ends like on Windows. If only some do, they stay in the text.
    has_returns: bool,
}

const MARK: char = '\u{feff}';

impl Style {
    fn read(contents: &str) -> (Self, String) {
        let text = contents.strip_prefix(MARK);
        let has_mark = text.is_some();
        let text = text.unwrap_or(contents);
        let returns = text.matches("\r\n").count();
        let has_returns = returns > 0 && returns == text.matches('\n').count();
        let text = if has_returns { text.replace("\r\n", "\n") } else { text.to_owned() };
        (Self { has_mark, has_returns }, text)
    }

    fn write(self, text: &str) -> Contents {
        let mut contents = String::new();
        if self.has_mark {
            contents.push(MARK);
        }
        if self.has_returns {
            contents += &text.replace('\n', "\r\n");
        } else {
            contents += text;
        }
        Contents(contents.into_bytes())
    }
}

impl TextForm {
    pub fn new(preview: Preview) -> Self {
        let Preview { file, contents, is_cut } = preview;
        let is_text = std::str::from_utf8(&contents.0).is_ok();
        let read_only = match (is_cut, is_text) {
            (true, _) => Some("This is only the start of the file. Download it to see the rest."),
            // Saving would replace what is shown as �.
            (_, false) => Some("This file is not in UTF-8, so it can only be read here."),
            _ => None,
        };
        let (style, text) = Style::read(&String::from_utf8_lossy(&contents.0));
        Self {
            page: Page::of(&file, &text),
            file,
            saved: contents,
            text,
            style,
            is_from_elsewhere: false,
            read_only,
            is_changed: false,
            was_saved: false,
            problem: None,
            question: None,
            sent: None,
            is_new: true,
            wants_keyboard: true,
        }
    }

    pub fn is_changed(&self) -> bool {
        self.is_changed
    }

    /// Whether changes would be lost now. Then it asks about that first.
    pub fn has_to_stay(&mut self) -> bool {
        if self.is_changed {
            self.question.get_or_insert(Question::Discard);
        }
        self.is_changed
    }

    pub fn is_waiting_for(&self, ticket: Ticket) -> bool {
        self.sent.as_ref().is_some_and(|(sent, _)| *sent == ticket)
    }

    pub fn wait_for(&mut self, ticket: Ticket) {
        self.sent = Some((ticket, self.style.write(&self.text)));
    }

    /// Everything that was sent is on the server. Someone may have gone on typing.
    pub fn arrived(&mut self) {
        if let Some((_, contents)) = self.sent.take() {
            self.saved = contents;
            self.was_saved = true;
            self.is_from_elsewhere = false;
            self.compare();
        }
    }

    pub fn failed(&mut self, reason: String) {
        self.sent = None;
        self.problem = Some(reason);
    }

    pub fn ask_to_replace(&mut self) {
        self.sent = None;
        self.question = Some(Question::Replace);
    }

    /// Nobody knows any more what became of what was sent.
    pub fn disconnected(&mut self) {
        self.sent = None;
    }

    /// The session leads to another server now, or signs in there as somebody else.
    pub fn moved(&mut self) {
        self.is_from_elsewhere = true;
        // An open question was about the file over there.
        self.question = None;
    }

    fn compare(&mut self) {
        self.is_changed = self.style.write(&self.text) != self.saved;
    }

    pub fn name(&self) -> String {
        self.file.name().map_or_else(String::new, |name| name.to_string())
    }

    pub fn take_keyboard(&mut self) {
        self.wants_keyboard = true;
    }

    pub fn show(&mut self, ctx: &Context, tab: TabId) -> Wish {
        match self.question {
            Some(question) => self.ask(ctx, question),
            None => self.edit(ctx, tab),
        }
    }

    fn ask(&mut self, ctx: &Context, question: Question) -> Wish {
        let name = self.name();
        let dialog = match question {
            Question::Discard => AlertDialog::new("discard-text")
                .title("Discard your changes?")
                .description(format!("What you changed in {name} has not been saved."))
                .ok_text("Discard")
                .cancel_text("Keep editing"),
            Question::Replace => AlertDialog::new("replace-text")
                .title(format!("{name} has changed on the server"))
                .description(
                    "Someone or something wrote to it, moved it or deleted it after you opened \
                     it. If you save, the file has your text and nothing else.",
                )
                .ok_text("Save anyway")
                .cancel_text("Keep editing"),
            Question::SaveHere => AlertDialog::new("save-text-here")
                .title(format!("Save {name} on this server?"))
                .description(
                    "The session has changed since you opened the file, so it may be from \
                     another server. If you save, the file in the same place here has your text \
                     and nothing else.",
                )
                .ok_text("Save here")
                .cancel_text("Keep editing"),
        };
        widgets::ignore_stray_enter(ctx);
        let mut open = true;
        let answer = dialog.confirm().destructive().show(ctx, &mut open).action;
        if answer.is_some() || !open {
            self.question = None;
            self.wants_keyboard = true;
        }
        match (answer, question) {
            (Some(AlertDialogAction::Ok), Question::Discard) => Wish::Close,
            (Some(AlertDialogAction::Ok), Question::Replace | Question::SaveHere) => {
                self.save(None)
            }
            _ => Wish::Stay,
        }
    }

    fn edit(&mut self, ctx: &Context, tab: TabId) -> Wish {
        let screen = ctx.content_rect().size();
        let (is_editable, is_sent) = (self.read_only.is_none(), self.sent.is_some());
        let can_save = self.is_changed && !is_sent;
        let keys = keys::pressed(ctx, Place::Text);
        let mut save = can_save && keys.contains(&Command::Save);
        let mut turn = keys.contains(&Command::Preview);
        let (mut open, mut close) = (true, false);
        let state = match (self.is_changed, self.was_saved) {
            (true, _) => "Not saved",
            (false, true) => "Saved",
            (false, false) => "",
        };
        // The footer runs from right to left.
        let buttons = |ui: &mut Ui| {
            if is_editable {
                let button = Button::primary("Save").loading(is_sent).disabled(!can_save);
                save |= widgets::with_key(ui.add(button), Command::Save).clicked();
            }
            close = ui.add(Button::new("Close")).clicked();
            ui.label(RichText::new(state).size(12.0).color(tokens(ui.ctx()).muted_foreground));
        };
        let window = Window::new("file-text")
            .title(self.name())
            .width((screen.x - 80.0).min(WIDE))
            .footer(buttons);
        let around = AROUND + if self.page.is_some() { SWITCH } else { 0.0 };
        let height = (screen.y - around).max(120.0);
        window.show(ctx, &mut open, |ui| {
            if let Some(reason) = self.read_only {
                widgets::note(ui, reason);
            }
            if let Some(problem) = &self.problem {
                widgets::error(ui, problem.as_str());
            }
            // Undo belongs to this text even when another window has one too.
            ui.push_id(tab, |ui| {
                if let Some(page) = &self.page {
                    turn |= markdown::switch(ui, page);
                    if let Some(note) = page.note() {
                        widgets::note(ui, note);
                    }
                }
                self.field(ui, height);
            });
        });
        if turn && let Some(page) = &mut self.page {
            page.turn(&self.text);
            self.wants_keyboard = !page.is_shown();
        }
        if save && self.is_from_elsewhere {
            self.question = Some(Question::SaveHere);
            return Wish::Stay;
        }
        if save {
            return self.save(Some(self.saved.clone()));
        }
        if !close && open {
            return Wish::Stay;
        }
        if !self.is_changed {
            return Wish::Close;
        }
        self.question = Some(Question::Discard);
        Wish::Stay
    }

    fn field(&mut self, ui: &mut Ui, height: f32) {
        let theme = tokens(ui.ctx());
        // Around the part that scrolls, so that it stays in place.
        let frame = Frame::new()
            .fill(theme.background)
            .stroke(Stroke::new(1.0, theme.border))
            .corner_radius(8);
        frame.show(ui, |ui| match &mut self.page {
            Some(page) if page.is_shown() => page.show(ui, &self.text, height),
            _ => {
                ScrollArea::vertical().max_height(height).show(ui, |ui| self.lines(ui, height));
            }
        });
    }

    fn lines(&mut self, ui: &mut Ui, height: f32) {
        let margin = Margin::symmetric(10, 8);
        // As many as fit, so that a short text has nothing to scroll.
        let inside = height - f32::from(margin.top + margin.bottom);
        let rows = (inside / ui.text_style_height(&egui::TextStyle::Monospace)) as usize;
        let mut unchanged = self.text.as_str();
        let is_editable = self.read_only.is_none();
        let field = if is_editable {
            // Tab is part of a text that someone changes.
            TextEdit::multiline(&mut self.text).code_editor()
        } else {
            // It can be selected and copied. Tab leads on to the button.
            TextEdit::multiline(&mut unchanged).code_editor().lock_focus(false)
        };
        let field = field.frame(Frame::new().inner_margin(margin));
        let field = ui.add(field.desired_rows(rows).desired_width(f32::INFINITY));
        widgets::set_name(&field, "Text of the file");
        if std::mem::take(&mut self.is_new) {
            // Otherwise Undo would bring back the file that was open before. The text starts
            // at its beginning.
            let mut state = TextEditState::default();
            state.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(0))));
            state.store(ui.ctx(), field.id);
        }
        if self.wants_keyboard && widgets::is_on_top(ui) {
            self.wants_keyboard = false;
            if is_editable {
                field.request_focus();
            }
        }
        // egui also says so when a text that cannot be changed has ignored a key.
        if is_editable && field.changed() {
            self.problem = None;
            self.compare();
        }
    }

    /// Saves the text if the file still is what it was `before`, or in any case.
    fn save(&mut self, before: Option<Contents>) -> Wish {
        self.problem = None;
        let contents = self.style.write(&self.text);
        Wish::Change(Work::Save { file: self.file.clone(), contents, before }, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_goes_back_the_way_it_came() {
        for (contents, text) in [
            ("", ""),
            ("a\nb\n", "a\nb\n"),
            ("a\r\nb\r\n", "a\nb\n"),
            ("\u{feff}a\r\nb", "a\nb"),
            ("\u{feff}", ""),
            // Nobody could tell later which lines had them.
            ("a\r\nb\n", "a\r\nb\n"),
            ("a\rb", "a\rb"),
        ] {
            let (style, read) = Style::read(contents);
            assert_eq!(read, text, "{contents:?}");
            assert_eq!(style.write(&read).0, contents.as_bytes(), "{contents:?}");
        }
    }
}
