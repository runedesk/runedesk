//! Web addresses and the paths of pictures in what a shell printed.

use alacritty_terminal::Term;
use alacritty_terminal::grid::{BidirectionalIterator, Dimensions};
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::point_to_viewport;

use super::{folder, picture_path};
use crate::picture;

/// How far an address may go on in each direction, in cells. It is looked for whenever the
/// mouse is over some text, and a server can print text without any end.
const REACH: usize = 8 * 1024;

/// An address can have thousands of characters. The name of a server has 253 at
/// most, so it always fits in.
const LONGEST_SHOWN: usize = 300;

/// What is behind a link.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkKind {
    Web,
    /// A picture on the computer of the shell.
    Picture,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    /// An address, or a path that may start in the folder of the shell.
    pub url: String,
    /// What the path may be instead, if nothing is there.
    pub or: Vec<String>,
    pub kind: LinkKind,
    /// The first and last cell, as line and column on the visible grid. A link
    /// can start above it or go on below, which leaves that end open.
    pub start: Option<(usize, usize)>,
    pub end: Option<(usize, usize)>,
    /// Whether the text there is just what [`Self::shown`] says.
    pub is_plain: bool,
}

impl Link {
    /// The address for someone who wants to know where it leads. That is never
    /// hidden behind a long user name, which can look like an address itself.
    pub fn shown(&self) -> String {
        let mut shown = match self.kind {
            LinkKind::Web => self.with_server_first(),
            LinkKind::Picture => self.url.clone(),
        };
        if let Some((end, _)) = shown.char_indices().nth(LONGEST_SHOWN) {
            shown.truncate(end);
            shown.push('…');
        }
        shown
    }

    fn with_server_first(&self) -> String {
        let (scheme, rest) = self.url.split_once("://").unwrap_or_default();
        // Browsers skip more slashes, and take one that leans back for a slash.
        let rest = rest.trim_start_matches(['/', '\\']);
        let (server, path) = rest.split_at(rest.find(['/', '\\', '?', '#']).unwrap_or(rest.len()));
        let server = match server.rsplit_once('@') {
            Some((_, server)) => format!("…@{server}"),
            None => server.to_owned(),
        };
        format!("{scheme}://{server}{path}")
    }
}

/// Whether a browser opens this, and nothing else does.
pub fn is_web(url: &str) -> bool {
    let is_web = ["http://", "https://"].iter().any(|scheme| {
        url.get(..scheme.len()).is_some_and(|start| start.eq_ignore_ascii_case(scheme))
    });
    // An address that was too long ends in a control character.
    is_web && !url.chars().any(char::is_control)
}

/// The link at a point, either printed there or attached by the program. Only web addresses
/// and pictures count: anything else could start a local program.
pub fn at<T>(term: &Term<T>, point: Point) -> Option<Link> {
    let one = |(text, start, end)| (vec![text], start, end);
    let (texts, start, end) = match term.grid()[point].hyperlink() {
        Some(_) => attached(term, point).map(one),
        None => printed(term, point).map(one).or_else(|| printed_path(term, point)),
    }?;
    let is_address = |text: &&String| is_web(text);
    let (url, or, kind) = match texts.first().filter(is_address) {
        Some(url) => (url.clone(), Vec::new(), LinkKind::Web),
        None => {
            let mut paths = texts.iter().filter_map(|text| path(text));
            (paths.next()?, paths.collect(), LinkKind::Picture)
        }
    };
    let offset = term.grid().display_offset();
    let visible = |point| point_to_viewport(offset, point).map(|at| (at.line, at.column.0));
    let (start_seen, end_seen) = (visible(start), visible(end));
    let mut link = Link { url, or, kind, start: start_seen, end: end_seen, is_plain: false };
    // It adds line ends where a program broke the text itself.
    link.is_plain = term.bounds_to_string(start, end).replace('\n', "") == link.shown();
    Some(link)
}

/// The path of a picture, which may be written as an address.
fn path(text: &str) -> Option<String> {
    let path = match text.strip_prefix("file://") {
        Some(rest) => {
            let path = folder::decode(&rest.as_bytes()[rest.find('/')?..])?;
            let path = String::from_utf8(path).ok()?;
            // `/C:/a.png`
            let has_drive = path.get(2..3) == Some(":");
            if has_drive { path[1..].to_owned() } else { path }
        }
        None if text.contains("://") => return None,
        None => text.to_owned(),
    };
    let is_fine = picture::is_name_of_one(&path) && !path.chars().any(char::is_control);
    is_fine.then_some(path)
}

/// A link the program made itself, whose text can say anything.
fn attached<T>(term: &Term<T>, point: Point) -> Option<(String, Point, Point)> {
    let link = term.grid()[point].hyperlink()?;
    let same = |cell: &Cell| cell.hyperlink().is_some_and(|other| other == link);
    let (first, last) = (term.line_search_left(point), term.line_search_right(point));
    let (mut start, mut end) = (point, point);
    let mut before = term.grid().iter_from(point);
    for _ in 0..REACH {
        if start == first || !before.prev().is_some_and(|cell| same(cell.cell)) {
            break;
        }
        start = before.point();
    }
    let mut after = term.grid().iter_from(point);
    for _ in 0..REACH {
        if end == last || !after.next().is_some_and(|cell| same(cell.cell)) {
            break;
        }
        end = after.point();
    }
    Some((link.uri().to_owned(), start, end))
}

/// An address in the text. It goes on in the next line if it fills this one to the end:
/// programs that draw the whole window break long addresses themselves, and do not say so.
fn printed<T>(term: &Term<T>, point: Point) -> Option<(String, Point, Point)> {
    if !may_belong_to_one(&term.grid()[point]) {
        return None;
    }
    let mut before = term.grid().iter_from(point);
    let mut start = point;
    let mut left = 0;
    while before.prev().is_some_and(|cell| may_belong_to_one(cell.cell)) {
        start = before.point();
        left += 1;
        if left == REACH {
            return None;
        }
    }
    let (mut text, mut points) = (String::new(), Vec::new());
    let mut cell = Some(&term.grid()[start]);
    let mut after = term.grid().iter_from(start);
    while let Some(next) = cell.filter(|cell| may_belong_to_one(cell)) {
        if points.len() > left + REACH {
            return None;
        }
        if !next.flags.intersects(SPACERS) {
            text.push(next.c);
            text.extend(next.zerowidth().into_iter().flatten());
        }
        points.push((text.len(), after.point()));
        cell = after.next().map(|next| next.cell);
    }
    let scheme = ["https://", "http://"].iter().filter_map(|scheme| text.find(scheme)).min()?;
    let url = without_punctuation(&text[scheme..]);
    let ends_at = |length: usize| points.iter().find(|(end, _)| *end >= length).map(|(_, at)| *at);
    let (start, end) = (ends_at(scheme + 1)?, ends_at(scheme + url.len())?);
    let has_server = !url.ends_with("://");
    (has_server && (start..=end).contains(&point)).then(|| (url.to_owned(), start, end))
}

/// What the path of a picture in the text can be, and where the first of them is. It goes on
/// in the next line as an address does.
fn printed_path<T>(term: &Term<T>, point: Point) -> Option<(Vec<String>, Point, Point)> {
    let grid = term.grid();
    let is_full = |line: Line| {
        let last = &grid[line][term.last_column()];
        !last.c.is_whitespace() || last.flags.intersects(SPACERS | Flags::WRAPLINE)
    };
    let most = (REACH / term.columns()) as i32;
    let above = (1..=most).map(|lines| point.line - lines);
    let above = above.take_while(|line| *line >= term.topmost_line() && is_full(*line));
    let first = above.last().unwrap_or(point.line);
    let below = (0..most).map(|lines| point.line + lines);
    let below = below.take_while(|line| *line < term.bottommost_line() && is_full(*line));
    let last = below.last().map_or(point.line, |line| line + 1);

    let (mut text, mut points) = (String::new(), Vec::new());
    for line in (first.0..=last.0).map(Line) {
        for column in (0..term.columns()).map(Column) {
            let cell = &grid[line][column];
            if !cell.flags.intersects(SPACERS) {
                points.push((text.len(), Point::new(line, column)));
                text.push(cell.c);
                text.extend(cell.zerowidth().into_iter().flatten());
            }
        }
    }
    // The other half of a wide character belongs to the first.
    let position = points.partition_point(|(_, at)| *at <= point).checked_sub(1)?;
    let paths = picture_path::at(&text, points[position].0);
    let path = paths.first()?;
    let cell_at = |byte: usize| points[points.partition_point(|(start, _)| *start <= byte) - 1].1;
    let (start, end) = (cell_at(path.start), cell_at(path.end - 1));
    Some((paths.into_iter().map(|path| text[path].to_owned()).collect(), start, end))
}

/// What a wide character leaves empty beside it.
const SPACERS: Flags = Flags::WIDE_CHAR_SPACER.union(Flags::LEADING_WIDE_CHAR_SPACER);

/// Whether an address can have this, as it is usually printed.
fn may_belong_to_one(cell: &Cell) -> bool {
    let is_fine = !cell.c.is_control() && !r#" <>"\^`{|}"#.contains(cell.c);
    (is_fine || cell.flags.intersects(SPACERS)) && cell.hyperlink().is_none()
}

/// Leaves out the punctuation around an address, but keeps brackets that are
/// part of it, as in `https://en.wikipedia.org/wiki/Rust_(fungus)`.
fn without_punctuation(text: &str) -> &str {
    let mut url = text;
    while let Some(last) = url.chars().next_back() {
        let opening = match last {
            ')' => '(',
            ']' => '[',
            '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '*' => '\0',
            _ => break,
        };
        let count = |wanted: char| url.chars().filter(|character| *character == wanted).count();
        if opening != '\0' && count(opening) >= count(last) {
            break;
        }
        url = &url[..url.len() - last.len_utf8()];
    }
    url
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn punctuation_after_an_address_is_not_part_of_it() {
        for (text, url) in [
            ("https://a.example/b.", "https://a.example/b"),
            ("https://a.example/b),", "https://a.example/b"),
            ("https://a.example/Rust_(fungus)", "https://a.example/Rust_(fungus)"),
            ("https://a.example/?q=1&r=[2]", "https://a.example/?q=1&r=[2]"),
            ("https://[2001:db8::1]:8443/", "https://[2001:db8::1]:8443/"),
        ] {
            assert_eq!(without_punctuation(text), url);
        }
    }

    #[test]
    fn a_shown_address_always_names_its_server() {
        let shown = |url: String| {
            let kind = LinkKind::Web;
            Link { url, or: Vec::new(), kind, start: None, end: None, is_plain: true }.shown()
        };
        let long = "x".repeat(1_000);
        for (url, expected) in [
            ("https://a.example:8443/b?c=d#e".to_owned(), "https://a.example:8443/b?c=d#e"),
            ("https://a.example".to_owned(), "https://a.example"),
            (format!("https://bank.example:{long}@evil.example/b"), "https://…@evil.example/b"),
            (format!("https:///bank.example:{long}@evil.example"), "https://…@evil.example"),
            (
                "https://evil.example\\@bank.example/".to_owned(),
                "https://evil.example\\@bank.example/",
            ),
            ("https://a.example/?to=@b".to_owned(), "https://a.example/?to=@b"),
        ] {
            assert_eq!(shown(url), expected);
        }
        let cut = shown(format!("https://a.example/{long}"));
        assert!(cut.starts_with("https://a.example/xxx") && cut.ends_with("x…"));
        assert_eq!(cut.chars().count(), LONGEST_SHOWN + 1);
    }
}
