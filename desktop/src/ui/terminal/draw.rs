//! Painting a grid of cells so that every character stays in its column.

use alacritty_terminal::vte::ansi::CursorShape;
use egui::text::{LayoutJob, TextFormat};
use egui::{
    Color32, Context, FontId, Mesh, PopupAnchor, Pos2, Rect, Shape, Stroke, StrokeKind, Tooltip,
    Ui, Vec2, vec2,
};

use super::pictures::Textures;
use super::{Layout, font};
use crate::terminal::{
    BACKGROUND, CURSOR, Cell, Cursor, FOREGROUND, Link, Mark, Rgb, Screen, Underline,
};
use crate::ui::theme;

/// How long the cursor is on, and then off.
const BLINK: f64 = 0.53;

/// The size of a cell, in whole pixels of the display.
pub struct Metrics {
    pub cell: Vec2,
    pub size: f32,
    /// What the regular and the bold typeface lack to fill a cell.
    gap: [f32; 2],
}

impl Metrics {
    pub fn measure(ctx: &Context, size: f32) -> Self {
        let scale = ctx.pixels_per_point();
        let [regular, bold] = [false, true].map(|bold| font(bold, size));
        ctx.fonts_mut(|fonts| {
            let advance = fonts.glyph_width(&regular, 'M');
            let width = (advance * scale).round().max(1.0) / scale;
            let height = (fonts.row_height(&regular) * scale).ceil() / scale;
            let gap = [width - advance, width - fonts.glyph_width(&bold, 'M')];
            Self { cell: vec2(width, height), size, gap }
        })
    }
}

fn color(rgb: Rgb) -> Color32 {
    Color32::from_rgb(rgb.r, rgb.g, rgb.b)
}

/// `blinking` is how long the cursor has been doing that, in seconds.
pub fn screen(
    ui: &Ui,
    layout: &Layout,
    screen: &Screen,
    textures: &Textures,
    focused: bool,
    blinking: f64,
) {
    let painter = ui.painter_at(layout.rect);
    painter.rect_filled(layout.rect, 0.0, color(BACKGROUND));
    painter.add(Shape::mesh(backgrounds(layout, screen)));
    let pictures = |is_below_text: bool| {
        let slices = screen.pictures.iter().filter(|slice| slice.is_below_text == is_below_text);
        slices.for_each(|slice| textures.draw(&painter, layout, slice));
    };
    pictures(true);
    let cursor = screen.cursor.filter(|cursor| {
        let steady = !cursor.blinking || !focused;
        if !steady {
            let left = BLINK - blinking.rem_euclid(BLINK);
            ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(left));
        }
        steady || (blinking / BLINK) as i64 % 2 == 0
    });
    // Behind the text, which changes colour under a full block.
    let block = cursor.filter(|cursor| focused && cursor.shape == CursorShape::Block);
    if let Some(cursor) = block {
        painter.rect_filled(cursor_rect(layout, screen, &cursor), 0.0, color(cursor.color));
    }
    for (line, row) in screen.rows().enumerate() {
        let under_cursor = block.filter(|cursor| cursor.line == line).map(|cursor| cursor.column);
        text(ui, &painter, layout, line, row, under_cursor);
        lines(&painter, layout, line, row);
    }
    pictures(false);
    if let Some(cursor) = cursor.filter(|_| block.is_none()) {
        let rect = cursor_rect(layout, screen, &cursor);
        let fill = color(cursor.color);
        match cursor.shape {
            CursorShape::Beam if focused => {
                painter.rect_filled(rect.with_max_x(rect.left() + 2.0), 0.0, fill)
            }
            CursorShape::Underline if focused => {
                painter.rect_filled(rect.with_min_y(rect.bottom() - 2.0), 0.0, fill)
            }
            _ => painter.rect_stroke(rect, 0.0, Stroke::new(1.0, fill), StrokeKind::Inside),
        };
    }
}

fn cursor_rect(layout: &Layout, screen: &Screen, cursor: &Cursor) -> Rect {
    let cell = &screen.cells[cursor.line * screen.columns + cursor.column];
    let width = if cell.wide { 2.0 } else { 1.0 };
    let at = layout.cell(cursor.column, cursor.line);
    Rect::from_min_size(at, layout.metrics.cell * vec2(width, 1.0))
}

fn backgrounds(layout: &Layout, screen: &Screen) -> Mesh {
    let mut mesh = Mesh::default();
    for (line, row) in screen.rows().enumerate() {
        for_runs(
            row,
            |cell| (cell.background, cell.mark),
            |start, end, (background, mark)| {
                let rect = Rect::from_min_max(layout.cell(start, line), layout.cell(end, line + 1));
                if let Some(background) = background {
                    mesh.add_colored_rect(rect, color(background));
                }
                let highlight = match mark {
                    Mark::None => return,
                    Mark::Selected => theme::TERMINAL_SELECTION,
                    Mark::Found => theme::TERMINAL_FOUND,
                    Mark::Current => theme::TERMINAL_CURRENT,
                };
                mesh.add_colored_rect(rect, highlight);
            },
        );
    }
    mesh
}

/// Calls `run` for every stretch of cells that share something.
fn for_runs<T: PartialEq>(
    row: &[Cell],
    shared: impl Fn(&Cell) -> T,
    mut run: impl FnMut(usize, usize, T),
) {
    let mut start = 0;
    for stretch in row.chunk_by(|a, b| shared(a) == shared(b)) {
        run(start, start + stretch.len(), shared(&stretch[0]));
        start += stretch.len();
    }
}

fn text(
    ui: &Ui,
    painter: &egui::Painter,
    layout: &Layout,
    line: usize,
    row: &[Cell],
    under_cursor: Option<usize>,
) {
    let metrics = &layout.metrics;
    let fonts = [false, true].map(|bold| font(bold, metrics.size));
    let color_at = |column: usize, cell: &Cell| {
        let covered = under_cursor == Some(column);
        color(if covered { BACKGROUND } else { cell.color })
    };
    let mut job = LayoutJob { break_on_newline: false, ..LayoutJob::default() };
    job.wrap.max_width = f32::INFINITY;
    let mut run = String::new();
    let mut look: Option<(Color32, bool, bool)> = None;
    let mut flush = |run: &mut String, look: (Color32, bool, bool)| {
        let (color, bold, italics) = look;
        let format = TextFormat {
            font_id: fonts[usize::from(bold)].clone(),
            color,
            italics,
            extra_letter_spacing: metrics.gap[usize::from(bold)],
            line_height: Some(metrics.cell.y),
            ..TextFormat::default()
        };
        job.append(run, 0.0, format);
        run.clear();
    };
    for (column, cell) in row.iter().enumerate() {
        let mut character = cell.character;
        if !fits(ui, &fonts[usize::from(cell.bold)], metrics, cell) {
            // On its own, or it would push the rest of the line out of place.
            alone(painter, layout, (column, line), cell, &fonts, color_at(column, cell));
            character = ' ';
        }
        let here = (color_at(column, cell), cell.bold, cell.italic);
        // Spaces look the same in every colour.
        if look.is_some_and(|look| look != here) && character != ' ' {
            flush(&mut run, look.unwrap_or(here));
            look = Some(here);
        }
        look = look.or((character != ' ').then_some(here));
        run.push(character);
    }
    if let Some(look) = look {
        flush(&mut run, look);
        let galley = painter.layout_job(job);
        painter.galley(layout.cell(0, line), galley, Color32::WHITE);
    }
}

/// Whether the typeface draws this character exactly one cell wide.
fn fits(ui: &Ui, font: &FontId, metrics: &super::Metrics, cell: &Cell) -> bool {
    if cell.accents.is_some() || cell.wide {
        return false;
    }
    if cell.character.is_ascii() {
        return true;
    }
    let advance = metrics.cell.x - metrics.gap[usize::from(cell.bold)];
    ui.ctx().fonts_mut(|fonts| (fonts.glyph_width(font, cell.character) - advance).abs() < 0.01)
}

/// Draws a character from another typeface in the middle of its cell or cells.
fn alone(
    painter: &egui::Painter,
    layout: &Layout,
    (column, line): (usize, usize),
    cell: &Cell,
    fonts: &[FontId; 2],
    color: Color32,
) {
    let mut text = cell.character.to_string();
    text.extend(cell.accents.as_deref());
    let galley = painter.layout_no_wrap(text, fonts[usize::from(cell.bold)].clone(), color);
    let room = layout.metrics.cell * vec2(if cell.wide { 2.0 } else { 1.0 }, 1.0);
    let offset = ((room - galley.size()) / 2.0).max(Vec2::ZERO);
    painter.galley(layout.cell(column, line) + offset, galley, color);
}

/// Lines under and through the text.
fn lines(painter: &egui::Painter, layout: &Layout, line: usize, row: &[Cell]) {
    let style = |cell: &Cell| {
        let color = cell.underline_color.unwrap_or(cell.color);
        (cell.underline, color, cell.struck.then_some(cell.color))
    };
    let height = layout.metrics.cell.y;
    for_runs(row, style, |start, end, (underline, under, struck)| {
        let (left, right) = (layout.cell(start, line), layout.cell(end, line));
        let across = |y: f32| [left + vec2(0.0, y), right + vec2(0.0, y)];
        if let Some(struck) = struck {
            painter.line_segment(across(height * 0.55), Stroke::new(1.0, color(struck)));
        }
        let stroke = Stroke::new(1.0, color(under));
        let base = height - 2.0;
        match underline {
            Underline::None => {}
            Underline::Single => _ = painter.line_segment(across(base), stroke),
            Underline::Double => {
                painter.line_segment(across(base - 1.5), stroke);
                painter.line_segment(across(base + 1.0), stroke);
            }
            Underline::Dotted => {
                // Smoothing would make a line of one point invisible.
                let mut dots = Mesh::default();
                for step in 0..((right.x - left.x) / 3.0) as usize {
                    let at = left + vec2(step as f32 * 3.0, base);
                    dots.add_colored_rect(Rect::from_min_size(at, Vec2::splat(1.0)), stroke.color);
                }
                painter.add(Shape::mesh(dots));
            }
            Underline::Dashed => {
                painter.extend(Shape::dashed_line(&across(base), stroke, 4.0, 2.0));
            }
            Underline::Curly => {
                let steps = ((right.x - left.x) / 2.0) as usize;
                let wave = |step: usize| {
                    let up = if step.is_multiple_of(2) { 0.0 } else { -2.0 };
                    left + vec2(step as f32 * 2.0, base + up)
                };
                painter.add(Shape::line((0..=steps).map(wave).collect(), stroke));
            }
        }
    });
}

/// Underlines an address that a click opens. If the text does not say where it leads,
/// a label does.
pub fn link(ui: &Ui, layout: &Layout, link: &Link) {
    let grid = layout.grid;
    let (first_line, first) = link.start.unwrap_or((0, 0));
    let last_cell = (usize::from(grid.lines) - 1, usize::from(grid.columns) - 1);
    let (last_line, last) = link.end.unwrap_or(last_cell);
    let stroke = Stroke::new(1.0, color(CURSOR));
    let layer = egui::LayerId::new(egui::Order::Middle, ui.layer_id().id);
    let painter = ui.ctx().layer_painter(layer).with_clip_rect(layout.rect);
    for line in first_line..=last_line {
        let start = if line == first_line { first } else { 0 };
        let end = if line == last_line { last + 1 } else { grid.columns.into() };
        let below = vec2(0.0, layout.metrics.cell.y - 1.0);
        painter.line_segment(
            [layout.cell(start, line) + below, layout.cell(end, line) + below],
            stroke,
        );
    }
    if link.is_plain {
        return;
    }
    let id = ui.scope_id().with("link");
    Tooltip::always_open(ui.ctx().clone(), ui.layer_id(), id, PopupAnchor::Pointer)
        .gap(16.0)
        .show(|ui| ui.label(link.shown()));
}

pub fn scrollbar(ui: &Ui, thumb: Rect, active: bool) {
    let strength = if active { 0.5 } else { 0.25 };
    let fill = color(FOREGROUND).gamma_multiply(strength);
    ui.painter().rect_filled(thumb.shrink2(vec2(2.0, 1.0)), 3.0, fill);
}

/// Text an input method has not finished yet, over the cells at the cursor.
pub fn composing(ui: &Ui, layout: &Layout, at: Pos2, text: &str) {
    let painter = ui.painter_at(layout.rect);
    let foreground = color(FOREGROUND);
    let galley =
        painter.layout_no_wrap(text.to_owned(), font(false, layout.metrics.size), foreground);
    let rect = Rect::from_min_size(at, galley.size());
    painter.rect_filled(rect, 0.0, color(BACKGROUND));
    painter.hline(rect.x_range(), rect.bottom() - 1.0, Stroke::new(1.0, foreground));
    painter.galley(at, galley, foreground);
}
