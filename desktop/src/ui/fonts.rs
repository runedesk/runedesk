//! Which font the terminals have, and which ones they could have.

use egui::Ui;

use super::widgets;
use crate::model::BUILT_IN_FONT;
use crate::platform::fonts::Found;

#[derive(Default)]
pub struct Fonts {
    /// The font that someone chose, once the library has said so.
    wanted: Option<String>,
    /// The other fonts of this computer that a terminal can have.
    names: Vec<String>,
    is_missing: bool,
}

impl Fonts {
    /// Returns whether somebody has to look for this font.
    pub fn want(&mut self, name: &str) -> bool {
        let is_new = self.wanted.as_deref() != Some(name);
        if is_new {
            self.wanted = Some(name.to_owned());
        }
        is_new
    }

    /// Returns what to draw with, unless someone has chosen another font meanwhile.
    pub fn receive(&mut self, wanted: &str, mut found: Found) -> Option<Found> {
        if self.wanted.as_deref() != Some(wanted) {
            return None;
        }
        self.names = std::mem::take(&mut found.names);
        self.is_missing = wanted != BUILT_IN_FONT && found.wanted.is_none();
        Some(found)
    }

    pub fn show(&self, ui: &mut Ui, font: &mut String) {
        let mut names = vec![BUILT_IN_FONT.to_owned()];
        names.extend(self.names.iter().cloned());
        // One that is not here stays the choice until someone makes another.
        if !names.contains(font) {
            names.push(font.clone());
        }
        let missing = self.is_missing.then(|| {
            format!("{font} is not installed or cannot be drawn. {BUILT_IN_FONT} takes its place.")
        });
        widgets::select(ui, "Font", font, names.into_iter().map(|name| (name.clone(), name)));
        if let Some(missing) = missing {
            widgets::note(ui, missing);
        }
    }
}
