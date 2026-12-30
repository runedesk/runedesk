//! What a remote shell has printed, and how it looks right now.
//!
//! A connection feeds in bytes, and the window takes a [`Screen`] to draw. This
//! module knows nothing about either of them.

mod colors;
mod command_line;
mod folder;
mod graphics;
pub mod input;
mod limit;
mod links;
mod picture_path;
mod pictures;
mod placeholder;
mod questions;
mod screen;
mod search;

use std::sync::{Arc, mpsc};
use std::time::Instant;

use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Boundary, Column, Direction, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionRange, SelectionType};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Config, Osc52, Term, viewport_to_point};
use alacritty_terminal::vte::ansi::{CursorShape, CursorStyle, Processor, StdSyncHandler};
use parking_lot::Mutex;

use crate::files::RemotePath;
pub use alacritty_terminal::term::TermMode;
pub use colors::{BACKGROUND, CURSOR, FOREGROUND, Rgb};
use command_line::CommandLine;
use folder::Listener;
pub use folder::{BASH_REPORT, Lookup, Place};
use graphics::Command;
use limit::{Limit, Piece};
pub use links::{Link, LinkKind, is_web};
use pictures::Pictures;
pub use pictures::{Picture, Slice};
pub use screen::{Cell, Cursor, Mark, Screen, Underline};
use search::Search;

pub const SCROLLBACK: usize = 5_000;
/// How many more lines fit in while output is processed. They show how far the
/// text moved, which a full scrollback would not.
const ROOM: usize = 1_000;

/// Shared by a connection, which feeds it, and the window, which draws it. Both
/// hold the lock only briefly and never while they wait for something.
pub type SharedTerminal = Arc<Mutex<Terminal>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GridSize {
    pub columns: u16,
    pub lines: u16,
}

impl GridSize {
    /// Before the window has measured its pane.
    pub const DEFAULT: Self = Self { columns: 120, lines: 40 };
    /// Smaller grids cannot hold a wide character.
    const SMALLEST: Self = Self { columns: 2, lines: 1 };
}

impl Dimensions for GridSize {
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }

    fn screen_lines(&self) -> usize {
        self.lines.into()
    }

    fn columns(&self) -> usize {
        self.columns.into()
    }
}

/// Half a cell on the visible part of the grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spot {
    pub column: usize,
    pub line: usize,
    pub right_half: bool,
}

/// What one click, two or three select.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Select {
    Characters,
    Block,
    Words,
    Lines,
}

/// Collects what the emulator wants to tell its surroundings.
#[derive(Clone)]
struct Outbox(mpsc::Sender<Event>);

impl EventListener for Outbox {
    fn send_event(&self, event: Event) {
        // The receiver lives as long as the terminal does.
        let _ = self.0.send(event);
    }
}

pub struct Terminal {
    term: Term<Outbox>,
    parser: Processor<StdSyncHandler>,
    limit: Limit,
    listener: Listener,
    pictures: Pictures,
    outbox: Outbox,
    events: mpsc::Receiver<Event>,
    size: GridSize,
    /// Whether the pane got another width while a full-screen program was in front. The text
    /// behind it is only within reach once that program is over.
    resized_behind: bool,
    /// The size of one cell in pixels, for programs that ask.
    cell: (u16, u16),
    search: Option<Search>,
    command_line: CommandLine,
    inputs: u64,
    /// Whether the window has been told about output it has not seen yet.
    announced: bool,
    /// Whether nothing was ever printed.
    blank: bool,
}

impl Terminal {
    pub fn new(size: GridSize) -> Self {
        let (outbox, events) = mpsc::channel();
        let config = Config {
            scrolling_history: SCROLLBACK + ROOM,
            default_cursor_style: CursorStyle { shape: CursorShape::Beam, blinking: true },
            // Only the person at the keyboard may read or change the clipboard.
            osc52: Osc52::Disabled,
            ..Config::default()
        };
        let outbox = Outbox(outbox);
        let term = Term::new(config, &size, outbox.clone());
        Self {
            term,
            parser: Processor::new(),
            limit: Limit::default(),
            listener: Listener::default(),
            pictures: Pictures::default(),
            outbox,
            events,
            size,
            resized_behind: false,
            cell: (8, 16),
            search: None,
            command_line: CommandLine::default(),
            inputs: 0,
            announced: false,
            blank: true,
        }
    }

    pub fn shared() -> SharedTerminal {
        Arc::new(Mutex::new(Self::new(GridSize::DEFAULT)))
    }

    /// Processes output, which may be split anywhere. Returns what the terminal
    /// answers, for example to a question about the cursor position.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<u8> {
        self.blank &= bytes.is_empty();
        self.process(|this| {
            let Self { limit, listener, parser, term, pictures, outbox, cell, .. } = this;
            let answer = |text: String| outbox.send_event(Event::PtyWrite(text));
            limit.pass(bytes, |piece| match piece {
                Piece::Output(bytes) => {
                    listener.listen(bytes);
                    listener.questions().for_each(|question| answer(question.answer(*cell)));
                    parser.advance(term, bytes);
                }
                Piece::Graphics(command) => {
                    let Some(command) = Command::read(command) else { return };
                    // The emulator may hold back an update of the screen until it is whole,
                    // but the picture goes where that puts the cursor.
                    if command.0.needs_the_text() {
                        parser.stop_sync(term);
                    }
                    pictures.obey(command, term, *cell).into_iter().for_each(answer);
                }
            });
        })
    }

    /// Does something that may change the text, and keeps up with it.
    fn process(&mut self, change: impl FnOnce(&mut Self)) -> Vec<u8> {
        let (offset, before) = self.scroll_position();
        change(self);
        if self.resized_behind && !self.mode().contains(TermMode::ALT_SCREEN) {
            self.resized_behind = false;
            self.pictures.widen(&mut self.term);
        }
        let moved = self.term.history_size().saturating_sub(before);
        self.stay_at(offset + moved);
        self.trim_scrollback();
        if let Some(search) = &mut self.search {
            search.follow(&self.term, moved);
        }
        self.answers()
    }

    /// alacritty moves a view that is scrolled back along with the text, but also
    /// when only a part of the screen scrolls, which adds nothing to the
    /// scrollback. The view could end up past its end, where reading crashes.
    fn stay_at(&mut self, offset: usize) {
        let (now, history) = self.scroll_position();
        // A full scrollback does not tell how far the text moved.
        let is_full = history >= SCROLLBACK + ROOM;
        let excess = if is_full { 0 } else { now.saturating_sub(offset) };
        self.scroll(-(excess as i32));
    }

    fn trim_scrollback(&mut self) {
        // A full-screen program has none.
        if !self.mode().contains(TermMode::ALT_SCREEN) {
            let grid = self.term.grid_mut();
            grid.update_history(SCROLLBACK);
            grid.update_history(SCROLLBACK + ROOM);
        }
    }

    /// Shows plain text from the server, such as a sign-in banner. Control
    /// codes in it have no effect.
    pub fn print(&mut self, text: &str) {
        for line in text.lines() {
            let line: String = line.chars().filter(|character| !character.is_control()).collect();
            // Text without control codes gets no answers.
            self.feed(line.as_bytes());
            self.feed(b"\r\n");
        }
    }

    /// Where the shell is, as far as anyone knows.
    pub fn place(&self) -> Place {
        self.listener.place()
    }

    /// The folder of the shell, from whatever tells it now.
    pub fn folder(&self) -> Option<RemotePath> {
        self.listener.folder().or_else(|| folder::in_prompt(&self.before_cursor()))
    }

    /// Notes what the server knows about that. Returns whether it is news.
    pub fn set_lookup(&mut self, lookup: Lookup) -> bool {
        self.listener.set_lookup(lookup)
    }

    /// Whether the server looks up where the shell is, and what runs in it.
    pub fn is_looked_up(&self) -> bool {
        self.listener.is_looked_up()
    }

    /// Someone says that the shell is on the computer they signed in to.
    pub fn accept_place(&mut self) {
        self.listener.accept();
    }

    /// Something was typed, so the shell may go anywhere from here.
    pub fn note_input(&mut self, typed: &[u8]) {
        // Reports whether the terminal has the keyboard. Nobody typed them.
        if matches!(typed, b"\x1b[I" | b"\x1b[O") {
            return;
        }
        self.listener.note_input();
        self.inputs += 1;
        let is_full_screen = self.mode().contains(TermMode::ALT_SCREEN);
        self.command_line.note(typed, self.before_cursor(), is_full_screen);
    }

    /// How often something was typed.
    pub fn inputs(&self) -> u64 {
        self.inputs
    }

    /// Whether another program than the shell has the keyboard, as the server sees it.
    pub fn set_busy(&mut self, is_busy: bool) {
        self.command_line.is_busy = is_busy;
    }

    /// RuneDesk typed a whole command itself.
    pub fn note_command(&mut self) {
        self.command_line.note_command();
    }

    /// Whether the shell may have a part of a command already, so that whatever comes next
    /// belongs to it.
    pub fn has_unfinished_command(&self) -> bool {
        self.command_line.is_unfinished(&self.before_cursor())
    }

    /// What is in the line of the cursor up to there, without the space around it.
    fn before_cursor(&self) -> String {
        let cursor = self.term.grid().cursor.point;
        self.text_between(Point::new(cursor.line, Column(0)), cursor).trim().to_owned()
    }

    pub fn is_blank(&self) -> bool {
        self.blank
    }

    /// When a screen update that a program started, but never finished, has to
    /// be shown anyway.
    pub fn sync_deadline(&self) -> Option<Instant> {
        self.parser.sync_timeout().sync_timeout()
    }

    /// Call once the deadline has passed.
    pub fn end_sync(&mut self) -> Vec<u8> {
        self.process(|this| this.parser.stop_sync(&mut this.term))
    }

    fn answers(&mut self) -> Vec<u8> {
        let mut answers = Vec::new();
        while let Ok(event) = self.events.try_recv() {
            let answer = match event {
                Event::PtyWrite(text) => text,
                Event::ColorRequest(index, format) => format(colors::current(&self.term, index)),
                Event::TextAreaSizeRequest(format) => format(WindowSize {
                    num_lines: self.size.lines,
                    num_cols: self.size.columns,
                    cell_width: self.cell.0,
                    cell_height: self.cell.1,
                }),
                _ => continue,
            };
            answers.extend_from_slice(answer.as_bytes());
        }
        answers
    }

    /// Notes that there is something new to draw. Returns whether the window
    /// still has to be told.
    pub fn announce(&mut self) -> bool {
        !std::mem::replace(&mut self.announced, true)
    }

    /// The window knows. The next output is announced again.
    pub fn acknowledge(&mut self) {
        self.announced = false;
    }

    /// Gets ready for another connection. What was printed stays, but nothing
    /// the old programs switched on does.
    pub fn restart(&mut self) {
        // Nobody acknowledges what came in after the end.
        self.announced = false;
        self.listener = Listener::default();
        self.command_line = CommandLine::default();
        if self.blank {
            return;
        }
        self.parser = Processor::new();
        self.limit = Limit::default();
        self.pictures.restart();
        // Main screen, no scroll region, normal keys, visible cursor, no mouse
        // or focus reports, no bracketed paste, plain text in plain colours.
        self.feed(
            b"\x1b[?1049l\x1b[r\x1b[4l\x1b[20l\x1b[?1l\x1b>\x1b[?6l\x1b[?7h\x1b[?25h\x1b[?9l\
              \x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1004l\x1b[?1005l\x1b[?1006l\x1b[?1007h\
              \x1b[?2004l\x1b[<99u\x1b[ q\x1b(B\x0f\x1b[0m\x1b]104\x07\x1b]110\x07\x1b]111\x07\
              \x1b]112\x07\x1b]8;;\x07",
        );
        let last_line = self.lines_in_use();
        self.feed(format!("\x1b[{last_line};1H\r\n").as_bytes());
        self.scroll_to_latest();
    }

    pub fn size(&self) -> GridSize {
        self.size
    }

    /// The size of one cell in pixels.
    pub fn cell(&self) -> (u16, u16) {
        self.cell
    }

    /// The size of the whole grid in pixels, for programs that show pictures.
    pub fn pixels(&self) -> [u32; 2] {
        let GridSize { columns, lines } = self.size;
        [u32::from(columns) * u32::from(self.cell.0), u32::from(lines) * u32::from(self.cell.1)]
    }

    /// Fits the grid to its pane. A pane too small for any grid changes nothing.
    /// Returns whether programs should hear of it. They also want to know when only the cells
    /// changed.
    pub fn resize(&mut self, size: GridSize, cell: (u16, u16)) -> bool {
        let smallest = GridSize::SMALLEST;
        if size.columns < smallest.columns || size.lines < smallest.lines {
            return false;
        }
        let has_new_cells = std::mem::replace(&mut self.cell, cell) != cell;
        if size == self.size {
            return has_new_cells;
        }
        let before = std::mem::replace(&mut self.size, size);
        self.term.resize(size);
        self.trim_scrollback();
        if size.columns > before.columns {
            self.pictures.widen(&mut self.term);
            self.resized_behind = self.mode().contains(TermMode::ALT_SCREEN);
        }
        if let Some(search) = &mut self.search {
            // Its place in the old grid means nothing in the new one.
            search.current = None;
        }
        true
    }

    pub fn mode(&self) -> TermMode {
        *self.term.mode()
    }

    pub fn screen(&mut self) -> Screen {
        Screen::of(&self.term, self.search.as_mut(), &self.pictures)
    }

    /// How many lines back in time the top of the pane is, and how many there are.
    pub fn scroll_position(&self) -> (usize, usize) {
        let grid = self.term.grid();
        (grid.display_offset(), grid.history_size())
    }

    /// How many lines of the grid it takes to see all text and the cursor.
    pub fn lines_in_use(&self) -> usize {
        let grid = self.term.grid();
        let cursor = grid.cursor.point.line;
        let lines = (cursor.0..self.term.screen_lines() as i32).rev().map(Line);
        let last = lines.into_iter().find(|line| !grid[*line].is_clear()).unwrap_or(cursor);
        last.0 as usize + 1
    }

    /// Positive goes back in time.
    pub fn scroll(&mut self, lines: i32) {
        self.term.scroll_display(Scroll::Delta(lines));
    }

    pub fn scroll_page(&mut self, back: bool) {
        self.term.scroll_display(if back { Scroll::PageUp } else { Scroll::PageDown });
    }

    pub fn scroll_to_latest(&mut self) {
        self.term.scroll_display(Scroll::Bottom);
    }

    fn point(&self, column: usize, line: usize) -> Point {
        let last = (self.term.last_column().0, self.term.bottommost_line().0 as usize);
        let point = Point::new(line.min(last.1), Column(column.min(last.0)));
        viewport_to_point(self.term.grid().display_offset(), point)
    }

    pub fn select(&mut self, what: Select, at: Spot) {
        let kind = match what {
            Select::Characters => SelectionType::Simple,
            Select::Block => SelectionType::Block,
            Select::Words => SelectionType::Semantic,
            Select::Lines => SelectionType::Lines,
        };
        let (point, side) = self.edge(at);
        self.term.selection = Some(Selection::new(kind, point, side));
    }

    pub fn extend_selection(&mut self, to: Spot) {
        let (point, side) = self.edge(to);
        if let Some(selection) = &mut self.term.selection {
            selection.update(point, side);
        }
    }

    /// The side of a cell where a selection starts or ends.
    fn edge(&self, spot: Spot) -> (Point, Side) {
        let beyond = spot.column > self.term.last_column().0;
        let side = if beyond || spot.right_half { Side::Right } else { Side::Left };
        (self.point(spot.column, spot.line), side)
    }

    pub fn clear_selection(&mut self) {
        self.term.selection = None;
    }

    pub fn selected_text(&self) -> Option<String> {
        let selection = self.term.selection.as_ref()?;
        let SelectionRange { start, end, is_block } = selection.to_range(&self.term)?;
        let text = if is_block {
            // One without any width starts behind its end.
            if start.column > end.column {
                return None;
            }
            let rows = (start.line.0..=end.line.0).map(|line| {
                let at = |column| Point::new(Line(line), column);
                self.text_between(at(start.column), at(end.column)).trim_end().to_owned()
            });
            rows.collect::<Vec<_>>().join("\n")
        } else {
            let line_end = if selection.ty == SelectionType::Lines { "\n" } else { "" };
            self.text_between(start, end) + line_end
        };
        let text = placeholder::without(text);
        (!text.is_empty()).then_some(text)
    }

    /// The text from one cell to another, both included.
    fn text_between(&self, start: Point, mut end: Point) -> String {
        // The gap a wide character leaves when it does not fit in at the end of
        // a line. alacritty would add a character of the line above for it.
        if self.term.grid()[end].flags.contains(Flags::LEADING_WIDE_CHAR_SPACER) {
            end = end.sub(&self.term, Boundary::Grid, 1);
        }
        if start > end { String::new() } else { self.term.bounds_to_string(start, end) }
    }

    /// Goes to the closest place above the bottom of the pane that contains
    /// `text`. Upper and lower case are the same.
    pub fn find(&mut self, text: &str) -> bool {
        self.search = Search::new(text);
        let bottom = self.point(usize::MAX, usize::MAX);
        self.go_to_match(bottom, Direction::Left)
    }

    /// Goes to another match, and starts over at the end of the output.
    pub fn find_next(&mut self, back: bool) -> bool {
        let current = self.search.as_ref().and_then(|search| search.current.clone());
        let bottom = self.point(usize::MAX, usize::MAX);
        let (from, direction) = match (current, back) {
            (Some(at), true) => (at.start().sub(&self.term, Boundary::None, 1), Direction::Left),
            (Some(at), false) => (at.end().add(&self.term, Boundary::None, 1), Direction::Right),
            (None, _) => (bottom, Direction::Left),
        };
        self.go_to_match(from, direction)
    }

    fn go_to_match(&mut self, from: Point, direction: Direction) -> bool {
        let Some(search) = &mut self.search else { return false };
        let Some(start) = search.advance(&self.term, from, direction) else { return false };
        self.term.scroll_to_point(start);
        true
    }

    pub fn clear_search(&mut self) {
        self.search = None;
    }

    pub fn link_at(&self, column: usize, line: usize) -> Option<Link> {
        links::at(&self.term, self.point(column, line))
    }
}
