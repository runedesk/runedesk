//! Finds the path of a picture in a line of text, as programs and people write it.

use std::ops::Range;

use crate::picture;

/// What is around a path, but not in one.
const AROUND: &str = "\"'`<>|";

/// What the path at a byte of the text can be, from the longest to the shortest, or nothing
/// if there is none. It is clear where one ends, but not always whether the words in front of
/// it belong to it. Of those with spaces, this only knows the ones in quotes and those that
/// start with a drive.
pub fn at(text: &str, at: usize) -> Vec<Range<usize>> {
    // Another one can only start behind the first.
    let Some(end) = ends(text).find(|end| *end > at) else { return Vec::new() };
    let starts = quoted(text, end).map_or_else(|| unquoted(text, end), |start| vec![start]);
    // People refer to files with this in Claude Code and Codex.
    let behind_sign = |start| start + usize::from(text[start..end].starts_with('@'));
    let paths = starts.into_iter().map(|start| behind_sign(start)..end);
    let is_fine =
        |path: &Range<usize>| path.contains(&at) && picture::is_name_of_one(&text[path.clone()]);
    paths.filter(is_fine).collect()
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

/// The start of a path that has the same quotes on both sides.
fn quoted(text: &str, end: usize) -> Option<usize> {
    let quote = text[end..].chars().next().filter(|after| "\"'`".contains(*after))?;
    text[..end].rfind(quote).map(|start| start + 1)
}

fn unquoted(text: &str, end: usize) -> Vec<usize> {
    let is_around = |character: char| {
        // Lines and frames are drawn with the last ones.
        AROUND.contains(character) || matches!(character, '\u{2500}'..='\u{259f}')
    };
    let before = &text[..end];
    let is_space = |character: char| character.is_whitespace() || is_around(character);
    let word = before.rfind(is_space).map_or(0, |space| after(text, space));
    if let Some(file) = before[word..].find("file://") {
        return vec![word + file];
    }
    let first_slash = before[word..].find(['/', '\\']).map_or(end, |slash| word + slash);
    let mut start = word;
    let mut shorter = None;
    let mut closed = Vec::new();
    for (index, character) in before[word..].char_indices().rev() {
        let index = word + index;
        let is_end = match character {
            ')' | ']' | '}' => {
                closed.push(character);
                false
            }
            '(' | '[' | '{' => closed.pop().is_none(),
            '=' | ',' => {
                // It is in a name in `/data/lr=0.01/a.png`, but not in `2026/12/30,a.png`.
                let may_go_on = first_slash < index
                    && !starts_itself(&before[index + 1..])
                    && !is_file(last_part(&before[..index]));
                if may_go_on {
                    shorter.get_or_insert(index + 1);
                }
                !may_go_on
            }
            ':' if is_drive(&before[..index], &before[index + 1..]) => {
                let drive = index - 1;
                // A folder can have such a name, on other systems than Windows.
                if !before[..drive].ends_with(['/', '\\']) {
                    start = drive;
                    break;
                }
                false
            }
            ':' => true,
            _ => false,
        };
        if is_end {
            start = after(text, index);
            break;
        }
    }
    let path = &before[start..];
    let mut starts = Vec::new();
    if start == word && !starts_itself(path) {
        // `C:\My pictures\a.png`, of which this is only the end.
        let words = &before[..start];
        let words = &words[words.rfind(is_around).map_or(0, |found| after(text, found))..];
        let colon = words.rfind(':');
        let colon = colon.filter(|colon| is_drive(&words[..*colon], &words[colon + 1..]));
        let words = colon.map(|colon| &words[colon - 1..]).filter(|words| is_one(words, path));
        starts.extend(words.map(|words| start - words.len()));
    }
    starts.push(start);
    starts.extend(shorter);
    starts
}

/// Whether a path does not go on from what is in front of it.
fn starts_itself(path: &str) -> bool {
    path.starts_with(['~', '@'])
        || path.trim_start_matches('.').starts_with(['/', '\\'])
        || path.get(1..2) == Some(":")
}

/// What is behind the last sign that can be between two names.
fn last_part(text: &str) -> &str {
    text.rsplit(['/', '\\', '=', ',']).next().unwrap_or_default()
}

/// Whether the words in front of the last part of a path belong to it. They do not in
/// `C:\in\data.csv to out\a.png` and `C:\out (see a.png)`.
fn is_one(words: &str, last: &str) -> bool {
    let slash = |text: &str| text.chars().find(|character| "/\\".contains(*character));
    let count = |bracket| words.matches(bracket).count() + last.matches(bracket).count();
    (slash(last).is_none() || slash(last) == slash(words))
        && count('(') == count(')')
        && !words.split_whitespace().any(is_file)
}

/// Whether a word ends like the name of a file.
fn is_file(word: &str) -> bool {
    let word = word.trim_end_matches(|character: char| !character.is_alphanumeric());
    let end = word.rsplit_once('.').map_or("", |(_, end)| end);
    end.starts_with(char::is_alphabetic) && end.chars().all(char::is_alphanumeric)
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

    /// What the path can be at the first `^`, which is not part of the text.
    fn all_found(text: &str) -> Vec<String> {
        let position = text.find('^').expect("a place to look at");
        let text = text.replace('^', "");
        at(&text, position).into_iter().map(|path| text[path].to_owned()).collect()
    }

    fn found(text: &str) -> Option<String> {
        all_found(text).into_iter().next()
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
            (r"see @C:\Users\me\a^.png", r"C:\Users\me\a.png"),
            ("-C:/x^/a.png", "C:/x/a.png"),
            (r"@C:\My pictures\new\a^.png", r"C:\My pictures\new\a.png"),
            ("/home/me/c:/a^.png", "/home/me/c:/a.png"),
            ("disks/c:/a^.png", "disks/c:/a.png"),
            (
                r"to C:\me\Screen^shot 2026-12-30 101010.png.",
                r"C:\me\Screenshot 2026-12-30 101010.png",
            ),
            (r"C:\My (old) out\a b^.png", r"C:\My (old) out\a b.png"),
            (r"C:\out (see a^.png)", "a.png"),
            (r"C:\in\b.png and a^.png", "a.png"),
            (r"C:\in or .\a^.png", r".\a.png"),
            ("/data/lr=0.01/pl^ot.png", "/data/lr=0.01/plot.png"),
            ("--out=runs/lr=.01,x/a^.png", "runs/lr=.01,x/a.png"),
            (r"C:\out\a,b^.png", r"C:\out\a,b.png"),
            ("out/a.png,out/b^.png", "out/b.png"),
            ("in/x=/out/b^.png", "/out/b.png"),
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

    #[test]
    fn a_path_that_is_not_clear_has_others_after_it() {
        for (text, paths) in [
            (r"to C:\me\out as pl^ot.png", &[r"C:\me\out as plot.png", "plot.png"][..]),
            (r"to C:\me\o^ut as plot.png", &[r"C:\me\out as plot.png"]),
            (r"C:\my dir\lr=1\a^.png", &[r"C:\my dir\lr=1\a.png", r"dir\lr=1\a.png", r"1\a.png"]),
            ("2026/12/30,pl^ot.png", &["2026/12/30,plot.png", "plot.png"]),
            ("in=src/x,out=dst/a^.png", &["src/x,out=dst/a.png", "dst/a.png"]),
            ("src/main.rs:3,b^.png", &["3,b.png", "b.png"]),
            ("/data/a^.png", &["/data/a.png"]),
            (r"D:\x C:\a^.png", &[r"C:\a.png"]),
            ("`my new lo^go.png`", &["my new logo.png"]),
        ] {
            assert_eq!(all_found(text), paths, "{text}");
        }
    }

    /// Any program can print anything, and a crash here would end all sessions.
    #[test]
    fn no_text_is_a_problem() {
        const PARTS: [&str; 14] =
            ["C", ":", "\\", "/", "@", " ", "\"", "(", ")", "=", "é", "│", ".png", "file://"];
        let mut texts = vec![String::new()];
        for _ in 0..4 {
            texts = texts.iter().flat_map(|it| PARTS.map(|part| format!("{it}{part}"))).collect();
            for text in &texts {
                let text = format!("{text}a.png");
                for place in 0..=text.len() {
                    for path in at(&text, place) {
                        assert!(picture::is_name_of_one(&text[path]), "{text} at {place}");
                    }
                }
            }
        }
    }
}
