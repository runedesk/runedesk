//! The pictures that programs show in a terminal, and where in the text they are.
//!
//! A picture that a program puts at the cursor is attached to the cells there, as links are.
//! So it moves, wraps and disappears with them, and nothing here has to follow the text.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::io::Read;
use std::sync::Arc;

use alacritty_terminal::Term;
use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::{Dimensions, Row};
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::cell::{Cell, Flags, Hyperlink};
use alacritty_terminal::vte::ansi::Handler;
use egui::{ColorImage, Pos2, Rect, Vec2, pos2, vec2};
use image::{DynamicImage, RgbImage, RgbaImage};

use super::graphics::{Action, Command};
use super::placeholder::Placeholder;
use crate::picture;

/// How much memory the pictures of one terminal may take, in bytes, as programs sent them.
/// The oldest ones go first.
const ROOM: usize = 64 * 1024 * 1024;
/// How many of them there can be, and how often they can be shown.
const MOST_PICTURES: usize = 512;
const MOST_PLACEMENTS: usize = 2_048;
/// No picture is higher than this, in cells. It is as far as placeholders can count.
const MOST_ROWS: u32 = 297;
/// What a cell with a part of a picture is linked to. A server can link to this itself, but
/// that only shows a picture which it sent.
const MARK: &str = "runedesk-picture:";

/// A picture as a program sent it. It is only decoded once someone can see it.
#[derive(Debug)]
pub struct Picture {
    /// No other picture of this terminal has or had it.
    pub number: u64,
    /// The number of the first one that this and the ones before it took the place of. A
    /// program that shows something live sends one after the other.
    pub series: u64,
    /// In pixels.
    size: [u32; 2],
    format: Format,
    is_compressed: bool,
    data: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Format {
    Png,
    Rgb,
    Rgba,
}

impl Picture {
    /// Checks what can be checked without decoding it. The error is for the program.
    fn new(number: u64, command: &Command, data: Vec<u8>) -> Result<Self, &'static str> {
        let format = match command.format {
            100 => Format::Png,
            24 => Format::Rgb,
            0 | 32 => Format::Rgba,
            _ => return Err("EINVAL:unknown format"),
        };
        let is_compressed = command.is_compressed;
        let size = match format {
            Format::Png if is_compressed => png_size(&inflated(&data, 64)),
            Format::Png => png_size(&data),
            Format::Rgb | Format::Rgba => Some(command.size),
        };
        let size = size.ok_or("EBADPNG:not a PNG file")?;
        let picture = Self { number, series: number, size, format, is_compressed, data };
        match picture.pixels() {
            0 => Err("EINVAL:no width or height"),
            bytes if bytes > picture::LARGEST => Err("EFBIG:too many pixels"),
            bytes
                if format != Format::Png
                    && !is_compressed
                    && bytes != picture.data.len() as u64 =>
            {
                Err("ENODATA:the size does not fit the data")
            }
            _ => Ok(picture),
        }
    }

    /// How many bytes the pixels take.
    fn pixels(&self) -> u64 {
        let depth = if self.format == Format::Rgb { 3 } else { 4 };
        self.size.iter().map(|side| u64::from(*side)).product::<u64>().saturating_mul(depth)
    }

    /// The pixels, no wider or higher than `side`. This can take a while. `None` if the
    /// program sent something else than it said.
    pub fn decode(&self, side: u32) -> Option<ColorImage> {
        let most = if self.format == Format::Png { picture::LARGEST } else { self.pixels() };
        let data = match self.is_compressed {
            true => Cow::from(inflated(&self.data, most)),
            false => Cow::from(&self.data),
        };
        let [width, height] = self.size;
        let picture: DynamicImage = match self.format {
            Format::Png => return picture::decode(&data, side).ok(),
            Format::Rgb => RgbImage::from_raw(width, height, data.into_owned())?.into(),
            Format::Rgba => RgbaImage::from_raw(width, height, data.into_owned())?.into(),
        };
        picture::fit(picture, side)
    }
}

/// At most the first `most` bytes of what was compressed, or what there is before an error.
fn inflated(data: &[u8], most: u64) -> Vec<u8> {
    let mut bytes = Vec::new();
    // Whoever asks for more than there is finds out from the length.
    let _ = flate2::read::ZlibDecoder::new(data).take(most).read_to_end(&mut bytes);
    bytes
}

/// A PNG file starts with its size.
fn png_size(file: &[u8]) -> Option<[u32; 2]> {
    let rest = file.strip_prefix(b"\x89PNG\r\n\x1a\n")?;
    let number = |at: usize| Some(u32::from_be_bytes(rest.get(at..at + 4)?.try_into().ok()?));
    (rest.get(4..8)? == b"IHDR").then_some([number(8)?, number(12)?])
}

/// One place where a picture is shown.
#[derive(Debug)]
struct Placement {
    picture: Arc<Picture>,
    /// How the program calls it, if it does.
    name: u32,
    is_virtual: bool,
    columns: u16,
    rows: u16,
    /// Where the picture is in these cells, with a cell as the unit.
    area: Rect,
    /// Which part of the picture that is. The whole one goes from 0 to 1.
    part: Rect,
    is_below_text: bool,
}

/// A part of a picture in cells beside each other.
#[derive(Clone, Debug)]
pub struct Slice {
    pub picture: Arc<Picture>,
    /// The first cell on the screen, and how many there are.
    pub line: usize,
    pub column: usize,
    pub columns: usize,
    /// Which of the cells of the picture the first one is.
    pub from: [u16; 2],
    /// Where the picture is in its cells, and which part of it that is.
    pub area: Rect,
    pub part: Rect,
    pub is_below_text: bool,
}

struct Stored {
    picture: Arc<Picture>,
    image: u32,
    /// The other way to name it.
    number: u32,
}

#[derive(Default)]
pub struct Pictures {
    /// From the oldest to the newest.
    stored: BTreeMap<u64, Stored>,
    placements: BTreeMap<u64, Placement>,
    /// A picture of which more is to come.
    arriving: Option<(Command, Vec<u8>)>,
    count: u64,
}

impl Pictures {
    /// Forgets the picture that is on its way. Nobody sends the rest of it.
    pub fn restart(&mut self) {
        self.arriving = None;
    }

    /// Does what a program asks for. `cell` is the size of a cell in pixels. Returns what
    /// the program should hear.
    pub fn obey<T: EventListener>(
        &mut self,
        (command, data): (Command, Vec<u8>),
        term: &mut Term<T>,
        cell: (u16, u16),
    ) -> Option<String> {
        let (mut command, data) = self.collect(command, data)?;
        let outcome = match command.action {
            Action::Send | Action::SendAndPlace => {
                self.receive(&mut command, data).and_then(|number| match command.action {
                    Action::SendAndPlace => self.place(&command, number, term, cell),
                    _ => Ok(()),
                })
            }
            Action::Ask => check(&command).and_then(|()| Picture::new(0, &command, data).map(drop)),
            Action::Place => match self.find(&command) {
                Some(number) => self.place(&command, number, term, cell),
                None => Err("ENOENT:no such picture"),
            },
            Action::Delete => {
                self.delete(&command, term);
                return None;
            }
            Action::Unknown => Err("ENOTSUP:unknown action"),
        };
        command.answer(outcome)
    }

    /// Puts the parts of a picture together. `None` as long as there is more to come.
    fn collect(&mut self, command: Command, data: Vec<u8>) -> Option<(Command, Vec<u8>)> {
        let sends = matches!(command.action, Action::Send | Action::SendAndPlace | Action::Ask);
        let (first, mut all) = match self.arriving.take() {
            Some(arriving) if !command.has_action => arriving,
            // Whatever was on its way is given up.
            _ => (command, Vec::new()),
        };
        // What is too long is not kept, but the program only hears of it at the end.
        if all.len() <= ROOM {
            all.extend(data);
        }
        if sends && command.has_more {
            self.arriving = Some((first, all));
            return None;
        }
        // The last part says whether the program wants to hear of it.
        Some((Command { quiet: first.quiet.max(command.quiet), ..first }, all))
    }

    /// Keeps a picture, in place of one with the same name.
    fn receive(&mut self, command: &mut Command, data: Vec<u8>) -> Result<u64, &'static str> {
        check(command)?;
        if data.len() > ROOM {
            return Err("EFBIG:too much data");
        }
        self.count += 1;
        let number = self.count;
        let mut picture = Picture::new(number, command, data)?;
        if command.image != 0 {
            if let Some((same, stored)) = self.named(command.image) {
                picture.series = stored.picture.series;
                self.forget(same);
            }
        } else if command.number != 0 {
            // The program hears which name it got.
            let mut free = (1..).map(|below| u32::MAX - below);
            command.image = free.find(|name| self.named(*name).is_none()).unwrap_or_default();
        }
        let (image, name) = (command.image, command.number);
        let picture = Arc::new(picture);
        self.stored.insert(number, Stored { picture, image, number: name });
        self.make_room();
        Ok(number)
    }

    fn make_room(&mut self) {
        let mut size: usize = self.stored.values().map(|stored| stored.picture.data.len()).sum();
        while size > ROOM || self.stored.len() > MOST_PICTURES {
            let Some((oldest, stored)) = self.stored.first_key_value() else { return };
            size -= stored.picture.data.len();
            self.forget(*oldest);
        }
    }

    fn named(&self, image: u32) -> Option<(u64, &Stored)> {
        let mut stored = self.stored.iter().rev();
        stored.find(|(_, stored)| stored.image == image).map(|(number, stored)| (*number, stored))
    }

    /// The picture that a command is about. Of several with one number, it is the newest.
    fn find(&self, command: &Command) -> Option<u64> {
        if command.image != 0 {
            return self.named(command.image).map(|(number, _)| number);
        }
        let mut stored = self.stored.iter().rev().filter(|_| command.number != 0);
        stored.find(|(_, stored)| stored.number == command.number).map(|(number, _)| *number)
    }

    fn forget(&mut self, number: u64) {
        self.stored.remove(&number);
        self.placements.retain(|_, placement| placement.picture.number != number);
    }

    fn place<T: EventListener>(
        &mut self,
        command: &Command,
        number: u64,
        term: &mut Term<T>,
        cell: (u16, u16),
    ) -> Result<(), &'static str> {
        let stored = self.stored.get(&number).ok_or("ENOSPC:no room for it")?;
        let placement = Placement::new(command, stored.picture.clone(), cell)?;
        if command.placement != 0 {
            // A place with a name is moved.
            self.placements.retain(|_, other| {
                (other.picture.number, other.name) != (number, command.placement)
            });
        }
        self.count += 1;
        if !placement.is_virtual {
            attach(term, self.count, &placement, command.keeps_cursor);
        }
        self.placements.insert(self.count, placement);
        while self.placements.len() > MOST_PLACEMENTS {
            self.placements.pop_first();
        }
        Ok(())
    }

    fn delete<T: EventListener>(&mut self, command: &Command, term: &mut Term<T>) {
        match command.which {
            // Everything on the screen. What was scrolled away stays.
            b'a' | b'A' => {
                for line in 0..term.screen_lines() {
                    for column in 0..term.columns() {
                        let cell = &mut term.grid_mut()[Line(line as i32)][Column(column)];
                        if cell.hyperlink().is_some_and(|link| Mark::read(&link).is_some()) {
                            cell.set_hyperlink(None);
                        }
                    }
                }
            }
            b'i' | b'I' | b'n' | b'N' => {
                let is_number = matches!(command.which, b'n' | b'N');
                let about =
                    Command { image: if is_number { 0 } else { command.image }, ..*command };
                let Some(number) = self.find(&about) else { return };
                let is_meant = |placement: &Placement| {
                    placement.picture.number == number
                        && [0, placement.name].contains(&command.placement)
                };
                self.placements.retain(|_, placement| !is_meant(placement));
                let mut left = self.placements.values();
                if command.which.is_ascii_uppercase()
                    && !left.any(|placement| placement.picture.number == number)
                {
                    self.stored.remove(&number);
                }
            }
            // The other ways to choose are for programs that do not name what they show.
            _ => {}
        }
    }

    /// The parts of pictures on the screen, which is scrolled back by `offset` lines.
    pub fn visible<T>(&self, term: &Term<T>, offset: usize) -> Vec<Slice> {
        let mut slices = Vec::new();
        if self.placements.is_empty() {
            return slices;
        }
        let mut wrapped = wrapped_before(term, Line(-(offset as i32)));
        for line in 0..term.screen_lines() {
            let row = &term.grid()[Line(line as i32 - offset as i32)];
            let mut before = None;
            let mut link: Option<(Hyperlink, Option<Mark>)> = None;
            // The placement of the last cell, and where that is in it.
            let mut last: Option<(u64, [u16; 2])> = None;
            for column in 0..term.columns() {
                let cell = &row[Column(column)];
                before = Placeholder::read(cell, before);
                let found = match before {
                    Some(at) => {
                        self.of_placeholder(&at).map(|number| (number, [at.column, at.row]))
                    }
                    None => cell.hyperlink().and_then(|now| {
                        // All cells of a row have the same one.
                        if link.as_ref().is_none_or(|(link, _)| *link != now) {
                            link = Some((now.clone(), Mark::read(&now)));
                        }
                        let mark = link.as_ref()?.1.as_ref()?;
                        let at = (wrapped + column).checked_sub(mark.start)?;
                        Some((mark.placement, [at.try_into().ok()?, mark.row]))
                    }),
                };
                let next = last.map(|(number, [column, row])| (number, [column + 1, row]));
                last = found.filter(|(number, [column, row])| {
                    let placement = self.placements.get(number);
                    placement.is_some_and(|it| *column < it.columns && *row < it.rows)
                });
                let Some((number, from)) = last else { continue };
                if next == last
                    && let Some(slice) = slices.last_mut()
                {
                    let slice: &mut Slice = slice;
                    slice.columns += 1;
                    continue;
                }
                let placement = &self.placements[&number];
                slices.push(Slice {
                    picture: placement.picture.clone(),
                    line,
                    column,
                    columns: 1,
                    from,
                    area: placement.area,
                    part: placement.part,
                    is_below_text: placement.is_below_text,
                });
            }
            wrapped = wrapped_after(row, wrapped);
        }
        slices
    }

    /// Shows what the edge of a narrower pane cut off. The emulator does not keep empty cells
    /// beyond it. What a program erased on the right of a picture comes back too, because it
    /// looks the same.
    pub fn widen<T>(&self, term: &mut Term<T>) {
        if self.placements.is_empty() {
            return;
        }
        let mut wrapped = 0;
        for line in (term.topmost_line().0..=term.bottommost_line().0).map(Line) {
            let row = &mut term.grid_mut()[line];
            for column in 1..row.len() {
                let before = &row[Column(column - 1)];
                if before.extra.is_none() || row[Column(column)] != Cell::default() {
                    continue;
                }
                let mark = before.hyperlink().and_then(|link| Mark::read(&link));
                let goes_on = mark.is_some_and(|mark| {
                    let placement = self.placements.get(&mark.placement);
                    let at = (wrapped + column).checked_sub(mark.start);
                    placement.zip(at).is_some_and(|(it, at)| at < usize::from(it.columns))
                });
                if goes_on {
                    let extra = before.extra.clone();
                    row[Column(column)].extra = extra;
                }
            }
            wrapped = wrapped_after(row, wrapped);
        }
    }

    fn of_placeholder(&self, at: &Placeholder) -> Option<u64> {
        let (number, _) = self.named(at.image()).filter(|_| at.image() != 0)?;
        let mut placements = self.placements.iter().rev();
        let found = placements.find(|(_, placement)| {
            placement.is_virtual
                && placement.picture.number == number
                && [0, placement.name].contains(&at.placement)
        });
        found.map(|(number, _)| *number)
    }
}

/// A server cannot have RuneDesk open files, so the data has to be in the commands.
fn check(command: &Command) -> Result<(), &'static str> {
    (command.medium == b'd').then_some(()).ok_or("EINVAL:only direct data is supported")
}

impl Placement {
    fn new(
        command: &Command,
        picture: Arc<Picture>,
        (cell_width, cell_height): (u16, u16),
    ) -> Result<Self, &'static str> {
        let whole = Vec2::from(picture.size.map(|side| side as f32));
        let from = Vec2::from(command.from.map(|side| side as f32)).min(whole);
        let part = command.part.map(|side| if side == 0 { f32::INFINITY } else { side as f32 });
        let part = Rect::from_min_size(from.to_pos2(), Vec2::from(part).min(whole - from));
        if !part.is_positive() {
            return Err("EINVAL:nothing of the picture is left");
        }
        let cell = vec2(f32::from(cell_width.max(1)), f32::from(cell_height.max(1)));
        let offset = Vec2::from(command.offset.map(|side| side as f32)).min(cell) / cell;
        // How many cells it takes in the size that it has.
        let natural = part.size() / cell;
        let wanted = [command.columns, command.rows].map(|count| count as f32);
        let area = match wanted {
            [0.0, 0.0] => Rect::from_min_size(offset.to_pos2(), natural),
            // The other side follows, so that the picture keeps its shape.
            [columns, 0.0] => sized(columns, natural.y * columns / natural.x),
            [0.0, rows] => sized(natural.x * rows / natural.y, rows),
            [columns, rows] if command.is_virtual => {
                // It keeps its shape and is in the middle.
                let scale = (columns / natural.x).min(rows / natural.y);
                Rect::from_center_size(pos2(columns / 2.0, rows / 2.0), natural * scale)
            }
            [columns, rows] => sized(columns, rows),
        };
        let count = |wanted: u32, end: f32| match wanted {
            0 => end.ceil().max(1.0) as u32,
            wanted => wanted,
        };
        let columns = count(command.columns, area.max.x);
        let rows = count(command.rows, area.max.y);
        Ok(Self {
            name: command.placement,
            is_virtual: command.is_virtual,
            columns: columns.min(u16::MAX.into()) as u16,
            rows: rows.min(MOST_ROWS) as u16,
            area,
            part: Rect::from_min_max(share(part.min, whole), share(part.max, whole)),
            is_below_text: command.depth < 0,
            picture,
        })
    }
}

fn sized(columns: f32, rows: f32) -> Rect {
    Rect::from_min_size(Pos2::ZERO, vec2(columns, rows))
}

fn share(at: Pos2, whole: Vec2) -> Pos2 {
    (at.to_vec2() / whole).to_pos2()
}

/// What tells a cell that it shows a part of a picture.
struct Mark {
    placement: u64,
    row: u16,
    /// How many cells of the same line are before the picture, also in the rows above if the
    /// line is wrapped. A pane with another width does not change that.
    start: usize,
}

/// How many cells of a line are in the rows above this one.
fn wrapped_before<T>(term: &Term<T>, line: Line) -> usize {
    let above = (term.topmost_line().0..line.0).rev();
    above.map_while(|line| wrapped(&term.grid()[Line(line)])).sum()
}

/// The same for the row below this one, which has `before` above it.
fn wrapped_after(row: &Row<Cell>, before: usize) -> usize {
    wrapped(row).map_or(0, |cells| before + cells)
}

/// How many cells of a line are in this row, if it goes on in the next one.
fn wrapped(row: &Row<Cell>) -> Option<usize> {
    let flags = row.last()?.flags;
    // A wide character did not fit, and what it left empty is only there in this width.
    let gap = flags.contains(Flags::LEADING_WIDE_CHAR_SPACER);
    flags.contains(Flags::WRAPLINE).then(|| row.len() - usize::from(gap))
}

impl Mark {
    fn read(link: &Hyperlink) -> Option<Self> {
        let mut parts = link.uri().strip_prefix(MARK)?.split(':');
        let mark = Self {
            placement: parts.next()?.parse().ok()?,
            row: parts.next()?.parse().ok()?,
            start: parts.next()?.parse().ok()?,
        };
        parts.next().is_none().then_some(mark)
    }

    fn link(&self) -> Hyperlink {
        let Self { placement, row, start } = self;
        Hyperlink::new(Some(""), format!("{MARK}{placement}:{row}:{start}"))
    }
}

/// Attaches a picture to the cells from the cursor on. They keep their text.
fn attach<T: EventListener>(
    term: &mut Term<T>,
    number: u64,
    placement: &Placement,
    keeps_cursor: bool,
) {
    let Point { mut line, column: Column(start) } = term.grid().cursor.point;
    let end = (start + usize::from(placement.columns)).min(term.columns());
    let mut wrapped = wrapped_before(term, line);
    for row in 0..placement.rows {
        let mut marked = Cell::default();
        let mark = Mark { placement: number, row, start: wrapped + start };
        marked.set_hyperlink(Some(mark.link()));
        for column in start..end {
            // All cells of the row share this memory.
            term.grid_mut()[line][Column(column)].extra.clone_from(&marked.extra);
        }
        if row + 1 == placement.rows {
            break;
        }
        wrapped = wrapped_after(&term.grid()[line], wrapped);
        if keeps_cursor {
            line += 1;
            if line > term.bottommost_line() {
                break;
            }
        } else {
            // It makes room at the bottom as text does.
            term.linefeed();
            line = term.grid().cursor.point.line;
        }
    }
    if !keeps_cursor {
        term.goto_col(end);
    }
}

#[cfg(test)]
mod tests {
    use base64::Engine;
    use base64::prelude::BASE64_STANDARD;

    use super::*;
    use crate::terminal::{GridSize, Terminal};

    /// Its cells have 10 pixels across and 20 down.
    fn terminal(columns: u16, lines: u16) -> Terminal {
        let mut terminal = Terminal::new(GridSize::DEFAULT);
        terminal.resize(GridSize { columns, lines }, (10, 20));
        terminal
    }

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut file = std::io::Cursor::new(Vec::new());
        let picture = RgbImage::from_pixel(width, height, image::Rgb([200, 30, 30]));
        picture.write_to(&mut file, image::ImageFormat::Png).unwrap();
        file.into_inner()
    }

    fn command(keys: &str, data: &[u8]) -> Vec<u8> {
        format!("\x1b_G{keys};{}\x1b\\", BASE64_STANDARD.encode(data)).into_bytes()
    }

    fn send(terminal: &mut Terminal, keys: &str, data: &[u8]) -> String {
        String::from_utf8(terminal.feed(&command(keys, data))).unwrap()
    }

    /// Line, first column, number of columns and the first cell of the picture.
    fn seen(terminal: &mut Terminal) -> Vec<(usize, usize, usize, [u16; 2])> {
        let slices = terminal.screen().pictures;
        slices.iter().map(|it| (it.line, it.column, it.columns, it.from)).collect()
    }

    #[test]
    fn a_picture_covers_the_cells_from_the_cursor_on_and_moves_with_them() {
        let mut terminal = terminal(20, 5);
        terminal.feed(b"one\r\n  ");
        assert_eq!(send(&mut terminal, "a=T,f=100,i=7", &png(35, 40)), "\x1b_Gi=7;OK\x1b\\");
        assert_eq!(seen(&mut terminal), [(1, 2, 4, [0, 0]), (2, 2, 4, [0, 1])]);
        let slice = &terminal.screen().pictures[0];
        assert_eq!((slice.area.size(), slice.part.size()), (vec2(3.5, 2.0), Vec2::splat(1.0)));
        // The cursor is behind its last line.
        terminal.feed(b"x\r\n4\r\n5\r\n6\r\n7");
        assert!(terminal.screen().text().starts_with("      x"), "{}", terminal.screen().text());
        assert_eq!(seen(&mut terminal), [(0, 2, 4, [0, 1])]);
        terminal.scroll(1);
        assert_eq!(seen(&mut terminal), [(0, 2, 4, [0, 0]), (1, 2, 4, [0, 1])]);
    }

    #[test]
    fn text_over_a_picture_takes_its_place() {
        let mut terminal = terminal(20, 5);
        send(&mut terminal, "a=T,f=100,i=7,c=6,r=2,C=1", &png(10, 10));
        assert_eq!(terminal.screen().cursor.map(|it| (it.line, it.column)), Some((0, 0)));
        terminal.feed(b"\x1b[1;3Hab");
        let expected = [(0, 0, 2, [0, 0]), (0, 4, 2, [4, 0]), (1, 0, 6, [0, 1])];
        assert_eq!(seen(&mut terminal), expected);
        terminal.feed(b"\x1b[2J");
        assert_eq!(seen(&mut terminal), []);
    }

    #[test]
    fn a_picture_at_the_edge_is_cut_or_makes_room() {
        let mut terminal = terminal(5, 3);
        terminal.feed(b"\x1b[3;4H");
        send(&mut terminal, "a=T,f=100,i=1,c=9,r=2,C=1", &png(10, 10));
        assert_eq!(seen(&mut terminal), [(2, 3, 2, [0, 0])]);
        send(&mut terminal, "a=p,i=1,c=2,r=2", b"");
        assert_eq!(seen(&mut terminal), [(1, 3, 2, [0, 0]), (2, 3, 2, [0, 1])]);
        // More of them than there are lines.
        send(&mut terminal, "a=p,i=1,c=1,r=4000000000", b"");
        assert_eq!(seen(&mut terminal).len(), 3);
    }

    #[test]
    fn a_picture_is_whole_again_once_there_is_room_for_it() {
        let mut terminal = terminal(20, 6);
        let resize = |terminal: &mut Terminal, columns| {
            terminal.resize(GridSize { columns, lines: 6 }, (10, 20));
            // The lines that it needs more push the first ones up.
            terminal.scroll(100);
            seen(terminal)
        };
        send(&mut terminal, "a=T,f=100,i=7,c=8,r=2", &png(10, 10));
        terminal.feed(b" after\r\nnext");
        let whole = [(0, 0, 8, [0, 0]), (1, 0, 8, [0, 1])];
        assert_eq!(seen(&mut terminal), whole);
        // The last row has text behind the picture, so the rest of it goes to the next line.
        let narrow = [(0, 0, 5, [0, 0]), (1, 0, 5, [0, 1]), (2, 0, 3, [5, 1])];
        assert_eq!(resize(&mut terminal, 5), narrow);
        assert_eq!(resize(&mut terminal, 7)[..2], [(0, 0, 7, [0, 0]), (1, 0, 7, [0, 1])]);
        assert_eq!(resize(&mut terminal, 20), whole);
        assert_eq!(terminal.screen().text(), "\n         after\nnext");
        // What was written over a part of it stays.
        terminal.feed(b"\x1b[1;6Hx");
        resize(&mut terminal, 6);
        assert_eq!(resize(&mut terminal, 20)[0], (0, 0, 5, [0, 0]));
    }

    #[test]
    fn a_program_can_make_up_the_link_of_a_picture() {
        let mut terminal = terminal(5, 3);
        send(&mut terminal, "a=t,f=100,i=7", &png(10, 10));
        send(&mut terminal, "a=p,i=7,c=9,r=1,C=1", b"");
        let placement = terminal.pictures.placements.keys().next().copied().unwrap();
        for (row, start) in [(0, usize::MAX), (u16::MAX, 0), (0, 0)] {
            let mark = Mark { placement, row, start }.link();
            terminal.feed(format!("\x1b[H\x1b]8;;{}\x1b\\abcde", mark.uri()).as_bytes());
            assert_eq!(seen(&mut terminal).len(), usize::from((row, start) == (0, 0)));
            for columns in [9, 5] {
                terminal.resize(GridSize { columns, lines: 3 }, (10, 20));
                terminal.screen();
            }
        }
    }

    #[test]
    fn a_picture_behind_a_wrapped_text_is_whole_again_too() {
        let mut terminal = terminal(10, 6);
        terminal.feed(&[b'x'; 17]);
        send(&mut terminal, "a=T,f=100,i=7,c=20,r=1", &png(10, 10));
        assert_eq!(seen(&mut terminal), [(1, 7, 3, [0, 0])]);
        terminal.resize(GridSize { columns: 50, lines: 6 }, (10, 20));
        assert_eq!(seen(&mut terminal), [(0, 17, 20, [0, 0])]);
    }

    #[test]
    fn a_picture_behind_a_full_screen_program_is_whole_again_afterwards() {
        let mut terminal = terminal(20, 6);
        let resize = |terminal: &mut Terminal, columns| {
            terminal.resize(GridSize { columns, lines: 6 }, (10, 20));
        };
        send(&mut terminal, "a=T,f=100,i=7,c=8,r=2", &png(10, 10));
        terminal.feed(b"\r\n");
        let whole = seen(&mut terminal);
        assert_eq!(whole, [(0, 0, 8, [0, 0]), (1, 0, 8, [0, 1])]);
        terminal.feed(b"\x1b[?1049h");
        for columns in [5, 7, 6, 20] {
            resize(&mut terminal, columns);
        }
        terminal.feed(b"\x1b[?1049l");
        assert_eq!(seen(&mut terminal), whole);
        // In a wrapped line, each width cuts it somewhere else.
        terminal.feed(b"\x1b[2J\x1b[H\x1b[3J");
        resize(&mut terminal, 12);
        terminal.feed(&[b'x'; 13]);
        send(&mut terminal, "a=p,i=7,c=20,r=1", b"");
        terminal.feed(b"\x1b[?1049h");
        for columns in [5, 10, 7, 50] {
            resize(&mut terminal, columns);
        }
        terminal.feed(b"\x1b[?1049l");
        assert_eq!(seen(&mut terminal), [(0, 13, 20, [0, 0])]);
        terminal.feed(b"\x1b[2J\x1b[H\x1b[3J");
        resize(&mut terminal, 20);
        send(&mut terminal, "a=p,i=7,c=8,r=2", b"");
        terminal.feed(b"\r\n");
        // The pane is still narrow when that program is over.
        terminal.feed(b"\x1b[?1049h");
        resize(&mut terminal, 5);
        terminal.feed(b"\x1b[?1049l");
        assert_eq!(seen(&mut terminal), [(0, 0, 5, [0, 0]), (1, 0, 5, [0, 1])]);
        resize(&mut terminal, 20);
        assert_eq!(seen(&mut terminal), whole);
    }

    #[test]
    fn a_picture_in_a_wrapped_line_starts_where_the_cursor_was() {
        let mut terminal = terminal(5, 6);
        terminal.feed(b"1234567");
        send(&mut terminal, "a=T,f=100,i=7,c=2,r=1", &png(10, 10));
        assert_eq!(seen(&mut terminal), [(1, 2, 2, [0, 0])]);
        terminal.resize(GridSize { columns: 20, lines: 6 }, (10, 20));
        assert_eq!(seen(&mut terminal), [(0, 7, 2, [0, 0])]);
    }

    #[test]
    fn a_picture_stays_behind_wide_characters() {
        // Each row has an empty cell at its end, where no other one fits.
        let mut terminal = terminal(5, 6);
        terminal.feed("漢漢漢".as_bytes());
        send(&mut terminal, "a=T,f=100,i=7,c=2,r=1", &png(10, 10));
        assert_eq!(seen(&mut terminal), [(1, 2, 2, [0, 0])]);
        terminal.resize(GridSize { columns: 20, lines: 6 }, (10, 20));
        assert_eq!(seen(&mut terminal), [(0, 6, 2, [0, 0])]);
    }

    #[test]
    fn placeholders_show_their_cell_of_a_picture() {
        let mut terminal = terminal(20, 5);
        assert_eq!(send(&mut terminal, "a=T,U=1,q=2,f=100,i=66051,c=3,r=2,p=1", &png(30, 40)), "");
        assert_eq!(seen(&mut terminal), []);
        // As Claude Code prints them, and then with as little as possible.
        terminal.feed(
            "\x1b[38;2;1;2;3m\u{10eeee}\u{305}\u{305}\u{10eeee}\u{305}\u{30d}\u{10eeee}\u{305}\u{30e}\
             \r\n\u{10eeee}\u{30d}\u{10eeee}\u{10eeee}\u{10eeee}\x1b[39m\u{10eeee}"
                .as_bytes(),
        );
        assert_eq!(seen(&mut terminal), [(0, 0, 3, [0, 0]), (1, 0, 3, [0, 1])]);
        assert_eq!(terminal.screen().text(), "");
        assert_eq!(send(&mut terminal, "a=d,d=I,i=66051,q=2", b""), "");
        assert_eq!(seen(&mut terminal), []);
    }

    #[test]
    fn a_picture_in_parts_is_one_and_the_first_part_says_what_it_is() {
        let mut terminal = terminal(20, 5);
        let file = png(20, 20);
        let (first, rest) = file.split_at(30);
        assert_eq!(send(&mut terminal, "a=T,f=100,i=3,m=1", first), "");
        assert_eq!(send(&mut terminal, "m=1", &rest[..9]), "");
        assert_eq!(send(&mut terminal, "m=0", &rest[9..]), "\x1b_Gi=3;OK\x1b\\");
        let picture = terminal.screen().pictures[0].picture.clone();
        assert_eq!(picture.decode(100).unwrap().resolution(), [20, 20]);
        assert_eq!(picture.decode(10).unwrap().resolution(), [10, 10]);
        // The rest of one never comes.
        send(&mut terminal, "a=T,f=100,i=4,m=1", first);
        terminal.restart();
        assert!(send(&mut terminal, "m=0", rest).is_empty());
        assert!(terminal.screen().pictures.iter().all(|slice| slice.picture.data == file));
    }

    #[test]
    fn plain_pixels_work_with_and_without_compression() {
        let mut terminal = terminal(20, 5);
        let pixels = [255, 0, 0, 0, 0, 255].repeat(4);
        let mut packed = flate2::write::ZlibEncoder::new(Vec::new(), Default::default());
        std::io::Write::write_all(&mut packed, &pixels).unwrap();
        let packed = packed.finish().unwrap();
        assert!(send(&mut terminal, "a=T,f=24,s=4,v=2,i=1", &pixels).contains("OK"));
        assert!(send(&mut terminal, "a=T,f=24,s=4,v=2,i=2,o=z", &packed).contains("OK"));
        for slice in terminal.screen().pictures {
            let picture = slice.picture.decode(100).unwrap();
            assert_eq!(picture.resolution(), [4, 2]);
            assert_eq!(picture.pixels()[1], egui::Color32::BLUE);
        }
        // It holds less than it says.
        assert!(send(&mut terminal, "a=T,f=32,s=9,v=9,i=3,o=z", &packed).contains("OK"));
        assert!(terminal.screen().pictures.last().unwrap().picture.decode(100).is_none());
    }

    #[test]
    fn a_program_hears_why_a_picture_does_not_work() {
        let mut terminal = terminal(20, 5);
        for (keys, data, reason) in [
            ("a=T,f=100", b"no picture".as_slice(), "EBADPNG"),
            ("a=T,f=24,s=2,v=2", b"abc", "ENODATA"),
            ("a=T,f=32,s=0,v=2", b"", "EINVAL"),
            ("a=T,f=32,s=4294967295,v=4294967295", b"abcd", "EFBIG"),
            ("a=T,f=7", b"abc", "EINVAL"),
            ("a=p", b"", "ENOENT"),
            ("a=f", b"", "ENOTSUP"),
            // Files of this computer are none of the server's business.
            ("a=T,f=100,t=f", b"/etc/passwd", "EINVAL"),
            ("a=q,f=100,t=t", b"/tmp/a.png", "EINVAL"),
        ] {
            let answer = send(&mut terminal, &format!("{keys},i=9"), data);
            assert!(answer.starts_with(&format!("\x1b_Gi=9;{reason}")), "{keys}: {answer:?}");
        }
        assert_eq!(seen(&mut terminal), []);
    }

    #[test]
    fn a_question_is_answered_before_the_one_that_follows_it() {
        let mut terminal = terminal(20, 5);
        let answers =
            terminal.feed(b"\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\\x1b[c\x1b[16t\x1b[6n");
        let answers = String::from_utf8(answers).unwrap();
        assert_eq!(answers, "\x1b_Gi=31;OK\x1b\\\x1b[6;20;10t\x1b[?6c\x1b[1;1R");
        let version = String::from_utf8(terminal.feed(b"\x1b[>0q")).unwrap();
        assert!(version.starts_with("\x1bP>|ghostty (RuneDesk "), "{version:?}");
        assert!(terminal.pictures.stored.is_empty());
    }

    #[test]
    fn deleting_takes_pictures_away_and_the_same_name_replaces_one() {
        let mut terminal = terminal(20, 5);
        send(&mut terminal, "a=T,f=100,i=1,p=1,C=1,c=1,r=1", &png(10, 10));
        send(&mut terminal, "a=p,i=1,p=2,C=1,c=1,r=2", b"");
        assert_eq!(seen(&mut terminal).len(), 2);
        send(&mut terminal, "a=d,d=I,i=1,p=2", b"");
        assert_eq!((seen(&mut terminal).len(), terminal.pictures.stored.len()), (0, 1));
        send(&mut terminal, "a=d,d=i,i=1", b"");
        assert!(send(&mut terminal, "a=p,i=1", b"").contains("OK"));
        send(&mut terminal, "a=d", b"");
        assert_eq!(seen(&mut terminal), []);
        send(&mut terminal, "a=T,f=100,i=1", &png(10, 10));
        assert_eq!((seen(&mut terminal).len(), terminal.pictures.stored.len()), (1, 1));
        // One with a number gets a name, and the program hears it.
        let answer = send(&mut terminal, "a=t,f=100,I=5", &png(10, 10));
        assert!(answer.ends_with(",I=5;OK\x1b\\") && !answer.contains("i=0"), "{answer:?}");
        assert!(send(&mut terminal, "a=p,I=5", b"").contains("OK"));
    }

    #[test]
    fn the_oldest_pictures_make_room_for_new_ones() {
        let mut terminal = terminal(20, 5);
        for image in 1..=MOST_PICTURES + 3 {
            send(&mut terminal, &format!("a=t,f=100,i={image},q=1"), &png(1, 1));
        }
        assert_eq!(terminal.pictures.stored.len(), MOST_PICTURES);
        assert!(send(&mut terminal, "a=p,i=3", b"").contains("ENOENT"));
        assert!(send(&mut terminal, "a=p,i=4", b"").contains("OK"));
        for _ in 0..MOST_PLACEMENTS + 3 {
            send(&mut terminal, "a=p,i=4,q=2,C=1", b"");
        }
        assert_eq!(terminal.pictures.placements.len(), MOST_PLACEMENTS);
        let pixels = vec![0; 16_000_000];
        for image in 1..6 {
            send(&mut terminal, &format!("a=t,f=32,s=4000,v=1000,i={image}"), &pixels);
        }
        assert_eq!(terminal.pictures.stored.len(), 4);
    }

    #[test]
    fn a_picture_lands_where_an_update_puts_it() {
        let mut terminal = terminal(20, 5);
        // The emulator keeps the whole update back until its end.
        terminal.feed(b"\x1b[?2026h\x1b[3;5H");
        send(&mut terminal, "a=T,f=100,i=1,c=2,r=1,C=1,q=2", &png(10, 10));
        terminal.feed(b"\x1b[?2026l");
        assert_eq!(seen(&mut terminal), [(2, 4, 2, [0, 0])]);
    }

    #[test]
    fn copied_text_has_nothing_of_a_picture() {
        let mut terminal = terminal(20, 5);
        terminal.feed("a \x1b[38;5;9m\u{10eeee}\u{305}\u{10eeee}\x1b[0m b".as_bytes());
        let spot = |column| crate::terminal::Spot { column, line: 0, right_half: false };
        terminal.select(crate::terminal::Select::Lines, spot(0));
        terminal.extend_selection(spot(3));
        assert_eq!(terminal.selected_text().as_deref(), Some("a  b\n"));
    }
}
