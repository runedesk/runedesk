//! Finding text in everything a terminal still remembers.

use alacritty_terminal::Term;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Direction, Point, Side};
use alacritty_terminal::term::search::{Match, RegexIter, RegexSearch};

pub struct Search {
    text: String,
    pattern: RegexSearch,
    /// The match the person is looking at.
    pub current: Option<Match>,
}

impl Search {
    /// `None` when there is nothing to look for.
    pub fn new(text: &str) -> Option<Self> {
        let text = text.to_lowercase();
        let pattern = RegexSearch::new(&literal(&text)).ok()?;
        (!text.is_empty()).then_some(Self { text, pattern, current: None })
    }

    /// Moves to the next match and returns where it starts.
    pub fn advance<T>(
        &mut self,
        term: &Term<T>,
        from: Point,
        direction: Direction,
    ) -> Option<Point> {
        // The far end of a match counts, so going back never finds the same one.
        let side = if direction == Direction::Left { Side::Right } else { Side::Left };
        self.current = term.search_next(&mut self.pattern, from, direction, side, None);
        self.current.as_ref().map(|found| *found.start())
    }

    /// Keeps the current match after new output moved everything up by some
    /// lines, unless it is gone or replaced by now.
    pub fn follow<T>(&mut self, term: &Term<T>, lines: usize) {
        let Some(found) = self.current.take() else { return };
        let moved = |point: &Point| Point::new(point.line - lines, point.column);
        let (start, end) = (moved(found.start()), moved(found.end()));
        let exists = start.line >= term.topmost_line();
        if exists && term.bounds_to_string(start, end).to_lowercase() == self.text {
            self.current = Some(start..=end);
        }
    }

    /// Every match between two points, in the order of the text.
    pub fn matches<T>(&mut self, term: &Term<T>, start: Point, end: Point) -> Vec<Match> {
        RegexIter::new(start, end, Direction::Right, term, &mut self.pattern).collect()
    }
}

/// Plain text as a pattern. Case is ignored when a pattern is all lower case.
fn literal(text: &str) -> String {
    let mut pattern = String::new();
    for character in text.chars() {
        // `\<` and `\>` mean word boundaries, and neither needs escaping.
        if character.is_ascii_punctuation() && !matches!(character, '<' | '>') {
            pattern.push('\\');
        }
        pattern.push(character);
    }
    pattern
}
