//! The part of a terminal that is visible, ready to draw.

use alacritty_terminal::Term;
use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Point};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{TermMode, point_to_viewport, viewport_to_point};
use alacritty_terminal::vte::ansi::CursorShape;

use super::colors::{self, Rgb};
use super::pictures::{Pictures, Slice};
use super::placeholder;
use super::search::Search;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Underline {
    #[default]
    None,
    Single,
    Double,
    Curly,
    Dotted,
    Dashed,
}

/// Why a cell stands out, whatever its own colours are.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mark {
    #[default]
    None,
    Selected,
    Found,
    /// The match the person is looking at.
    Current,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cell {
    /// A space where the right half of a wide character is.
    pub character: char,
    /// Combining characters that go on top of it.
    pub accents: Option<Box<str>>,
    pub color: Rgb,
    /// `None` is the terminal's own background.
    pub background: Option<Rgb>,
    pub underline_color: Option<Rgb>,
    pub underline: Underline,
    pub bold: bool,
    pub italic: bool,
    pub struck: bool,
    /// Takes two columns. The next cell is its other half.
    pub wide: bool,
    pub mark: Mark,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    pub column: usize,
    pub line: usize,
    pub shape: CursorShape,
    pub blinking: bool,
    pub color: Rgb,
}

/// How many combining characters of one cell are shown. No language needs more,
/// and a server can send millions.
const ACCENTS: usize = 8;

/// A copy, so drawing never holds up the connection.
pub struct Screen {
    pub columns: usize,
    /// Row by row, `columns` at a time.
    pub cells: Vec<Cell>,
    /// Absent while it is hidden or scrolled out of sight.
    pub cursor: Option<Cursor>,
    /// How many lines back in time the top of the pane is, and how many there are.
    pub scrolled: usize,
    pub history: usize,
    /// The parts of pictures, from the top to the bottom.
    pub pictures: Vec<Slice>,
}

/// Where the cursor is drawn: from the start of a wide character, also while it is on the
/// second half. `Term::renderable_content` would say the same, but it counts past the left
/// edge if only the second half is left there.
fn under_cursor<T>(term: &Term<T>) -> Point {
    let Point { line, column } = term.grid().cursor.point;
    let is_half = term.grid()[line][column].flags.contains(Flags::WIDE_CHAR_SPACER);
    Point::new(line, Column(column.0.saturating_sub(is_half.into())))
}

impl Screen {
    pub(super) fn of<T: EventListener>(
        term: &Term<T>,
        search: Option<&mut Search>,
        pictures: &Pictures,
    ) -> Self {
        let (columns, offset) = (term.columns(), term.grid().display_offset());
        let (matches, current) = match search {
            Some(search) => {
                let last = Point::new(term.screen_lines() - 1, Column(columns - 1));
                let start = viewport_to_point(offset, Point::new(0, Column(0)));
                let found = search.matches(term, start, viewport_to_point(offset, last));
                (found, search.current.clone())
            }
            None => (Vec::new(), None),
        };
        let is_found = |point: Point| {
            let next = matches.partition_point(|found| *found.end() < point);
            matches.get(next).is_some_and(|found| found.contains(&point))
        };
        let selection = term.selection.as_ref().and_then(|selection| selection.to_range(term));
        let mark = |point: Point| {
            if selection.is_some_and(|selection| selection.contains(point)) {
                Mark::Selected
            } else if current.as_ref().is_some_and(|found| found.contains(&point)) {
                Mark::Current
            } else if is_found(point) {
                Mark::Found
            } else {
                Mark::None
            }
        };
        let cells = term.grid().display_iter().map(|indexed| {
            let cell = indexed.cell;
            let flags = cell.flags;
            let (color, background) = colors::of_cell(term, cell.fg, cell.bg, flags);
            let half = Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER;
            let is_picture = cell.c == placeholder::CHARACTER;
            let blank = flags.intersects(half) || cell.c.is_control() || is_picture;
            Cell {
                character: if blank { ' ' } else { cell.c },
                accents: cell
                    .zerowidth()
                    .filter(|accents| !accents.is_empty() && !is_picture)
                    .map(|accents| accents.iter().take(ACCENTS).collect()),
                color,
                background,
                underline_color: cell
                    .underline_color()
                    .map(|color| colors::of_cell(term, color, cell.bg, Flags::empty()).0),
                underline: underline(flags),
                bold: flags.contains(Flags::BOLD),
                italic: flags.contains(Flags::ITALIC),
                struck: flags.contains(Flags::STRIKEOUT),
                wide: flags.contains(Flags::WIDE_CHAR),
                mark: mark(indexed.point),
            }
        });
        let cells = cells.collect();
        let at = point_to_viewport(offset, under_cursor(term));
        let at = at.filter(|at| at.line < term.screen_lines());
        let cursor = at.filter(|_| term.mode().contains(TermMode::SHOW_CURSOR)).map(|at| Cursor {
            column: at.column.0,
            line: at.line,
            shape: term.cursor_style().shape,
            blinking: term.cursor_style().blinking,
            color: colors::current(term, colors::CURSOR_INDEX),
        });
        let pictures = pictures.visible(term, offset);
        Self { columns, cells, cursor, scrolled: offset, history: term.history_size(), pictures }
    }

    pub fn rows(&self) -> impl Iterator<Item = &[Cell]> {
        self.cells.chunks(self.columns)
    }

    /// The visible text, without the space to the right of each line.
    pub fn text(&self) -> String {
        let mut text = String::new();
        for row in self.rows() {
            let mut skip = false;
            for cell in row {
                if !std::mem::replace(&mut skip, cell.wide) {
                    text.push(cell.character);
                    text.extend(cell.accents.as_deref());
                }
            }
            text.truncate(text.trim_end_matches(' ').len());
            text.push('\n');
        }
        text.truncate(text.trim_end_matches('\n').len());
        text
    }
}

fn underline(flags: Flags) -> Underline {
    let kinds = [
        (Flags::UNDERCURL, Underline::Curly),
        (Flags::DOUBLE_UNDERLINE, Underline::Double),
        (Flags::DOTTED_UNDERLINE, Underline::Dotted),
        (Flags::DASHED_UNDERLINE, Underline::Dashed),
        (Flags::UNDERLINE, Underline::Single),
    ];
    let kind = kinds.iter().find(|(flag, _)| flags.contains(*flag));
    kind.map_or(Underline::None, |(_, underline)| *underline)
}
