//! How a Markdown file looks, for someone who reads it rather than changes it.

use std::collections::HashMap;
use std::ops::Range;

use egui::{Align, Context, Frame, Margin, OpenUrl, Rect, ScrollArea, Ui, vec2};
use fastframe_ui::{TextView, tokens};

use crate::files::RemotePath;
use crate::terminal::is_web;
use crate::ui::keys::{self, Command, Place};
use crate::ui::widgets;

/// How many lists and quotes can be inside each other. Each one takes some of the stack to
/// draw, and a file with more of them could end RuneDesk.
const DEEPEST: usize = 50;
/// How many marks one paragraph can have. They can be inside each other too.
const MOST_MARKS: usize = 2000;
/// How many cells one table can have. Each row takes as much memory as the longest one.
const MOST_CELLS: usize = 20_000;
/// How many lines can have something in them. All of them are drawn for every frame, also
/// those that are out of sight.
const MOST_LINES: usize = 10_000;
/// How many characters the view can go through for one paragraph. For some signs and for each
/// link it looks at the whole paragraph again.
const MOST_STEPS: usize = 200_000_000;
/// What stays in sight from one page to the next.
const OVERLAP: f32 = 40.0;
/// More of an address than this says nothing new.
const LONGEST_SHOWN: usize = 80;
/// What is above and below the page.
const EDGE: f32 = 16.0;

pub struct Page {
    is_shown: bool,
    /// `None` for a text that is not safe to draw.
    parts: Option<Vec<Part>>,
    /// Whether it has not been drawn yet.
    is_new: bool,
    /// Why a link led nowhere.
    problem: Option<String>,
}

impl Page {
    /// `None` for a file that only has a text.
    pub fn of(file: &RemotePath, text: &str) -> Option<Self> {
        let name = file.name()?.to_string().to_ascii_lowercase();
        let is_markdown = [".md", ".markdown"].iter().any(|end| name.ends_with(end));
        if !is_markdown {
            return None;
        }
        let parts = safe_parts(text);
        // There is nothing to read in an empty file, only something to write.
        let is_shown = parts.is_some() && !text.trim().is_empty();
        Some(Self { is_shown, parts, is_new: true, problem: None })
    }

    /// Whether it is on the screen in place of the text.
    pub fn is_shown(&self) -> bool {
        self.is_shown
    }

    /// Goes from the text to the page, or back. The text may have changed since the last time.
    pub fn turn(&mut self, text: &str) {
        self.is_shown = !self.is_shown;
        self.parts = safe_parts(text);
        self.problem = None;
    }

    /// What there is to say above it.
    pub fn note(&self) -> Option<String> {
        if !self.is_shown {
            return None;
        }
        match self.parts {
            Some(_) => self.problem.clone(),
            None => Some("There is too much in this file to preview it.".to_owned()),
        }
    }

    pub fn show(&mut self, ui: &mut Ui, text: &str, height: f32) {
        let mut area = ScrollArea::vertical().id_salt("page").auto_shrink(false).max_height(height);
        if std::mem::take(&mut self.is_new) {
            // Otherwise it starts where someone left the file that was open before.
            area = area.vertical_scroll_offset(0.0);
        }
        area.show(ui, |ui| {
            ui.scroll_with_delta(vec2(0.0, scrolled(ui.ctx(), height)));
            Frame::new().inner_margin(Margin::symmetric(20, EDGE as i8)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                let Some(parts) = &self.parts else { return };
                let (clicked, places) = draw(ui, text, parts);
                if let Some(url) = clicked {
                    self.problem = follow(ui, url, parts, &places);
                }
            });
        });
    }
}

/// Goes where a link leads, or returns why it does not.
fn follow(ui: &Ui, url: String, parts: &[Part], places: &[Rect]) -> Option<String> {
    if is_web(&url) {
        ui.ctx().open_url(OpenUrl::new_tab(url));
        return None;
    }
    let place = url.strip_prefix('#').and_then(|name| places.get(find(parts, name)?));
    if let Some(place) = place {
        ui.scroll_to_rect(place.expand2(vec2(0.0, EDGE)), Some(Align::TOP));
        return None;
    }
    let mut to: String = url.chars().take(LONGEST_SHOWN).collect();
    if to.len() < url.len() {
        to.push('…');
    }
    Some(if url.starts_with('#') {
        format!("This file has no heading “{to}”.")
    } else {
        format!("Only web addresses open from here. This link leads to “{to}”.")
    })
}

/// Draws all parts below each other. Returns the link that was clicked, and where each part is.
fn draw(ui: &mut Ui, text: &str, parts: &[Part]) -> (Option<String>, Vec<Rect>) {
    ui.spacing_mut().item_spacing.y = 0.0;
    let size = tokens(ui.ctx()).shape.font_size();
    let mut clicked = None;
    let mut places = Vec::with_capacity(parts.len());
    for (index, part) in parts.iter().enumerate() {
        if index > 0 {
            ui.add_space(part.space_above(size));
        }
        // It would open anything, and that could start a local program.
        let view = TextView::markdown(&text[part.text.clone()]).open_links(false);
        let view = ui.push_id(index, |ui| view.show(ui)).inner;
        places.push(view.response.rect);
        clicked = view.clicked_link.or(clicked);
    }
    (clicked, places)
}

/// Lets someone choose between the page and the text. Returns whether they did.
pub fn switch(ui: &mut Ui, page: &Page) -> bool {
    let mut is_shown = page.is_shown;
    widgets::choices(ui, &mut is_shown, &[true, false], |page| match page {
        true => "Preview",
        false => "Text",
    });
    is_shown != page.is_shown
}

/// How far the keyboard moves the page.
fn scrolled(ctx: &Context, height: f32) -> f32 {
    let page = (height - OVERLAP).max(OVERLAP);
    let keys = keys::pressed(ctx, Place::Preview).into_iter();
    keys.map(|key| if key == Command::PageUp { page } else { -page }).sum()
}

fn safe_parts(text: &str) -> Option<Vec<Part>> {
    is_safe(text).then(|| parts(text))
}

/// Whether drawing this neither ends RuneDesk nor keeps it busy for long, whatever the server
/// put into the file.
///
/// A paragraph or a table ends at an empty line at the latest, so this counts what is between
/// two of them. It does not look for what is code, where nothing would count: whoever finds a
/// text in which the view sees less code than this does could hide anything there. So it also
/// refuses some texts that are only very unusual.
fn is_safe(text: &str) -> bool {
    let mut lines = 0;
    let mut load = Load::default();
    text.split('\n').all(|line| {
        if line.trim().is_empty() {
            load = Load::default();
            return true;
        }
        lines += 1;
        load.add(line);
        lines <= MOST_LINES && depth(line) <= DEEPEST && load.is_safe()
    })
}

/// How much is between two empty lines.
#[derive(Default)]
struct Load {
    lines: usize,
    length: usize,
    /// Marks that can be inside each other.
    marks: usize,
    /// Marks and links for which the view goes through the whole paragraph.
    searches: usize,
    /// The most columns that a line could have in a table.
    columns: usize,
}

impl Load {
    fn add(&mut self, line: &str) {
        let count = |signs: &str| line.chars().filter(|it| signs.contains(*it)).count();
        let marks = count("*_~[");
        let links = line.matches("www.").count() + line.matches("://").count();
        self.lines += 1;
        self.length += line.len();
        self.marks += marks;
        self.searches += marks + count("])<`") + links;
        self.columns = self.columns.max(count("|"));
    }

    fn is_safe(&self) -> bool {
        self.marks <= MOST_MARKS
            && self.lines * self.columns <= MOST_CELLS
            && self.searches * self.length <= MOST_STEPS
    }
}

/// A piece of the text that is drawn by itself.
#[derive(Debug, PartialEq)]
struct Part {
    text: Range<usize>,
    /// What it starts with.
    first: Block,
    /// What is right above it.
    before: Block,
    /// What a link calls its heading.
    name: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Block {
    /// From 1, the largest, to 6.
    Heading(usize),
    /// A line across the page.
    Line,
    Other,
}

impl Part {
    /// The space that one view would leave here.
    fn space_above(&self, size: f32) -> f32 {
        const USUAL: f32 = 12.0;
        // How large the text of each heading is, and how much space it wants above it.
        let heading = |level| match level {
            1 => (size * 1.8, 1.1),
            2 => (size * 4.0 / 3.0, 1.6),
            3 => (size * 17.0 / 15.0, 1.4),
            4 => (size, 1.4),
            5 => (size * 14.0 / 15.0, 1.4),
            _ => (size * 13.0 / 15.0, 1.4),
        };
        let around_line = (size * 1.6).round();
        let below = match self.before {
            Block::Heading(level) => heading(level).0 * 0.35,
            Block::Line => around_line,
            Block::Other => USUAL,
        };
        let space = match (self.first, self.before) {
            (Block::Heading(level), Block::Heading(_)) => below + heading(level).0 * 0.25,
            (Block::Heading(level), _) => below.max(heading(level).0 * heading(level).1),
            (Block::Line, _) => below.max(around_line),
            (Block::Other, _) => below,
        };
        space.round()
    }
}

/// Splits the text before each heading and after each table.
///
/// A view does not say where its headings are, and links lead to them. All tables in one view
/// have the same name for egui, so they would share their clicks and how far they are
/// scrolled. What is in a list or a quote stays together, because a list that is split would
/// start again.
fn parts(text: &str) -> Vec<Part> {
    let part = |at, first, before| Part { text: at..at, first, before, name: None };
    let mut parts = vec![part(0, Block::Other, Block::Other)];
    let mut names = HashMap::new();
    let mut fences = Fences::default();
    let (mut is_empty, mut has_table, mut is_apart) = (true, false, true);
    let mut last = Block::Other;
    let (mut at, mut above) = (0, "");
    let mut lines = text.split_inclusive('\n').peekable();
    while let Some(line) = lines.next() {
        let was_open = fences.0.is_some();
        let is_code = fences.take(line);
        let starts = is_apart && !is_code && starts_block(line);
        let is_line = is_apart && !is_code && is_line_across(line.trim_end());
        let level = match lines.peek() {
            _ if is_code => None,
            _ if is_heading(line) => Some(line.len() - line.trim_start_matches('#').len()),
            // Not a line across, a quote or a table.
            Some(next) if starts && !is_line && !line.starts_with('>') && !line.contains('|') => {
                underlined(next)
            }
            _ => None,
        };
        let first = match level {
            Some(level) => Block::Heading(level),
            None if is_line => Block::Line,
            None => Block::Other,
        };
        if level.is_some() || has_table && !was_open && (starts || is_code) {
            if !is_empty {
                parts.push(part(at, first, last));
            }
            let part = parts.last_mut().expect("there is always one");
            part.first = first;
            part.name = level.map(|_| name(line, &mut names));
            has_table = false;
        }
        at += line.len();
        if level.is_some() && !is_heading(line) {
            // The line below the heading.
            at += lines.next().map_or(0, str::len);
        }
        parts.last_mut().expect("there is always one").text.end = at;
        has_table |= !is_code && above.contains('|') && is_below_table_head(line);
        let is_blank = !is_code && line.trim().is_empty();
        if !is_blank {
            (is_empty, last) = (false, first);
        }
        is_apart = is_code || is_blank || level.is_some();
        above = if is_code { "" } else { line };
    }
    parts
}

/// The heading that a line like this makes of the one above it.
fn underlined(line: &str) -> Option<usize> {
    let line = line.trim_end();
    let is_all = |mark| !line.is_empty() && line.chars().all(|it| it == mark);
    if is_all('=') { Some(1) } else { is_all('-').then_some(2) }
}

/// What a link calls this heading, the way GitHub does it: in small letters, with a dash for
/// each space, and without most other signs. The second one with the same name gets a number.
fn name(line: &str, names: &mut HashMap<String, usize>) -> String {
    let mut title = line.trim_start_matches('#').trim().to_owned();
    if let Some((before, "")) = title.trim_end_matches('#').rsplit_once(' ') {
        title.truncate(before.len());
    }
    // Only the text of a link is a part of the name, and nothing of a picture.
    for start in ["![", "]("] {
        while let Some(from) = title.find(start)
            && let Some(length) = title[from..].find(')')
        {
            title.replace_range(from..=from + length, "");
        }
    }
    let kept = title.trim().chars().filter(|it| it.is_alphanumeric() || "-_ ".contains(*it));
    let name = kept.collect::<String>().to_lowercase().replace(' ', "-");
    let count = names.entry(name.clone()).or_default();
    *count += 1;
    if *count == 1 { name } else { format!("{name}-{}", *count - 1) }
}

/// The part that a link to this name leads to.
fn find(parts: &[Part], name: &str) -> Option<usize> {
    let name = decoded(name).to_lowercase();
    let found = parts.iter().position(|part| part.name.as_ref() == Some(&name));
    // Browsers go to the start for these.
    found.or_else(|| matches!(&*name, "" | "top").then_some(0))
}

/// Links can have the bytes of a letter as `%C3%BC`.
fn decoded(text: &str) -> String {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let [first, after @ ..] = rest {
        let digit = |at: usize| after.get(at).and_then(|it| char::from(*it).to_digit(16));
        (rest, _) = match (first, digit(0), digit(1)) {
            (b'%', Some(high), Some(low)) => (&after[2..], bytes.push((high * 16 + low) as u8)),
            _ => (after, bytes.push(*first)),
        };
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

fn is_heading(line: &str) -> bool {
    let rest = line.trim_start_matches('#');
    (1..=6).contains(&(line.len() - rest.len())) && rest.starts_with([' ', '\r', '\n'])
}

/// Whether this cannot be a part of the list, the quote or the code above an empty line.
fn starts_block(line: &str) -> bool {
    !line.starts_with(char::is_whitespace) && (line.starts_with('>') || depth(line) == 0)
}

fn is_below_table_head(line: &str) -> bool {
    line.contains('-') && line.trim().chars().all(|it| "|-: \t>".contains(it))
}

fn is_line_across(line: &str) -> bool {
    line.len() >= 3 && ['-', '*', '_'].iter().any(|mark| line.chars().all(|it| it == *mark))
}

/// The fence that is open while someone goes through a text line by line.
#[derive(Default)]
struct Fences(Option<(char, usize)>);

impl Fences {
    /// Returns whether this line is a fence or between two.
    fn take(&mut self, line: &str) -> bool {
        let Some((mark, length)) = self.0 else {
            self.0 = opened_fence(line);
            return self.0.is_some();
        };
        if let Some(line) = outside_code(line) {
            let rest = line.trim_start_matches(mark);
            if line.len() - rest.len() >= length && rest.trim().is_empty() {
                self.0 = None;
            }
        }
        true
    }
}

/// The line without its indentation. With four spaces it would be code.
fn outside_code(line: &str) -> Option<&str> {
    let rest = line.trim_start_matches(' ');
    (line.len() - rest.len() < 4).then_some(rest)
}

/// The fence that starts here.
fn opened_fence(line: &str) -> Option<(char, usize)> {
    let line = outside_code(line)?;
    let mark = line.chars().next().filter(|it| matches!(it, '`' | '~'))?;
    let info = line.trim_start_matches(mark);
    let length = line.len() - info.len();
    (length >= 3 && !(mark == '`' && info.contains('`'))).then_some((mark, length))
}

/// How many lists and quotes this line can be in at most.
fn depth(line: &str) -> usize {
    // A list takes two columns at least, and a quote its mark.
    let (mut columns, mut quotes) = (0, 0);
    let mut rest = line;
    while let Some(next) = rest.chars().next() {
        let length = match next {
            '>' => {
                quotes += 1;
                rest = &rest[1..];
                continue;
            }
            '\t' => {
                columns += 4;
                rest = &rest[1..];
                continue;
            }
            // The view passes over every kind of space, not only the usual one.
            _ if next.is_whitespace() => next.len_utf8(),
            // The box of a task, which can have a list right after it.
            '[' if ["[ ]", "[x]", "[X]"].iter().any(|task| rest.starts_with(task)) => 3,
            // Without a space it is a line across the page, or part of a word.
            '-' | '+' | '*' if rest[1..].is_empty() || rest[1..].starts_with([' ', '\r', '\n']) => {
                1
            }
            '0'..='9' => {
                let after = rest.trim_start_matches(|it: char| it.is_ascii_digit());
                if !after.starts_with(['.', ')']) {
                    break;
                }
                rest.len() - after.len() + 1
            }
            _ => break,
        };
        columns += length;
        rest = &rest[length..];
    }
    quotes + columns / 2
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(name: &str, text: &str) -> Option<Page> {
        Page::of(&RemotePath::new(name), text)
    }

    /// Draws it with half of the stack that a program on Windows has.
    fn draw_alone(text: String) {
        let draw = move || {
            let ctx = Context::default();
            for _ in 0..2 {
                let mut page = page("/a.md", &text).unwrap();
                assert!(page.is_shown());
                let mut output =
                    ctx.run_ui(egui::RawInput::default(), |ui| page.show(ui, &text, 400.0));
                output.textures_delta.clear();
            }
        };
        std::thread::Builder::new().stack_size(512 * 1024).spawn(draw).unwrap().join().unwrap();
    }

    #[test]
    fn only_markdown_has_a_page_and_an_empty_file_starts_with_its_text() {
        for name in ["/a/README.md", "/a/readme.MD", "/a/b.markdown"] {
            assert!(page(name, "# Hello").unwrap().is_shown(), "{name}");
            assert!(!page(name, " \n").unwrap().is_shown(), "{name}");
        }
        for name in ["/a/notes.txt", "/a.md/notes", "/a/md", "/a/b.md.bak", "/"] {
            assert!(page(name, "# Hello").is_none(), "{name}");
        }
    }

    #[test]
    fn what_is_drawn_never_takes_the_whole_stack() {
        draw_alone(format!("{}a", ">".repeat(DEEPEST)));
        draw_alone(format!("{}a", "- ".repeat(DEEPEST)));
        draw_alone((0..DEEPEST).map(|depth| format!("{}- a\n", "  ".repeat(depth))).collect());
        let half = MOST_MARKS / 2;
        draw_alone(format!("{}{}", "*a ".repeat(half), "a* ".repeat(half)));
        draw_alone(format!("{}a{}", "*".repeat(half), "*".repeat(half)));
        let quotes = ">".repeat(DEEPEST);
        draw_alone(format!("{quotes}{}{}", "*a ".repeat(half), "a* ".repeat(half)));
    }

    #[test]
    fn a_text_with_too_much_inside_something_else_has_no_page() {
        let nested: String =
            (0..=DEEPEST + 1).map(|depth| format!("{}- a\n", "  ".repeat(depth))).collect();
        for text in [
            ">".repeat(100_000),
            "> ".repeat(100_000),
            "- ".repeat(100_000),
            "1. ".repeat(100_000),
            "- [ ] ".repeat(40_000),
            "- > ".repeat(60_000),
            nested,
            "*a ".repeat(40_000) + &"a* ".repeat(40_000),
            // Nothing that looks like code hides it, and no other kind of space.
            format!("```\n   ```\n{}", ">".repeat(1000)),
            format!("  ```\n```\n{}", ">".repeat(1000)),
            format!("- a\n  ```\n\n{}", ">".repeat(1000)),
            format!("```\n   ```\n{}", "*a ".repeat(4000)),
            format!("> a\n\u{a0}{}", ">".repeat(1000)),
            format!("- [ ] \u{a0}{}", ">".repeat(1000)),
        ] {
            assert!(!page("/a.md", &text).unwrap().is_shown(), "{}", &text[..40]);
        }
    }

    #[test]
    fn a_text_that_would_keep_the_view_busy_has_no_page() {
        const LONGEST: usize = crate::files::PREVIEW;
        for text in [
            // Its rows would take gigabytes.
            format!("{}|\n{}|\n{}", "|a".repeat(2000), "|-".repeat(2000), "a\n".repeat(8000)),
            "]".repeat(LONGEST),
            format!("www.a{}", ")".repeat(LONGEST - 5)),
            "www.a ".repeat(LONGEST / 6),
            "# a\n".repeat(LONGEST / 4),
            "a\n\n".repeat(LONGEST / 3),
        ] {
            assert!(!page("/a.md", &text).unwrap().is_shown(), "{}", &text[..40]);
        }
    }

    #[test]
    fn a_text_is_split_at_its_headings_and_tables_and_nowhere_else() {
        const TABLE: &str = "| a | b |\n|---|:-:|\n| 1 | 2 |\n";
        let split = |text: &str| -> Vec<String> {
            parts(text).into_iter().map(|part| text[part.text].to_owned()).collect()
        };
        for whole in [
            "",
            "Text.\n\n- a\n\n- b\n",
            "\n# A\n\nText.\n",
            TABLE,
            // Nothing here is a table or a heading.
            "a | b\n\n---\n\nText.\n",
            "```\n| a |\n|---|\n\nText.\n# a\n```\n\nText.\n",
            "  ```\n# a\n  ```\nText.\n",
            "```\n    ```\n# a\n   ```\nText.\n",
            "#a\n\n---\n---\n\n> a\n---\n",
            // The list goes on.
            "1. a\n\n   | a |\n   |---|\n\n   # A\n\n2. b\n\n   Text.\n",
        ] {
            assert_eq!(split(whole), [whole]);
        }
        for next in ["Text.\n", "| c |\n|---|\n", "---\n", "> a\n", "```\n\na\n```\n", "#\n"] {
            let first = format!("Text.\n\n{TABLE}\n");
            assert_eq!(split(&format!("{first}{next}")), [&*first, next]);
        }
        for next in ["## A\n\nText.\n", "```\n\na\n```\n"] {
            assert_eq!(split(&format!("{TABLE}{next}")), [TABLE, next], "without an empty line");
        }
        let in_list = "- a\n\n  | a |\n  |---|\n\n";
        assert_eq!(split(&format!("{in_list}{TABLE}")), [in_list, TABLE]);
        let headings = ["Text.\n", "# A\n", "B\r\n===\r\n", "C\n-\nText.\n\n", "D\n---"];
        assert_eq!(split(&headings.concat()), headings);
    }

    /// The space between two parts has to be the one that a single view would leave.
    #[test]
    fn nobody_sees_where_a_text_is_split() {
        let height = |text: &str, parts: &[Part]| {
            let ctx = Context::default();
            let mut height = 0.0;
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                let top = ui.cursor().top();
                draw(ui, text, parts);
                height = ui.cursor().top() - top;
            });
            output.textures_delta.clear();
            height
        };
        let blocks = [
            "| a | b |\n|---|---|\n| 1 | 2 |",
            "a",
            "# a",
            "## a",
            "### a",
            "#### a",
            "##### a",
            "###### a",
            "a\n===",
            "a\n---",
            "---",
            "> a",
            "- a",
            "```\na\n```",
        ];
        for before in blocks {
            for next in blocks {
                let text = format!("{before}\n\n{next}\n\n# b\n");
                let whole = Part {
                    text: 0..text.len(),
                    first: Block::Other,
                    before: Block::Other,
                    name: None,
                };
                let parts = parts(&text);
                assert!(parts.len() > 1);
                assert_eq!(height(&text, &parts), height(&text, &[whole]), "{text}");
            }
        }
    }

    #[test]
    fn links_call_headings_what_github_calls_them() {
        for (heading, name) in [
            ("# Known limits", "known-limits"),
            ("## What's new in 0.2.6?", "whats-new-in-026"),
            ("## A & B - `some_code` ##", "a--b---some_code"),
            ("### [The **guide**](https://example.com/a) here", "the-guide-here"),
            ("# ![logo](a.png) Name", "name"),
            ("# C#", "c"),
            ("# Über uns", "über-uns"),
            ("Title\n=====", "title"),
        ] {
            let parts = parts(heading);
            assert_eq!(parts[0].name.as_deref(), Some(name), "{heading}");
            assert_eq!(find(&parts, name), Some(0));
        }
        let parts = parts("Text.\n\n# Über\n\n# A\n\n# A\n\n```\n# B\n```\n");
        for (name, part) in [
            ("%C3%BCber", Some(1)),
            ("A", Some(2)),
            ("a-1", Some(3)),
            ("", Some(0)),
            ("top", Some(0)),
            ("b", None),
            ("a%", None),
            ("%zz%C3", None),
        ] {
            assert_eq!(find(&parts, name), part, "{name}");
        }
    }

    #[test]
    fn what_people_write_has_a_page() {
        let table = format!("| `a` | *b* |\n|---|---|\n{}\n", "| `a_b` | [c](d) |\n".repeat(200));
        for text in [
            &*format!("```\n{}```\n", "    if a[0] | b_c > 1 {\n".repeat(900)),
            &*"- [A name](https://example.com/a) and **more** of it.\n".repeat(400),
            &*format!("{}\n\n{}", "-".repeat(300), "*".repeat(300)),
            &*"A *word* and `another`.\n\n".repeat(5000),
            &*table,
            include_str!("../../../../README.md"),
            include_str!("../../../../docs/design.md"),
        ] {
            assert!(page("/a.md", text).unwrap().is_shown(), "{}", &text[..40]);
        }
    }
}
