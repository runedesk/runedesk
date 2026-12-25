//! The fonts that are installed on this computer. The terminal can use those whose
//! letters all have the same width.

use std::collections::BTreeSet;

use egui::FontData;
use egui::epaint::text::VariationCoords;
use fastframe_fonts::{LocalFont, Weight};
use fontdb::{Database, Family, Query};

use crate::model::BUILT_IN_FONT;

/// Fonts that hold nothing but symbols. Prompts use them next to the one for the text.
const SYMBOLS: [&str; 2] = ["Symbols Nerd Font Mono", "Symbols Nerd Font"];

/// Looks at every font on this computer, which takes a moment.
pub type FindFonts = fn(wanted: &str) -> Found;

/// What a terminal can use of the fonts here.
#[derive(Debug, Default)]
pub struct Found {
    /// Every font for text, in alphabetical order, without the built-in one.
    pub names: Vec<String>,
    /// The regular and the bold cut of the font that someone wants. Absent if it is the
    /// built-in one, if it is not installed, or if RuneDesk cannot draw it.
    pub wanted: Option<[FontData; 2]>,
    pub symbols: Option<FontData>,
}

pub fn find(wanted: &str) -> Found {
    let mut fonts = Database::new();
    fonts.load_system_fonts();
    among(&fonts, wanted)
}

fn among(fonts: &Database, wanted: &str) -> Found {
    let names: BTreeSet<&str> = fonts
        .faces()
        .filter(|face| face.monospaced)
        .filter_map(|face| face.families.first())
        .map(|(name, _)| name.as_str())
        .filter(|name| *name != BUILT_IN_FONT && !SYMBOLS.contains(name))
        .collect();
    Found {
        wanted: names.contains(wanted).then(|| text(fonts, wanted)).flatten(),
        names: names.into_iter().map(str::to_owned).collect(),
        symbols: SYMBOLS.iter().find_map(|name| read(fonts, name, Weight::Regular)),
    }
}

fn text(fonts: &Database, name: &str) -> Option<[FontData; 2]> {
    let regular = read(fonts, name, Weight::Regular)?;
    // Without letters it is of no use. egui would panic over one that it cannot read, but
    // such a file never gets into the list.
    LocalFont::from_bytes(regular.bytes().to_vec(), regular.index).ok()?;
    Some([regular, read(fonts, name, Weight::Bold)?])
}

/// The cut that comes closest to this weight.
fn read(fonts: &Database, name: &str, weight: Weight) -> Option<FontData> {
    let families = [Family::Name(name)];
    let wanted = fontdb::Weight(weight.value() as u16);
    let face = fonts.query(&Query { families: &families, weight: wanted, ..Query::default() })?;
    let (bytes, index) = fonts.with_face_data(face, |bytes, index| (bytes.to_vec(), index))?;
    let mut font = FontData::from_owned(bytes);
    font.index = index;
    // Some fonts have all weights in one file. For the others this changes nothing.
    font.tweak.coords = VariationCoords::new([(b"wght", weight.value())]);
    Some(font)
}

#[cfg(test)]
mod tests {
    use egui::FontDefinitions;

    use super::*;

    fn with(fonts: impl IntoIterator<Item = Vec<u8>>) -> Database {
        let mut database = Database::new();
        fonts.into_iter().for_each(|font| database.load_font_data(font));
        database
    }

    /// A font for terminals that comes with egui.
    fn hack() -> Vec<u8> {
        FontDefinitions::default().font_data["Hack"].bytes().to_vec()
    }

    #[test]
    fn only_fonts_with_letters_of_one_width_are_offered() {
        let assets = concat!(env!("CARGO_MANIFEST_DIR"), "/assets/fonts/");
        let own = ["Geist-Variable.ttf", "GeistMono-Variable.ttf"];
        let own = own.map(|name| std::fs::read(format!("{assets}{name}")).unwrap());
        let fonts = with(own.into_iter().chain([hack()]));
        assert_eq!(among(&fonts, "Hack").names, ["Hack"]);
        assert!(among(&fonts, "Hack").wanted.is_some());
        for other in ["Geist", BUILT_IN_FONT, "Comic Sans MS"] {
            assert!(among(&fonts, other).wanted.is_none(), "{other}");
        }
    }

    #[test]
    fn a_font_without_letters_is_not_used() {
        let mut font = hack();
        let table = font.windows(4).position(|tag| tag == b"cmap").unwrap();
        font[table..table + 4].copy_from_slice(b"gone");
        let found = among(&with([font]), "Hack");
        assert_eq!(found.names, ["Hack"]);
        assert!(found.wanted.is_none());
    }

    #[test]
    fn a_damaged_file_is_not_offered() {
        let mut font = hack();
        font[..4].copy_from_slice(b"gone");
        let found = among(&with([font]), "Hack");
        assert!(found.names.is_empty() && found.wanted.is_none());
    }

    /// Every Windows has this one.
    #[cfg(windows)]
    #[test]
    fn a_font_of_this_computer_is_found_in_two_cuts() {
        let found = find("Consolas");
        assert!(found.names.contains(&"Consolas".to_owned()), "{:?}", found.names);
        let [regular, bold] = found.wanted.unwrap();
        assert_ne!(regular.bytes(), bold.bytes());
    }
}
