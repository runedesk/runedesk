//! RuneDesk's colours and typefaces, carried over from the Electron version.

use std::sync::Arc;

use egui::epaint::text::VariationCoords;
use egui::{Color32, Context, FontData, FontDefinitions, FontFamily, Rgba, ThemePreference};
use fastframe_fonts::{FontSetup, LocalFont, Monospace, Weight};
use fastframe_ui::{BaseColors, Colors, Look, set_look};

use super::icons::Icon;
use crate::model::{Accent, Protocol, Settings, Theme};
use crate::platform::fonts::Found;

const GEIST: &[u8] = include_bytes!("../../assets/fonts/Geist-Variable.ttf");
const GEIST_MONO: &[u8] = include_bytes!("../../assets/fonts/GeistMono-Variable.ttf");
/// Smaller text cannot be read, and larger leaves no room for a line of it.
const TERMINAL_SIZES: std::ops::RangeInclusive<f32> = 8.0..=28.0;

/// Over the cells of a selection. Behind the text, like the two below.
pub const TERMINAL_SELECTION: Color32 = Color32::from_rgba_premultiplied(57, 36, 89, 89);
/// Over text the search found, and over the match in view.
pub const TERMINAL_FOUND: Color32 = Color32::from_rgba_premultiplied(69, 59, 34, 77);
pub const TERMINAL_CURRENT: Color32 = Color32::from_rgba_premultiplied(138, 118, 69, 153);

/// How much of the accent colour is behind the selected row of a list.
pub const SELECTED_ROW: f32 = 0.16;

/// The typeface of the terminals. Everything else keeps the one of RuneDesk.
pub fn terminal_font(bold: bool) -> FontFamily {
    FontFamily::Name(if bold { "terminal-bold" } else { "terminal" }.into())
}

/// Has the terminals use what was found, and the typeface of RuneDesk for the rest.
pub fn set_fonts(ctx: &Context, found: Found) {
    let mut fonts = fonts(found);
    fastframe_text::detect().apply_to(&mut fonts);
    ctx.set_fonts(fonts);
}

/// The size of the text in a terminal that was zoomed by `zoom` points.
pub fn terminal_size(settings: &Settings, zoom: i8) -> f32 {
    let size = settings.terminal_font_size + f32::from(zoom);
    size.clamp(*TERMINAL_SIZES.start(), *TERMINAL_SIZES.end())
}

/// How far a terminal can be zoomed until the text no longer changes.
pub fn terminal_zooms(settings: &Settings) -> std::ops::RangeInclusive<i8> {
    let base = settings.terminal_font_size;
    let (smallest, largest) = (TERMINAL_SIZES.start() - base, TERMINAL_SIZES.end() - base);
    (smallest.ceil() as i8).min(0)..=(largest.floor() as i8).max(0)
}

/// Prepares a new window: fonts, icons and the defaults egui should not apply.
/// Call once, then [`apply`] whenever the appearance settings change.
pub fn install(ctx: &Context) {
    set_fonts(ctx, Found::default());
    egui_extras::install_image_loaders(ctx);
    fastframe_icons::install::<Icon>(ctx);
    ctx.options_mut(|options| {
        // Both belong to the terminal: Ctrl+Q resumes output, and Ctrl with
        // plus or minus zooms a single pane.
        options.quit_shortcuts.clear();
        options.zoom_with_keyboard = false;
    });
}

pub fn apply(ctx: &Context, accent: Accent, theme: Theme) {
    let theme_colors =
        fastframe_ui::Theme::new("RuneDesk", colors(accent, false), colors(accent, true));
    set_look(ctx, Look::fastframe().with_theme(theme_colors).egui_visuals(true));
    ctx.set_theme(match theme {
        Theme::Dark => ThemePreference::Dark,
        Theme::Light => ThemePreference::Light,
        Theme::System => ThemePreference::System,
    });
    // Replacing the look also replaced the text rendering set for each theme.
    let rendering = fastframe_text::detect();
    ctx.all_styles_mut(|style| rendering.apply_to_visuals(&mut style.visuals));
}

fn fonts(found: Found) -> FontDefinitions {
    let mono = |weight: Weight| {
        let mut data = FontData::from_static(GEIST_MONO);
        data.tweak.coords = VariationCoords::new([(b"wght", weight.value())]);
        Arc::new(data)
    };
    let geist = LocalFont::from_bytes(GEIST.to_vec(), 0).expect("the bundled font is valid");
    let mut fonts = FontSetup::default()
        .local_font(geist)
        .monospace(Monospace::Font { name: "mono".to_owned(), data: mono(Weight::Regular) })
        .definitions();
    let regular = fonts.families[&FontFamily::Monospace].clone();
    let mut bold = regular.clone();
    bold[0] = "mono-bold".to_owned();
    fonts.font_data.insert(bold[0].clone(), mono(Weight::Bold));
    let mut chains = [regular, bold];
    if let Some(symbols) = found.symbols {
        fonts.font_data.insert("symbols".to_owned(), Arc::new(symbols));
        chains.iter_mut().for_each(|chain| chain.insert(1, "symbols".to_owned()));
    }
    if let Some(wanted) = found.wanted {
        for ((chain, name), font) in chains.iter_mut().zip(["wanted", "wanted-bold"]).zip(wanted) {
            fonts.font_data.insert(name.to_owned(), Arc::new(font));
            chain.insert(0, name.to_owned());
        }
    }
    fonts.families.extend([terminal_font(false), terminal_font(true)].into_iter().zip(chains));
    fonts
}

fn colors(accent: Accent, dark: bool) -> Colors {
    let name = if dark { "RuneDesk Dark" } else { "RuneDesk Light" };
    let mut colors = Colors::from_base(name, dark, &base_colors(accent, dark));
    if !dark {
        // The usual green is too pale to read as text on a light window.
        colors.success.background = oklch(0.48, 0.12, 150.0);
    }
    colors
}

fn base_colors(accent: Accent, dark: bool) -> BaseColors {
    let (hue, chroma) = match accent {
        Accent::Purple => (295.0, 0.20),
        Accent::Violet => (282.0, 0.19),
        Accent::Cyan => (215.0, 0.15),
        Accent::Ember => (35.0, 0.16),
    };
    if dark {
        BaseColors {
            window: oklch(0.155, 0.012, 285.0),
            panel: oklch(0.195, 0.015, 285.0),
            surface: oklch(0.228, 0.017, 285.0),
            surface_hover: oklch(0.27, 0.019, 285.0),
            surface_active: oklch(0.33, 0.021, 285.0),
            outline: oklch(0.31, 0.018, 285.0),
            text: oklch(0.972, 0.005, 285.0),
            secondary: oklch(0.745, 0.015, 285.0),
            accent: oklch(0.72, chroma, hue),
            accent_hover: oklch(0.82, chroma * 0.7, hue),
            on_accent: oklch(0.15, chroma * 0.4, hue),
            danger: oklch(0.70, 0.19, 25.0),
            warning: oklch(0.82, 0.14, 80.0),
            popover: oklch(0.228, 0.017, 285.0),
            scrim: Color32::from_black_alpha(140),
        }
    } else {
        // The dark accent is too pale to read as text on a light window.
        BaseColors {
            window: oklch(0.98, 0.004, 285.0),
            panel: oklch(0.965, 0.005, 285.0),
            surface: oklch(0.945, 0.006, 285.0),
            surface_hover: oklch(0.920, 0.008, 285.0),
            surface_active: oklch(0.895, 0.010, 285.0),
            outline: oklch(0.860, 0.008, 285.0),
            text: oklch(0.180, 0.012, 285.0),
            secondary: oklch(0.45, 0.014, 285.0),
            accent: oklch(0.52, chroma * 0.9, hue),
            accent_hover: oklch(0.46, chroma * 0.9, hue),
            on_accent: Color32::WHITE,
            danger: oklch(0.51, 0.19, 25.0),
            warning: oklch(0.50, 0.11, 70.0),
            popover: oklch(0.99, 0.003, 285.0),
            scrim: Color32::from_black_alpha(90),
        }
    }
}

/// Each protocol keeps its own colour everywhere it is named.
pub fn protocol_color(protocol: Protocol, dark: bool) -> Color32 {
    let (chroma, hue) = match protocol {
        Protocol::Ssh => (0.12, 200.0),
        Protocol::Rdp => (0.16, 305.0),
        Protocol::Sftp => (0.14, 150.0),
        Protocol::Local => (0.02, 285.0),
    };
    oklch(if dark { 0.80 } else { 0.46 }, chroma, hue)
}

/// The design tokens are written in OKLCH; this is Björn Ottosson's conversion.
fn oklch(lightness: f32, chroma: f32, hue: f32) -> Color32 {
    let (sin, cos) = hue.to_radians().sin_cos();
    let (a, b) = (chroma * cos, chroma * sin);
    let l = (lightness + 0.396_337_78 * a + 0.215_803_76 * b).powi(3);
    let m = (lightness - 0.105_561_346 * a - 0.063_854_17 * b).powi(3);
    let s = (lightness - 0.089_484_18 * a - 1.291_485_5 * b).powi(3);
    let channel = |value: f32| value.clamp(0.0, 1.0);
    Rgba::from_rgb(
        channel(4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s),
        channel(-1.268_438 * l + 2.609_757_4 * m - 0.341_319_38 * s),
        channel(-0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s),
    )
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oklch_matches_what_browsers_draw() {
        assert_eq!(oklch(1.0, 0.0, 0.0), Color32::WHITE);
        assert_eq!(oklch(0.0, 0.0, 0.0), Color32::BLACK);
        // `oklch(0.627955 0.257683 29.2339)` is CSS `red`.
        assert_eq!(oklch(0.627_955, 0.257_683, 29.233_9), Color32::from_rgb(255, 0, 0));
    }

    #[test]
    fn a_chosen_font_is_for_the_terminals_and_leaves_the_rest_to_the_others() {
        let own = fonts(Found::default());
        let hack = (*own.font_data["Hack"]).clone();
        let fonts = fonts(Found {
            wanted: Some([hack.clone(), hack.clone()]),
            symbols: Some(hack),
            ..Found::default()
        });
        assert_eq!(fonts.families[&FontFamily::Monospace], own.families[&FontFamily::Monospace]);
        for (bold, first) in [
            (false, ["wanted", "mono", "symbols"]),
            (true, ["wanted-bold", "mono-bold", "symbols"]),
        ] {
            assert_eq!(fonts.families[&terminal_font(bold)][..3], first);
            assert_eq!(own.families[&terminal_font(bold)][0], first[1]);
        }
    }

    #[test]
    fn what_a_row_says_about_itself_stays_readable() {
        for accent in Accent::ALL {
            for dark in [true, false] {
                let colors = colors(*accent, dark);
                let selected = colors.primary.background.gamma_multiply(SELECTED_ROW);
                let rows = [
                    ("a row", colors.background),
                    ("a row under the mouse", colors.accent),
                    ("the selected row", colors.background.blend(selected)),
                ];
                let texts = [
                    ("open", colors.success.background),
                    ("waiting", colors.warning.background),
                    ("failed", colors.danger.background),
                    ("ended", colors.muted_foreground),
                    ("ssh", protocol_color(Protocol::Ssh, dark)),
                    ("rdp", protocol_color(Protocol::Rdp, dark)),
                    ("sftp", protocol_color(Protocol::Sftp, dark)),
                    ("local", protocol_color(Protocol::Local, dark)),
                ];
                for (row, back) in rows {
                    for (text, front) in texts {
                        let ratio = fastframe_ui::contrast_ratio(front, back);
                        assert!(
                            ratio >= 4.5,
                            "{accent:?}, dark {dark}: “{text}” on {row} has {ratio:.2}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn text_stays_readable_in_every_theme_and_accent() {
        for accent in Accent::ALL {
            for dark in [true, false] {
                let colors = base_colors(*accent, dark);
                let pairs = [
                    ("text", colors.text, colors.window),
                    ("secondary", colors.secondary, colors.surface),
                    ("accent", colors.accent, colors.window),
                    ("on accent", colors.on_accent, colors.accent),
                    ("danger", colors.danger, colors.window),
                ];
                for (name, front, back) in pairs {
                    let ratio = fastframe_ui::contrast_ratio(front, back);
                    assert!(ratio >= 4.5, "{accent:?}, dark {dark}: {name} has {ratio:.2}");
                }
            }
        }
    }
}
