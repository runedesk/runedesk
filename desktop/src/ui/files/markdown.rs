//! How a Markdown file looks, for someone who reads it rather than changes it.

use std::ops::Range;

use egui::{Context, Frame, Margin, OpenUrl, ScrollArea, Ui, vec2};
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
/// What stays in sight from one page to the next.
const OVERLAP: f32 = 40.0;
/// More of an address than this says nothing new.
const LONGEST_SHOWN: usize = 80;

pub struct Page {
    is_shown: bool,
    is_too_deep: bool,
    parts: Vec<Range<usize>>,
    /// Whether it has not been drawn yet.
    is_new: bool,
    /// Where a link leads that does not open.
    elsewhere: Option<String>,
}

impl Page {
    /// `None` for a file that only has a text.
    pub fn of(file: &RemotePath, text: &str) -> Option<Self> {
        let name = file.name()?.to_string().to_ascii_lowercase();
        let is_markdown = [".md", ".markdown"].iter().any(|end| name.ends_with(end));
        let is_too_deep = is_markdown && is_too_deep(text);
        // There is nothing to read in an empty file, only something to write.
        let is_shown = !is_too_deep && !text.trim().is_empty();
        is_markdown.then(|| Self {
            is_shown,
            is_too_deep,
            parts: parts(text),
            is_new: true,
            elsewhere: None,
        })
    }

    /// Whether it is on the screen in place of the text.
    pub fn is_shown(&self) -> bool {
        self.is_shown
    }

    /// Goes from the text to the page, or back. The text may have changed since the last time.
    pub fn turn(&mut self, text: &str) {
        self.is_shown = !self.is_shown;
        self.is_too_deep = is_too_deep(text);
        self.parts = parts(text);
        self.elsewhere = None;
    }

    /// What there is to say above it.
    pub fn note(&self) -> Option<String> {
        if !self.is_shown {
            return None;
        }
        if self.is_too_deep {
            return Some(
                "Too much in this file is inside something else to preview it.".to_owned(),
            );
        }
        let to = self.elsewhere.as_ref()?;
        Some(format!("Only web addresses open from here. This link leads to “{to}”."))
    }

    pub fn show(&mut self, ui: &mut Ui, text: &str, height: f32) {
        let mut area = ScrollArea::vertical().id_salt("page").auto_shrink(false).max_height(height);
        if std::mem::take(&mut self.is_new) {
            // Otherwise it starts where someone left the file that was open before.
            area = area.vertical_scroll_offset(0.0);
        }
        area.show(ui, |ui| {
            ui.scroll_with_delta(vec2(0.0, scrolled(ui.ctx(), height)));
            Frame::new().inner_margin(Margin::symmetric(20, 16)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                if self.is_too_deep {
                    return;
                }
                ui.spacing_mut().item_spacing.y = 0.0;
                let mut clicked = None;
                for (index, part) in self.parts.iter().enumerate() {
                    let part = &text[part.clone()];
                    if index > 0 {
                        ui.add_space(space_above(part, tokens(ui.ctx()).shape.font_size()));
                    }
                    // It would open anything, and that could start a local program.
                    let view = TextView::markdown(part).open_links(false);
                    clicked = ui.push_id(index, |ui| view.show(ui)).inner.clicked_link.or(clicked);
                }
                if let Some(url) = clicked {
                    self.follow(ui.ctx(), url);
                }
            });
        });
    }

    fn follow(&mut self, ctx: &Context, url: String) {
        if is_web(&url) {
            self.elsewhere = None;
            ctx.open_url(OpenUrl::new_tab(url));
            return;
        }
        let mut shown: String = url.chars().take(LONGEST_SHOWN).collect();
        if shown.len() < url.len() {
            shown.push('…');
        }
        self.elsewhere = Some(shown);
    }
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

/// Whether drawing this could take more of the stack than there is. This only counts what
/// could be inside something else, so it may say so of a text that is just very unusual.
fn is_too_deep(text: &str) -> bool {
    let mut fences = Fences::default();
    let mut marks = 0;
    for line in text.split('\n') {
        // What is between fences is shown as it is.
        if fences.take(line) || line.trim().is_empty() {
            marks = 0;
            continue;
        }
        marks += line.chars().filter(|it| "*_~[<`".contains(*it)).count();
        if marks > MOST_MARKS || depth(line) > DEEPEST {
            return true;
        }
    }
    false
}

/// Splits the text after each table. Within one view all tables have the same name for egui,
/// so they would share their clicks and how far they are scrolled. Tables in the same list or
/// quote stay together, because a list that is split would start again.
fn parts(text: &str) -> Vec<Range<usize>> {
    let mut parts = Vec::new();
    let mut fences = Fences::default();
    let (mut start, mut at) = (0, 0);
    let (mut has_table, mut is_apart) = (false, false);
    let mut before = "";
    for line in text.split_inclusive('\n') {
        let was_open = fences.0.is_some();
        let is_code = fences.take(line);
        // These two end whatever is before them. Other lines need an empty one for that.
        let starts = is_code || is_heading(line) || is_apart && starts_block(line);
        if has_table && !was_open && starts {
            parts.push(start..at);
            (start, has_table) = (at, false);
        }
        has_table |= !is_code && before.contains('|') && is_below_table_head(line);
        is_apart = is_code || line.trim().is_empty();
        before = if is_code { "" } else { line };
        at += line.len();
    }
    parts.push(start..at);
    parts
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

/// The space that one view would leave between a table and this.
fn space_above(part: &str, size: f32) -> f32 {
    const USUAL: f32 = 12.0;
    let line = part.lines().next().unwrap_or_default().trim_end();
    let sizes = match line.len() - line.trim_start_matches('#').len() {
        _ if is_line_across(line) => 1.6,
        _ if !is_heading(part) => 0.0,
        1 => 1.8 * 1.1,
        2 => 4.0 / 3.0 * 1.6,
        3 => 17.0 / 15.0 * 1.4,
        4 => 1.4,
        5 => 14.0 / 15.0 * 1.4,
        _ => 13.0 / 15.0 * 1.4,
    };
    (size * sizes).max(USUAL).round()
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
        let rest = line.trim_start_matches(mark);
        if line.len() - rest.len() >= length && rest.trim().is_empty() {
            self.0 = None;
        }
        true
    }
}

/// The fence that starts here. One that is indented can belong to a list and end with it, so
/// what follows that one counts.
fn opened_fence(line: &str) -> Option<(char, usize)> {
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
            ' ' => 1,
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
    fn draw(text: String) {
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
        draw(format!("{}a", ">".repeat(DEEPEST)));
        draw(format!("{}a", "- ".repeat(DEEPEST)));
        draw((0..DEEPEST).map(|depth| format!("{}- a\n", "  ".repeat(depth))).collect());
        let half = MOST_MARKS / 2;
        draw(format!("{}{}", "*a ".repeat(half), "a* ".repeat(half)));
        draw(format!("{}a{}", "*".repeat(half), "*".repeat(half)));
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
            // Neither of these is a fence that goes on to the end.
            format!("- a\n  ```\n\n{}", ">".repeat(1000)),
            format!("``` `\n{}", ">".repeat(1000)),
            format!("```\n```\n{}", ">".repeat(1000)),
            format!("~~~\n```\n~~~~ \r\n{}", ">".repeat(1000)),
        ] {
            assert!(!page("/a.md", &text).unwrap().is_shown(), "{}", &text[..40]);
        }
    }

    #[test]
    fn a_text_is_split_after_its_tables_and_nowhere_else() {
        const TABLE: &str = "| a | b |\n|---|:-:|\n| 1 | 2 |\n";
        let split = |text: &str| -> Vec<String> {
            parts(text).into_iter().map(|part| text[part].to_owned()).collect()
        };
        for whole in [
            "",
            "# A\n\nText.\n\n- a\n\n- b\n",
            TABLE,
            // Nothing here is a table.
            "a | b\n\n---\n\nText.\n",
            "```\n| a |\n|---|\n\nText.\n```\n\nText.\n",
            // The list goes on.
            "1. a\n\n   | a |\n   |---|\n\n2. b\n\n   Text.\n",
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
    }

    /// The space between two parts has to be the one that a single view would leave.
    #[test]
    fn nobody_sees_where_a_text_is_split() {
        const TABLE: &str = "| a | b |\n|---|---|\n| 1 | 2 |\n\n";
        let height = |views: &[&str]| {
            let ctx = Context::default();
            let mut height = 0.0;
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let top = ui.cursor().top();
                for (index, view) in views.iter().enumerate() {
                    if index > 0 {
                        ui.add_space(space_above(view, tokens(ui.ctx()).shape.font_size()));
                    }
                    ui.push_id(index, |ui| TextView::markdown(view).show(ui));
                }
                height = ui.cursor().top() - top;
            });
            output.textures_delta.clear();
            height
        };
        for next in ["a", "# a", "## a", "### a", "#### a", "##### a", "###### a", "---", "> a"] {
            let whole = format!("{TABLE}{next}");
            assert_eq!(height(&[&whole]), height(&[TABLE, next]), "{next}");
        }
    }

    #[test]
    fn what_people_write_has_a_page() {
        let table = format!("| `a` | *b* |\n|---|---|\n{}\n", "| `a_b` | [c](d) |\n".repeat(200));
        for text in [
            &*format!("```\n{}\n{}\n```", ">".repeat(1000), "*".repeat(5000)),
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
