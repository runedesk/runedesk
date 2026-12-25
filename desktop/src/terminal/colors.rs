//! The terminal's colours, carried over from the Electron version. They stay
//! dark in the light theme too, because programs pick colours for a dark screen.

use alacritty_terminal::Term;
use alacritty_terminal::term::cell::Flags;
pub use alacritty_terminal::vte::ansi::Rgb;
use alacritty_terminal::vte::ansi::{Color, NamedColor};

pub const BACKGROUND: Rgb = rgb(0x13_13_18);
pub const FOREGROUND: Rgb = rgb(0xcf_cd_d6);
pub const CURSOR: Rgb = rgb(0xa3_68_ff);

/// Where the emulator's table keeps the cursor's colour.
pub const CURSOR_INDEX: usize = NamedColor::Cursor as usize;

#[rustfmt::skip]
const NORMAL_AND_BRIGHT: [Rgb; 16] = [
    rgb(0x1c_1c_24), rgb(0xe8_7c_63), rgb(0x7a_db_9c), rgb(0xe6_c5_73),
    rgb(0x7f_a9_eb), rgb(0xd4_9b_ff), rgb(0x7f_d4_eb), rgb(0xcf_cd_d6),
    rgb(0x5d_5c_69), rgb(0xf1_90_7d), rgb(0x9b_e3_b2), rgb(0xf0_d2_87),
    rgb(0x9b_bf_ef), rgb(0xe0_b3_ff), rgb(0x9b_e0_f2), rgb(0xf4_f3_f8),
];

const fn rgb(hex: u32) -> Rgb {
    let [_, r, g, b] = hex.to_be_bytes();
    Rgb { r, g, b }
}

/// A colour by its number in the emulator's table, as programs have set it.
pub fn current<T>(term: &Term<T>, index: usize) -> Rgb {
    term.colors()[index].unwrap_or_else(|| default(index))
}

fn default(index: usize) -> Rgb {
    const DIM_BLACK: usize = NamedColor::DimBlack as usize;
    const DIM_WHITE: usize = NamedColor::DimWhite as usize;
    match index {
        0..16 => NORMAL_AND_BRIGHT[index],
        // The colour cube and the grey ramp every 256-colour terminal has.
        16..232 => {
            let level = |step: usize| if step == 0 { 0 } else { (55 + 40 * step) as u8 };
            let cube = index - 16;
            Rgb { r: level(cube / 36), g: level(cube / 6 % 6), b: level(cube % 6) }
        }
        232..256 => {
            let grey = (8 + 10 * (index - 232)) as u8;
            Rgb { r: grey, g: grey, b: grey }
        }
        DIM_BLACK..=DIM_WHITE => dimmed(NORMAL_AND_BRIGHT[index - DIM_BLACK]),
        _ if index == NamedColor::Background as usize => BACKGROUND,
        CURSOR_INDEX => CURSOR,
        _ if index == NamedColor::DimForeground as usize => dimmed(FOREGROUND),
        _ => FOREGROUND,
    }
}

fn dimmed(color: Rgb) -> Rgb {
    let dim = |channel: u8| (u16::from(channel) * 2 / 3) as u8;
    Rgb { r: dim(color.r), g: dim(color.g), b: dim(color.b) }
}

/// The colours a cell is drawn in: its text, and what is behind it unless that
/// is the terminal's own background.
pub fn of_cell<T>(term: &Term<T>, fg: Color, bg: Color, flags: Flags) -> (Rgb, Option<Rgb>) {
    let resolve = |color: Color| match color {
        Color::Named(name) => current(term, name as usize),
        Color::Indexed(index) => current(term, index.into()),
        Color::Spec(rgb) => rgb,
    };
    // Bold text in one of the eight plain colours uses the bright one.
    let brighter = |color: Color| match color {
        // A program that sets the text colour means bold text as well.
        Color::Named(NamedColor::Foreground) => color,
        Color::Named(name) => Color::Named(name.to_bright()),
        Color::Indexed(index @ 0..8) => Color::Indexed(index + 8),
        Color::Spec(_) | Color::Indexed(_) => color,
    };
    let bold = flags.contains(Flags::BOLD) && !flags.contains(Flags::DIM);
    let mut text = resolve(if bold { brighter(fg) } else { fg });
    if flags.contains(Flags::DIM) {
        text = dimmed(text);
    }
    let plain = bg == Color::Named(NamedColor::Background);
    let mut behind =
        (!plain || term.colors()[NamedColor::Background].is_some()).then(|| resolve(bg));
    if flags.contains(Flags::INVERSE) {
        (text, behind) = (behind.unwrap_or(BACKGROUND), Some(text));
    }
    if flags.contains(Flags::HIDDEN) {
        text = behind.unwrap_or(BACKGROUND);
    }
    (text, behind)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_256_colour_table_matches_xterm() {
        assert_eq!(default(16), rgb(0x00_00_00));
        assert_eq!(default(196), rgb(0xff_00_00));
        assert_eq!(default(110), rgb(0x87_af_d7));
        assert_eq!(default(231), rgb(0xff_ff_ff));
        assert_eq!((default(232), default(255)), (rgb(0x08_08_08), rgb(0xee_ee_ee)));
    }
}
