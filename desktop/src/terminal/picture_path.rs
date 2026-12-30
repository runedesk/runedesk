//! Finds the path of a picture in a line of text, as programs and people write it.

use std::ops::Range;

use crate::picture;

/// What is around a path, but not in one.
const AROUND: &str = "\"'`<>|";

/// The path at a byte of the text, if one is there. Of those with spaces, it only knows the
/// ones in quotes and those that start with a drive.
pub fn at(text: &str, at: usize) -> Option<Range<usize>> {
    let mut ends = ends(text).filter(|end| *end > at);
    // Another one can only start behind the first.
    let path = path_before(text, ends.next()?)?;
    path.contains(&at).then_some(path)
}

/// Where the name of a picture ends.
fn ends(text: &str) -> impl Iterator<Item = usize> {
    text.match_indices('.').filter_map(|(dot, _)| {
        let is_letter = |character: char| character.is_ascii_alphanumeric();
        let rest = &text[dot + 1..];
        let end = dot + 1 + rest.find(|character| !is_letter(character)).unwrap_or(rest.len());
        let mut after = text[end..].chars();
        let goes_on = match after.next() {
            Some('.') => after.next().is_some_and(char::is_alphanumeric),
            Some(next) => next.is_alphanumeric() || "_-/\\".contains(next),
            None => false,
        };
        // Any name will do in front of it.
        (!goes_on && picture::is_name_of_one(&format!("x{}", &text[dot..end]))).then_some(end)
    })
}

fn path_before(text: &str, end: usize) -> Option<Range<usize>> {
    let start = quoted(text, end).unwrap_or_else(|| unquoted(text, end));
    let path = &text[start..end];
    // People refer to files with this in Claude Code and Codex.
    let start = start + usize::from(path.starts_with('@'));
    picture::is_name_of_one(&text[start..end]).then_some(start..end)
}

/// The start of a path that has the same quotes on both sides.
fn quoted(text: &str, end: usize) -> Option<usize> {
    let quote = text[end..].chars().next().filter(|after| "\"'`".contains(*after))?;
    text[..end].rfind(quote).map(|start| start + 1)
}

fn unquoted(text: &str, end: usize) -> usize {
    let is_around = |character: char| {
        // Lines and frames are drawn with the last ones.
        AROUND.contains(character) || matches!(character, '\u{2500}'..='\u{259f}')
    };
    let before = &text[..end];
    let is_space = |character: char| character.is_whitespace() || is_around(character);
    let word = before.rfind(is_space).map_or(0, |space| after(text, space));
    if let Some(file) = before[word..].find("file://") {
        return word + file;
    }
    let mut start = word;
    let mut closed = Vec::new();
    for (index, character) in before[word..].char_indices().rev() {
        let index = word + index;
        let is_end = match character {
            ')' | ']' | '}' => {
                closed.push(character);
                false
            }
            '(' | '[' | '{' => closed.pop().is_none(),
            '=' | ',' => true,
            ':' => !is_drive(&before[..index], &before[index + 1..]),
            _ => false,
        };
        if is_end {
            start = after(text, index);
            break;
        }
    }
    let path = &before[start..];
    let is_part = start == word && path.contains(['/', '\\']) && !path.starts_with(['/', '~']);
    let starts_with_drive = path.get(1..2) == Some(":");
    if is_part && !starts_with_drive {
        // `C:\My pictures\new\a.png`, of which this is only the end.
        let text = &before[before.rfind(is_around).map_or(0, |found| after(text, found))..];
        let whole = text.rfind(':').filter(|colon| is_drive(&text[..*colon], &text[colon + 1..]));
        let whole = whole.map(|colon| end - text.len() + colon - 1);
        return whole.filter(|whole| is_one(&before[*whole..start], path)).unwrap_or(start);
    }
    start
}

/// Whether the words in front of the last part of a path belong to it. They do not in
/// `C:\in\data.csv to out\a.png`.
fn is_one(words: &str, last: &str) -> bool {
    let slash = |text: &str| text.chars().find(|character| "/\\".contains(*character));
    let is_file = |word: &str| {
        let word = word.trim_end_matches(|character: char| !character.is_alphanumeric());
        let end = word.rsplit_once('.').map_or("", |(_, end)| end);
        end.starts_with(char::is_alphabetic) && end.chars().all(char::is_alphanumeric)
    };
    slash(words) == slash(last) && !words.split_whitespace().any(is_file)
}

/// The position behind a character.
fn after(text: &str, index: usize) -> usize {
    index + text[index..].chars().next().map_or(0, char::len_utf8)
}

/// Whether a colon with this around it follows the letter of a drive.
fn is_drive(before: &str, after: &str) -> bool {
    let mut before = before.chars().rev();
    before.next().is_some_and(|letter| letter.is_ascii_alphabetic())
        && !before.next().is_some_and(char::is_alphanumeric)
        && after.starts_with(['/', '\\'])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The path at the first `^`, which is not part of the text.
    fn found(text: &str) -> Option<String> {
        let position = text.find('^').expect("a place to look at");
        let text = text.replace('^', "");
        at(&text, position).map(|path| text[path].to_owned())
    }

    #[test]
    fn a_path_is_found_wherever_it_is_mentioned() {
        for (text, path) in [
            ("^a.png", "a.png"),
            ("Saved to /tmp/x/ch^art-2.PNG.", "/tmp/x/chart-2.PNG"),
            ("Read(out/a^.jpg)", "out/a.jpg"),
            (r"Read(C:\out\a^.jpg)", r"C:\out\a.jpg"),
            ("![A plot](./p^lots/a_(1).webp), and", "./plots/a_(1).webp"),
            ("[Image: /tmp/^a.gif]", "/tmp/a.gif"),
            ("--output=^~/a.bmp", "~/a.bmp"),
            ("see @assets/lo^go.jpeg?", "assets/logo.jpeg"),
            ("src/main.rs:3:b^.png: not found", "b.png"),
            ("│../é/ü^.png│", "../é/ü.png"),
            ("a.png and ^b.png", "b.png"),
            ("`my new lo^go.png`", "my new logo.png"),
            (r#"open "D:\My pictures\a^ b.png" now"#, r"D:\My pictures\a b.png"),
            (r"in D:\My pic^tures\new\a.png", r"D:\My pictures\new\a.png"),
            (r"in D:\My pictures\new\a^.png", r"D:\My pictures\new\a.png"),
            (r"D:\My v1.2 pictures\a^.png", r"D:\My v1.2 pictures\a.png"),
            (r"C:\in\data.csv to out\a^.png", r"out\a.png"),
            (r"C:\in\b.png, out\a^.png", r"out\a.png"),
            (r"C:\in to out/a^.png", "out/a.png"),
            ("file:///srv/a%20b^.png", "file:///srv/a%20b.png"),
            ("  report.tar.p^ng", "report.tar.png"),
        ] {
            assert_eq!(found(text).as_deref(), Some(path), "{text}");
        }
    }

    #[test]
    fn other_text_is_not_a_path() {
        for text in [
            "^",
            "^.png",
            "a^ .png",
            "^a.pngs",
            "a^.png.txt",
            "a^.png/b",
            "^see a.png",
            "a.png^ b",
            "a.svg^",
            "^png",
            "a.png-^old",
            "x: ^ a.png",
        ] {
            assert_eq!(found(text), None, "{text}");
        }
    }
}
