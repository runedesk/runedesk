//! The drawer beside a terminal. It shows one tool of its connection at a time.

use egui::{Align, Layout, Rect, Ui, vec2};

use super::icons::Icon;
use super::keys::Command;
use super::widgets;

const BAR: f32 = 32.0;

/// What the drawer can show.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tool {
    #[default]
    Files,
    Forwards,
}

impl Tool {
    pub const ALL: [Self; 2] = [Self::Files, Self::Forwards];

    pub fn name(self) -> &'static str {
        match self {
            Self::Files => "Files",
            Self::Forwards => "Forwarding",
        }
    }

    pub fn icon(self) -> Icon {
        match self {
            Self::Files => Icon::Folder,
            Self::Forwards => Icon::Forward,
        }
    }
}

/// The top of the drawer, with buttons for what it shows. Returns whether
/// someone closes it.
pub fn title(ui: &mut Ui, title: &str, buttons: impl FnOnce(&mut Ui)) -> bool {
    bar(ui, |ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let close =
            widgets::icon_button(ui, Icon::Close, "Close the drawer", Some(Command::Drawer));
        buttons(ui);
        left(ui, |ui| widgets::subheading(ui, title));
        close.clicked()
    })
}

/// One line that starts at its right end, because buttons come first there.
pub fn bar<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let size = vec2(ui.available_width(), BAR);
    ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Center), add).inner
}

/// What the buttons in a [`bar`] leave, from its left end.
pub fn left<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.with_layout(Layout::left_to_right(Align::Center), add).inner
}

/// Whether the control with the keyboard is in this area, which was just drawn.
/// `None` if there is no such control, or if it is in a menu of the area.
pub fn has_keyboard(ui: &Ui, area: Rect) -> Option<bool> {
    let control = ui.memory(|memory| memory.focused())?;
    // `read_response` could take the keyboard away from it.
    ui.ctx().viewport(|viewport| match viewport.this_pass.widgets.get(control) {
        Some(control) if control.layer_id != ui.layer_id() => None,
        Some(control) => Some(area.contains_rect(control.rect)),
        None => Some(false),
    })
}
