//! Terminal output as it really arrives: cut anywhere, in bursts, and from
//! programs that take over the whole screen.

use std::time::{Duration, Instant};

use runedesk::terminal::{
    GridSize, LinkKind, Mark, SCROLLBACK, Screen, Select, Spot, TermMode, Terminal, Underline,
};

const SIZE: GridSize = GridSize { columns: 40, lines: 6 };

/// Styles, wide and combining characters, a redraw in the middle of a line,
/// a scroll region and a trip to the alternate screen.
const RECORDING: &str = "\x1b[1;32mdev@build\x1b[0m:\x1b[34m~\x1b[0m$ ls\r\n\
    caf\u{65}\u{301}  東京  🦀  ─┼─\r\n\
    \x1b[38;2;255;100;0mtrue\x1b[0m \x1b[48;5;24mindexed\x1b[0m \x1b[4:3mcurly\x1b[0m\r\n\
    loading 10%\rloading 99%\x1b[K\r\n\
    \x1b[?1049h\x1b[2J\x1b[Hfull screen\x1b[?1049l\
    \x1b[3;4r\x1b[4;1H\n\x1b[r\x1b[6;1Hdone";

fn terminal() -> Terminal {
    Terminal::new(SIZE)
}

fn spot(line: usize, column: usize, right_half: bool) -> Spot {
    Spot { column, line, right_half }
}

fn same(one: &Screen, other: &Screen) -> bool {
    one.cells == other.cells && one.cursor == other.cursor && one.history == other.history
}

#[test]
fn output_cut_at_any_byte_looks_the_same() {
    let bytes = RECORDING.as_bytes();
    let mut whole = terminal();
    whole.feed(bytes);
    let expected = whole.screen();
    assert!(expected.text().contains("cafe\u{301}  東京  🦀  ─┼─"), "{}", expected.text());

    for cut in 1..bytes.len() {
        let mut parts = terminal();
        parts.feed(&bytes[..cut]);
        parts.feed(&bytes[cut..]);
        assert!(same(&parts.screen(), &expected), "cut at byte {cut}");
    }
    for size in 1..8 {
        let mut parts = terminal();
        bytes.chunks(size).for_each(|chunk| drop(parts.feed(chunk)));
        assert!(same(&parts.screen(), &expected), "in pieces of {size}");
    }
}

#[test]
fn the_cursor_is_at_the_start_of_a_wide_character() {
    let cursor = |output: &str| {
        let mut terminal = terminal();
        terminal.feed(output.as_bytes());
        terminal.screen().cursor.map(|cursor| (cursor.line, cursor.column))
    };
    assert_eq!(cursor("a東\x1b[1;3H"), Some((0, 1)));
    for line in 1..=2 {
        // Deleting one cell leaves the second half alone at the edge.
        let half = format!("\x1b[{line};1H東\x1b[{line};1H\x1b[P");
        assert_eq!(cursor(&half), Some((line - 1, 0)));
    }
}

#[test]
fn a_cell_keeps_its_styles_and_width() {
    let mut terminal = terminal();
    terminal.feed("\x1b[1;3;9;4:3;58;2;9;8;7;31mx\x1b[0m東\x1b[7my\x1b[0;8mz".as_bytes());
    let screen = terminal.screen();
    let [styled, wide, rest, inverse, hidden] = &screen.cells[..5] else { unreachable!() };
    assert!(styled.bold && styled.italic && styled.struck);
    assert_eq!(styled.underline, Underline::Curly);
    assert_eq!(styled.underline_color.map(|it| (it.r, it.g, it.b)), Some((9, 8, 7)));
    assert_eq!((wide.character, wide.wide, rest.character), ('東', true, ' '));
    assert_eq!(inverse.background, Some(screen.cells[30].color), "the colours changed places");
    let behind = hidden.background.unwrap_or(inverse.color);
    assert_eq!(hidden.color, behind, "a hidden character is as dark as what is behind it");
}

#[test]
fn a_big_burst_keeps_the_last_lines_and_stays_quick() {
    let mut terminal = Terminal::new(GridSize { columns: 200, lines: 60 });
    let mut burst = String::new();
    for line in 0..60_000 {
        burst +=
            &format!("\x1b[3{}m{line:>8}\x1b[0m the quick brown fox jumps over it\r\n", line % 8);
    }
    let mut times = Vec::new();
    for chunk in burst.as_bytes().chunks(32 * 1024) {
        let started = Instant::now();
        terminal.feed(chunk);
        times.push(started.elapsed());
    }
    let screen = terminal.screen();
    assert_eq!(screen.history, SCROLLBACK);
    assert!(screen.text().contains("   59999 the quick brown fox"));
    // One chunk is the longest that drawing can be held up. The usual time counts,
    // because a busy computer can interrupt any of them.
    times.sort();
    let usual = times[times.len() / 2];
    assert!(usual < Duration::from_millis(100), "a chunk took {usual:?}");
}

#[test]
fn new_output_does_not_move_what_someone_is_reading() {
    let mut terminal = terminal();
    (0..50).for_each(|line| drop(terminal.feed(format!("line {line}\r\n").as_bytes())));
    terminal.scroll(20);
    let before = terminal.screen().text();
    (50..60).for_each(|line| drop(terminal.feed(format!("line {line}\r\n").as_bytes())));
    assert_eq!(terminal.screen().text(), before);
    assert_eq!(terminal.screen().cursor, None, "the cursor is out of sight");
    terminal.scroll_to_latest();
    assert!(terminal.screen().text().ends_with("line 59"));
}

#[test]
fn a_part_of_the_screen_that_scrolls_moves_nobody_who_reads_further_up() {
    for (region, newlines) in [("2;6", 8), ("2;6", 3_000), ("3;5", 20_000)] {
        let mut terminal = terminal();
        (0..10).for_each(|line| drop(terminal.feed(format!("line {line}\r\n").as_bytes())));
        terminal.scroll(1);
        let top = terminal.screen().text().lines().next().unwrap().to_owned();
        terminal.feed(format!("\x1b[{region}r\x1b[6;1H").as_bytes());
        for _ in 0..3 {
            terminal.feed("\n".repeat(newlines).as_bytes());
        }
        assert_eq!(terminal.scroll_position(), (1, 5), "{newlines} lines in {region}");
        assert_eq!(terminal.screen().text().lines().next(), Some(top.as_str()));
    }
}

#[test]
fn a_full_screen_program_leaves_no_scrollback() {
    let mut terminal = terminal();
    terminal.feed(b"\x1b[?1049h");
    (0..20).for_each(|_| drop(terminal.feed(b"row\r\n")));
    assert_eq!(terminal.screen().history, 0);
}

#[test]
fn a_full_screen_program_fills_the_pane_after_a_resize() {
    let mut terminal = terminal();
    terminal.feed(b"$ vim\r\n\x1b[?1049h\x1b[2J");
    let size = GridSize { columns: 61, lines: 17 };
    assert!(terminal.resize(size, (8, 16)));
    assert!(!terminal.resize(size, (8, 16)), "the same size again changes nothing");
    for line in 1..=size.lines {
        terminal.feed(format!("\x1b[{line};1H{}", "#".repeat(61)).as_bytes());
    }
    let screen = terminal.screen();
    assert_eq!(screen.cells.len(), 61 * 17);
    assert!(screen.cells.iter().all(|cell| cell.character == '#'));
    assert_eq!(screen.history, 0, "a full-screen program leaves no scrollback");
    terminal.feed(b"\x1b[?1049l");
    assert_eq!(terminal.screen().text(), "$ vim");
}

#[test]
fn a_pane_with_no_room_keeps_the_last_grid() {
    let mut terminal = terminal();
    for (columns, lines) in [(0, 0), (1, 5), (40, 0)] {
        assert!(!terminal.resize(GridSize { columns, lines }, (8, 16)));
    }
    assert_eq!(terminal.size(), SIZE);
}

#[test]
fn the_terminal_answers_questions_but_never_about_the_clipboard() {
    let mut terminal = terminal();
    assert_eq!(terminal.feed(b"ab\x1b[6n"), b"\x1b[1;3R");
    assert!(terminal.feed(b"\x1b[c").starts_with(b"\x1b[?"));
    assert_eq!(terminal.feed(b"\x1b]11;?\x07"), b"\x1b]11;rgb:1313/1313/1818\x07");
    assert_eq!(terminal.feed(b"\x1b[18t"), b"\x1b[8;6;40t");
    let clipboard = b"\x1b]52;c;c3R1ZmY=\x07\x1b]52;c;?\x07\x1b]52;p;?\x1b\\";
    assert_eq!(terminal.feed(clipboard), b"");
}

#[test]
fn an_unfinished_screen_update_is_shown_after_its_deadline() {
    let mut terminal = terminal();
    terminal.feed(b"\x1b[?2026hwaiting");
    assert_eq!(terminal.screen().text(), "");
    assert!(terminal.sync_deadline().is_some());
    terminal.end_sync();
    assert_eq!(terminal.screen().text(), "waiting");
    assert_eq!(terminal.sync_deadline(), None);
}

#[test]
fn selecting_copies_what_is_visible_without_the_line_wraps() {
    let mut terminal = terminal();
    let long = "a line that is longer than the forty columns of this grid";
    terminal.feed(format!("hello brave world\r\n{long}\r\n東京 cafe\u{301}").as_bytes());
    let mut select = |what, from, to| {
        terminal.select(what, from);
        terminal.extend_selection(to);
        terminal.selected_text()
    };
    let text = |text: &str| Some(text.to_owned());
    assert_eq!(select(Select::Characters, spot(0, 6, false), spot(0, 10, true)), text("brave"));
    assert_eq!(select(Select::Characters, spot(0, 6, true), spot(0, 6, true)), None);
    assert_eq!(select(Select::Words, spot(0, 8, false), spot(0, 8, false)), text("brave"));
    let whole = select(Select::Lines, spot(2, 3, false), spot(2, 3, false));
    assert_eq!(whole, text(&format!("{long}\n")));
    assert_eq!(
        select(Select::Characters, spot(3, 0, false), spot(3, 9, true)),
        text("東京 cafe\u{301}")
    );
    assert_eq!(select(Select::Block, spot(0, 0, false), spot(1, 3, true)), text("hell\na li"));
    // Dragging outside the pane selects up to its edge.
    let all = select(Select::Characters, spot(0, 0, false), spot(99, 999, true)).unwrap();
    assert!(all.starts_with("hello") && all.contains("cafe"));
    for right_half in [false, true] {
        let row = select(Select::Characters, spot(1, 0, false), spot(1, 40, right_half));
        assert_eq!(row, text(&long[..40]), "the last character is part of it");
    }
}

#[test]
fn a_block_without_any_width_copies_nothing() {
    let mut terminal = terminal();
    terminal.feed("#".repeat(80).as_bytes());
    // Down the right edge, from the last cell or from the space behind it.
    for (from, right_half) in [(39, true), (40, false), (41, true)] {
        terminal.select(Select::Block, spot(0, from, right_half));
        terminal.extend_selection(spot(1, 39, false));
        assert_eq!(terminal.selected_text(), None);
        terminal.extend_selection(spot(1, 38, false));
        assert_eq!(terminal.selected_text().as_deref(), Some("##\n##"));
    }
}

#[test]
fn a_gap_before_a_wide_character_copies_nothing() {
    for before in ["", "Zoo\r\n"] {
        let mut terminal = Terminal::new(GridSize { columns: 6, lines: 4 });
        terminal.feed(format!("{before}abcde東京x").as_bytes());
        let row = usize::from(!before.is_empty());
        terminal.select(Select::Characters, spot(row, 0, false));
        terminal.extend_selection(spot(row, 5, true));
        assert_eq!(terminal.selected_text().as_deref(), Some("abcde"));
        terminal.extend_selection(spot(row + 1, 3, true));
        assert_eq!(terminal.selected_text().as_deref(), Some("abcde東京"));
        // The usual way to take a whole line ends at the start of the next one.
        terminal.extend_selection(spot(row + 1, 0, false));
        assert_eq!(terminal.selected_text().as_deref(), Some("abcde"));
        // Only the gap itself, and a column that it is in.
        terminal.select(Select::Characters, spot(row, 5, false));
        terminal.extend_selection(spot(row, 5, true));
        assert_eq!(terminal.selected_text(), None);
        terminal.feed(b"\r\n123456");
        terminal.select(Select::Block, spot(row, 2, false));
        terminal.extend_selection(spot(row + 2, 5, true));
        assert_eq!(terminal.selected_text().as_deref(), Some("cde\n京x\n3456"));
        // A word that lost what came after the gap.
        terminal.feed(format!("\x1b[{};1H\x1b[2K", row + 2).as_bytes());
        terminal.select(Select::Words, spot(row, 0, false));
        assert_eq!(terminal.selected_text().as_deref(), Some("abcde"));
    }
}

#[test]
fn searching_goes_through_all_of_the_scrollback() {
    let mut terminal = terminal();
    for line in 0..200 {
        let text = if line % 50 == 7 { "an ERROR (code 1)" } else { "fine" };
        terminal.feed(format!("{line} {text}\r\n").as_bytes());
    }
    let current = |terminal: &mut Terminal| {
        let screen = terminal.screen();
        let row = screen.rows().position(|row| row.iter().any(|cell| cell.mark == Mark::Current));
        screen.text().lines().nth(row.unwrap()).unwrap().to_owned()
    };
    // Special characters are ordinary text, and case does not matter.
    assert!(terminal.find("error (CODE 1)"));
    assert_eq!(current(&mut terminal), "157 an ERROR (code 1)");
    assert!(terminal.find_next(true));
    assert_eq!(current(&mut terminal), "107 an ERROR (code 1)");
    assert!(terminal.find_next(false) && terminal.find_next(false));
    assert_eq!(current(&mut terminal), "7 an ERROR (code 1)", "it starts over at the end");
    // More output does not leave the highlight on the wrong text.
    (0..30).for_each(|_| drop(terminal.feed(b"more\r\n")));
    let screen = terminal.screen();
    for (index, cell) in screen.cells.iter().enumerate().filter(|(_, it)| it.mark != Mark::None) {
        assert!("error (code 1)".contains(cell.character.to_ascii_lowercase()), "cell {index}");
    }
    assert!(!terminal.find("nowhere") && !terminal.find(""));
    terminal.clear_search();
    assert!(terminal.screen().cells.iter().all(|cell| cell.mark == Mark::None));
}

/// The text of the current match, and the line it is in.
fn current(terminal: &mut Terminal) -> Option<(String, String)> {
    let screen = terminal.screen();
    let row = screen.rows().position(|row| row.iter().any(|cell| cell.mark == Mark::Current))?;
    let marked = screen.cells.iter().filter(|cell| cell.mark == Mark::Current);
    let line = screen.text().lines().nth(row).unwrap_or_default().to_owned();
    Some((marked.map(|cell| cell.character).collect(), line))
}

#[test]
fn a_search_goes_on_while_output_keeps_coming() {
    let line = |line: usize| {
        let error = if line.is_multiple_of(10) { " error" } else { "" };
        format!("{line}{error}\r\n")
    };
    // Also once the scrollback is full and forgets a line for each new one.
    for count in [100, SCROLLBACK + 2_000] {
        let mut terminal = terminal();
        (0..=count).for_each(|number| drop(terminal.feed(line(number).as_bytes())));
        assert!(terminal.find("error"));
        for step in 1..=8 {
            terminal.feed(line(count + step).as_bytes());
            assert!(terminal.find_next(true));
            let expected = format!("{} error", count - 10 * step);
            assert_eq!(current(&mut terminal), Some(("error".to_owned(), expected)));
        }
        // All of it in one piece, more than fits in at once.
        let burst: String = (0..3 * SCROLLBACK).map(line).collect();
        terminal.feed(burst.as_bytes());
        assert!(current(&mut terminal).is_none_or(|(marked, _)| marked == "error"));
        assert!(terminal.screen().history <= SCROLLBACK);
        // Someone clears everything.
        terminal.find("error");
        terminal.feed(b"\x1b[3J\x1b[2J\x1b[H");
        assert_eq!(current(&mut terminal), None);
    }
}

#[test]
fn a_match_does_not_outlive_its_text() {
    // In an update that a program never finishes.
    let mut one = terminal();
    one.feed(b"\r\na needle");
    assert!(one.find("needle"));
    one.feed(b"\x1b[?2026h\x1b[H\x1b[2Jsomething else entirely\r\nand more");
    one.end_sync();
    assert_eq!(current(&mut one), None);
    // When a program writes something else in its place.
    let mut one = terminal();
    one.feed(b"a needle");
    assert!(one.find("needle"));
    one.feed(b"\ra noodle");
    assert_eq!(current(&mut one), None);
    // In a pane that gets smaller, where its old place may not exist.
    for size in [(20, 6), (40, 2), (90, 20), (2, 1)] {
        let mut terminal = terminal();
        (0..30).for_each(|_| drop(terminal.feed(format!("{:>38}\r\n", "needle").as_bytes())));
        assert!(terminal.find("needle"));
        terminal.resize(GridSize { columns: size.0, lines: size.1 }, (8, 16));
        assert_eq!(current(&mut terminal), None);
        terminal.find_next(true);
        terminal.screen();
    }
}

#[test]
fn a_screen_full_of_matches_is_marked_quickly() {
    let mut terminal = Terminal::new(GridSize { columns: 300, lines: 100 });
    let row = "a-ab".repeat(75);
    terminal.feed(vec![row.as_str(); 100].join("\r\n").as_bytes());
    assert!(terminal.find("a"));
    let time = |terminal: &mut Terminal| {
        let started = Instant::now();
        let screen = terminal.screen();
        assert!(screen.cells.iter().all(|it| (it.character == 'a') == (it.mark != Mark::None)));
        started.elapsed()
    };
    // The best of a few, because other tests run at the same time.
    let best = (0..5).map(|_| time(&mut terminal)).min().unwrap();
    assert!(best < Duration::from_millis(150), "{best:?}");
}

#[test]
fn a_server_cannot_fill_a_cell_with_accents() {
    let mut terminal = terminal();
    terminal.feed(format!("e{}\x1b[4mx", "\u{301}".repeat(100_000)).as_bytes());
    let screen = terminal.screen();
    assert_eq!(screen.cells[0].accents.as_deref(), Some("\u{301}".repeat(8).as_str()));
    assert_eq!(screen.cells[1].accents, None);
}

#[test]
fn an_address_that_is_too_long_is_no_link() {
    let link = |start: &str, address: &str| {
        let mut terminal = terminal();
        terminal.feed(format!("{start}8;{address}\x1b\\docs\x1b]8;;\x1b\\").as_bytes());
        assert_eq!(terminal.screen().text().trim_start_matches('é'), "docs");
        terminal.link_at(1, 0).map(|link| link.url)
    };
    let fine = format!("https://a.example/{}", "x".repeat(3_000));
    assert_eq!(link("\x1b]", &format!(";{fine}")), Some(fine));
    // Half of one would lead somewhere else, and all of one could be of any size.
    let long = format!("https://a.example/{}&signature=1", "x".repeat(100_000));
    for start in ["\x1b]", "\x1bé]"] {
        assert_eq!(link(start, &format!(";{long}")), None);
        assert_eq!(link(start, &format!("id=synthetic;{long}")), None);
    }
}

#[test]
fn bold_text_has_the_text_colour_a_program_set() {
    let mut terminal = terminal();
    terminal.feed(b"\x1b]10;#000000\x07\x1b[1mbold\x1b[0mplain\x1b[1;31mred\x1b[0;31mred");
    let screen = terminal.screen();
    assert_eq!(screen.cells[0].color, screen.cells[4].color);
    assert!(screen.cells[9].color != screen.cells[12].color, "red still gets brighter");
}

#[test]
fn only_web_addresses_are_links() {
    let mut terminal = terminal();
    terminal.feed(b"see https://a.example/some/long/path/that/wraps?x=1, ok\r\n");
    terminal.feed(b"file:///etc/passwd javascript:alert(1)\r\n");
    terminal.feed(b"\x1b]8;;https://b.example/\x1b\\docs\x1b]8;;\x1b\\ ");
    terminal.feed(b"\x1b]8;;file:///bin/sh\x1b\\https://fake.example\x1b]8;;\x1b\\");
    let url = |line, column| terminal.link_at(column, line).map(|link| link.url);
    let wrapped = Some("https://a.example/some/long/path/that/wraps?x=1".to_owned());
    assert_eq!((url(0, 0), url(0, 4), url(1, 2)), (None, wrapped.clone(), wrapped));
    assert_eq!((url(1, 11), url(2, 3), url(2, 22)), (None, None, None));
    assert_eq!(url(3, 2).as_deref(), Some("https://b.example/"));
    let docs = terminal.link_at(2, 3).unwrap();
    assert_eq!((docs.start, docs.end), (Some((3, 0)), Some((3, 3))));
    // The text shows one address and the program attached another. The attached
    // one counts, and it is not a web address.
    assert_eq!(url(3, 8), None);
}

#[test]
fn the_path_of_a_picture_is_a_link_too() {
    let mut terminal = terminal();
    let columns = usize::from(SIZE.columns);
    terminal.feed(b"(p 1.png) https://a.example/b.png\r\n");
    let long = format!("/srv/{}/a.png", "x".repeat(columns));
    terminal.feed(format!("{long}\r\n").as_bytes());
    terminal.feed(b"\x1b]8;;file://build/srv/a%20b.png\x1b\\Image 1\x1b]8;;\x1b\\ ");
    terminal.feed(b"\x1b]8;;file:///srv/a.txt\x1b\\c.png\x1b]8;;\x1b\\ notes.txt");
    let found = |line, column| {
        let link = terminal.link_at(column, line)?;
        Some((link.kind, link.url, link.is_plain))
    };
    let picture = |path: &str, is_plain| Some((LinkKind::Picture, path.to_owned(), is_plain));
    assert_eq!(found(0, 1), None, "nobody can tell that this belongs to it");
    assert_eq!(found(0, 4), picture("1.png", true));
    let web = (LinkKind::Web, "https://a.example/b.png".to_owned(), true);
    assert_eq!(found(0, 20), Some(web));
    assert_eq!((found(1, 3), found(2, 3)), (picture(&long, true), picture(&long, true)));
    assert_eq!(found(3, 1), picture("/srv/a b.png", false), "the program says where it is");
    assert_eq!((found(3, 9), found(3, 16)), (None, None));
}

/// As programs do that draw the whole window, such as the sign-in of many tools.
#[test]
fn an_address_goes_on_in_the_next_line_if_it_fills_this_one() {
    let mut terminal = terminal();
    let columns = usize::from(SIZE.columns);
    let address = format!("https://a.example/?code={}", "x".repeat(2 * columns));
    let rows: Vec<_> = address.as_bytes().chunks(columns).collect();
    assert!(rows.len() == 3 && rows[2].len() < columns);
    for (row, text) in rows.iter().enumerate() {
        terminal.feed(format!("\x1b[{};1H", row + 1).as_bytes());
        terminal.feed(text);
    }
    terminal.feed(b"\x1b[4;1Hnext");
    for row in 0..3 {
        let link = terminal.link_at(2, row).unwrap();
        assert_eq!(link.url, address);
        let end = Some((2, rows[2].len() - 1));
        assert_eq!((link.start, link.end, link.is_plain), (Some((0, 0)), end, true));
    }
    assert_eq!(terminal.link_at(2, 3), None);
}

#[test]
fn a_link_says_whether_its_text_does_not_tell_where_it_leads() {
    let mut terminal = terminal();
    let mut is_plain = |text: &str| {
        terminal.feed(format!("\x1b[2J\x1b[H{text}").as_bytes());
        terminal.link_at(1, 0).unwrap().is_plain
    };
    let attached = |text: &str| format!("\x1b]8;;https://a.example/\x1b\\{text}\x1b]8;;\x1b\\");
    assert!(is_plain("https://a.example/"));
    assert!(is_plain(&attached("https://a.example/")));
    assert!(!is_plain(&attached("https://b.example/")));
    assert!(!is_plain(&attached("docs")));
    assert!(!is_plain("https://b.example@a.example/"), "it does not lead to b.example");
}

/// The server can print that much, and the mouse only has to be there.
#[test]
fn text_without_an_end_is_no_link() {
    let mut terminal = terminal();
    terminal.feed(format!("https://a.example/{}", "x".repeat(400_000)).as_bytes());
    let started = Instant::now();
    assert_eq!(terminal.link_at(1, 1), None);
    assert!(started.elapsed() < Duration::from_millis(50), "{:?}", started.elapsed());
}

#[test]
fn a_command_counts_as_unfinished_until_it_is_sent() {
    let mut terminal = terminal();
    // Nobody can see yet whether this has a prompt, but nobody typed anything either.
    assert!(!terminal.has_unfinished_command());
    terminal.feed(b"$ ");
    let mut after = |typed: &str| {
        terminal.note_input(typed.as_bytes());
        terminal.has_unfinished_command()
    };
    // Reports about the keyboard, which nobody typed, and Ctrl+L.
    assert_eq!([after("\x1b[I"), after("\x1b[O"), after("\x0c")], [false; 3]);
    assert_eq!([after("l"), after("s"), after("\x0c"), after("\r")], [true, true, true, false]);
    // It may not be empty just because it looks like that: the server can be slow.
    assert_eq!([after("x"), after("\x7f"), after("\x04")], [true; 3]);
    assert_eq!([after("\x03"), after("\x04"), after("\x0c")], [false; 3]);
    // It goes on in the next line, whether that is typed at once or key by key.
    assert_eq!([after("rm \\\r"), after("one\r")], [true, false]);
    assert_eq!([after("rm \\"), after("\r"), after("one"), after("\r")], [true, true, true, false]);
    // Pasted lines wait for Enter too.
    assert_eq!([after("\x1b[200~ls\rls\x1b[201~"), after("\r")], [true, false]);
}

#[test]
fn a_command_that_goes_on_in_the_next_line_is_unfinished() {
    for (typed, shown, is_unfinished) in [
        ("rm -rf \\", "\r\nmore: ", true),
        ("echo 'one", "\r\n> ", true),
        ("echo 'one", "\r\nquote> ", true),
        // What fish shows.
        ("echo 'one", "\r\n\x1b[8C", true),
        ("ls", "\r\ndev@build ~> ", false),
        ("ls", "\r\n# ", false),
    ] {
        let mut terminal = terminal();
        terminal.feed(b"$ ");
        terminal.note_input(typed.as_bytes());
        terminal.feed(typed.as_bytes());
        terminal.note_input(b"\r");
        terminal.feed(shown.as_bytes());
        assert_eq!(terminal.has_unfinished_command(), is_unfinished, "{typed} {shown:?}");
    }
}

#[test]
fn what_a_program_gets_is_not_a_command_for_the_shell() {
    // It takes the whole window, or only the server knows about it.
    for (start, end) in [("\x1b[?1049h", "\x1b[?1049l"), ("", "")] {
        for (typed, shown, is_unfinished) in [
            ("q", "$ ", false),
            // Up, and Ctrl+X.
            ("\x1b[A\x18", "$ ", false),
            // The program had ended before this, so the shell got it.
            ("rm old", "$ rm old", true),
            ("\x1b[A", "$ rm old", true),
            ("rm \\\r", "$ rm \\\r\nmore: ", true),
            // Nobody can tell what is new in there.
            ("q", "12:01 $ ", true),
            ("q", "", true),
        ] {
            let mut terminal = terminal();
            terminal.feed(b"$ ");
            terminal.note_input(b"less it\r");
            terminal.feed(format!("less it\r\n{start}").as_bytes());
            terminal.set_busy(start.is_empty());
            terminal.note_input(typed.as_bytes());
            terminal.feed(format!("{end}\r\n{shown}").as_bytes());
            terminal.set_busy(false);
            assert_eq!(terminal.has_unfinished_command(), is_unfinished, "{typed:?} {shown:?}");
        }
    }
}

#[test]
fn another_connection_starts_clean_below_the_old_output() {
    let mut terminal = terminal();
    terminal.feed(b"old output\r\n\x1b[?1049h\x1b[?1000h\x1b[?1006h\x1b[?2004h\x1b[?1h\x1b[?25l");
    terminal.feed(b"\x1b[31m\x1b[2;3r\x1b[?2026hunfinished \x1b[3");
    terminal.restart();
    assert_eq!(terminal.mode(), Terminal::new(SIZE).mode());
    terminal.feed(b"new shell");
    let screen = terminal.screen();
    assert!(screen.text().ends_with("new shell"), "{}", screen.text());
    assert!(screen.cursor.is_some());
    let new = screen.cells.iter().find(|cell| cell.character == 'n').unwrap();
    assert_eq!(new.color, Terminal::new(SIZE).screen().cells[0].color);
    terminal.scroll(100);
    assert!(terminal.screen().text().contains("old output"));
    assert!(!terminal.mode().intersects(TermMode::MOUSE_MODE));
}

#[test]
fn a_banner_cannot_control_the_terminal() {
    let mut terminal = terminal();
    terminal.print("Welcome\x1b[2J\x1b]0;x\x07\nAuthorized\r\nuse only");
    assert_eq!(terminal.screen().text(), "Welcome[2J]0;x\nAuthorized\nuse only");
}

#[test]
fn output_is_announced_once_until_someone_looks() {
    let mut terminal = terminal();
    assert!(terminal.announce());
    assert!(!terminal.announce());
    terminal.acknowledge();
    assert!(terminal.announce());
    // Nobody looked at the last output of a connection that is gone.
    terminal.restart();
    assert!(terminal.announce());
}
