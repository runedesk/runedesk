//! Finding saved profiles by typing. Drawing and Enter share the same order.

use crate::model::{Protocol, Session};

/// Which profiles the list shows before any search text is applied.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Filter {
    pub favorites: bool,
    pub recent: bool,
    pub protocol: Option<Protocol>,
    pub folder: Option<String>,
    pub tag: Option<String>,
}

impl Filter {
    pub fn is_active(&self) -> bool {
        self.count() > 0
    }

    /// How many separate conditions narrow the list.
    pub fn count(&self) -> usize {
        let conditions = [
            self.favorites,
            self.recent,
            self.protocol.is_some(),
            self.folder.is_some(),
            self.tag.is_some(),
        ];
        conditions.into_iter().filter(|on| *on).count()
    }

    fn allows(&self, session: &Session) -> bool {
        let fields = &session.fields;
        (!self.favorites || fields.favorite)
            && (!self.recent || session.last_used_at.is_some())
            && self.protocol.is_none_or(|protocol| protocol == fields.protocol)
            && self.folder.as_ref().is_none_or(|folder| fields.folder.as_ref() == Some(folder))
            && self.tag.as_ref().is_none_or(|tag| fields.tags.contains(tag))
    }
}

/// How well a word matched. Earlier variants are better.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Match {
    Exact,
    Prefix,
    Substring,
    Fuzzy,
}

/// The profiles a search found, best first.
#[derive(Debug, Default)]
pub struct Matches<'a> {
    /// Every word appears somewhere in these.
    pub close: Vec<&'a Session>,
    /// At least one word only matched as scattered letters.
    pub fuzzy: Vec<&'a Session>,
}

impl<'a> Matches<'a> {
    pub fn all(self) -> impl Iterator<Item = &'a Session> {
        self.close.into_iter().chain(self.fuzzy)
    }
}

/// Finds the profiles that pass the filter and contain every word. Equal
/// matches keep the library's order, or most recent first when the Recent
/// filter is on.
pub fn matching<'a>(sessions: &'a [Session], filter: &Filter, query: &str) -> Matches<'a> {
    let words = words(query);
    let mut found: Vec<(Rank, &Session)> = sessions
        .iter()
        .filter(|session| filter.allows(session))
        .filter_map(|session| Some((rank(session, &words)?, session)))
        .collect();
    found.sort_by_key(|(rank, session)| {
        let newest_first = filter.recent.then_some(std::cmp::Reverse(session.last_used_at));
        (*rank, newest_first)
    });
    let fuzzy =
        found.split_off(found.partition_point(|((worst, _), _)| *worst < Some(Match::Fuzzy)));
    let sessions = |found: Vec<(Rank, &'a Session)>| found.into_iter().map(|(_, it)| it).collect();
    Matches { close: sessions(found), fuzzy: sessions(fuzzy) }
}

/// Whether every word of the query appears in a command's name.
pub fn names(label: &str, query: &str) -> bool {
    let label = label.to_lowercase();
    words(query).iter().all(|word| label.contains(word))
}

fn words(query: &str) -> Vec<String> {
    query.split_whitespace().map(str::to_lowercase).collect()
}

/// The worst word decides first, then whether the name itself matched.
type Rank = (Option<Match>, bool);

fn rank(session: &Session, words: &[String]) -> Option<Rank> {
    let fields = &session.fields;
    let name = fields.name.to_lowercase();
    let place = match fields.protocol {
        Protocol::Local => fields.target(),
        _ => fields.host.clone(),
    };
    let mut others = vec![place.to_lowercase()];
    others.extend(fields.username.iter().chain(&fields.folder).map(|text| text.to_lowercase()));
    others.extend(fields.working_directory.iter().map(|path| path.to_lowercase()));
    others.extend(fields.tags.iter().map(|tag| tag.to_lowercase()));

    let (mut worst, mut outside_name) = (None, false);
    for word in words {
        let in_name = compare(&name, word);
        let elsewhere = others.iter().filter_map(|text| compare(text, word)).min();
        // Only for whole addresses. Otherwise “22” would find every SSH session.
        let elsewhere = elsewhere.or_else(|| {
            let bare = |text: &str| text.replace(['[', ']'], "");
            let target = word.contains('@').then(|| bare(&fields.target().to_lowercase()))?;
            compare(&target, &bare(word))
        });
        let best = match (in_name, elsewhere) {
            (Some(a), Some(b)) => a.min(b),
            (found, None) | (None, found) => found?,
        };
        outside_name |= in_name != Some(best);
        worst = worst.max(Some(best));
    }
    Some((worst, outside_name))
}

fn compare(text: &str, word: &str) -> Option<Match> {
    if text == word {
        Some(Match::Exact)
    } else if text.starts_with(word) {
        Some(Match::Prefix)
    } else if text.contains(word) {
        Some(Match::Substring)
    } else {
        is_subsequence(text, word).then_some(Match::Fuzzy)
    }
}

/// One or two letters appear in order in almost anything, so they never count.
fn is_subsequence(text: &str, word: &str) -> bool {
    let mut letters = text.chars();
    word.chars().count() >= 3 && word.chars().all(|wanted| letters.any(|letter| letter == wanted))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::SessionDraft;

    fn session(name: &str, host: &str, tags: &[&str]) -> Session {
        let mut fields = SessionDraft::new().fields;
        fields.name = name.into();
        fields.host = host.into();
        fields.username = Some("dev".into());
        fields.tags = tags.iter().map(|&tag| tag.into()).collect();
        Session {
            id: name.into(),
            fields,
            forwards: Vec::new(),
            last_used_at: None,
            created_at: 0,
            updated_at: 0,
            missing_credential: None,
        }
    }

    fn found(sessions: &[Session], filter: &Filter, query: &str) -> Vec<String> {
        matching(sessions, filter, query).all().map(|s| s.fields.name.clone()).collect()
    }

    #[test]
    fn ranks_exact_then_prefix_then_substring_then_fuzzy() {
        let sessions = [
            session("b-u-i-l-d", "a.example", &[]),
            session("rebuild", "b.example", &[]),
            session("builder", "c.example", &[]),
            session("Build", "d.example", &[]),
            session("nas", "e.example", &[]),
        ];
        let ranked = found(&sessions, &Filter::default(), "BUILD");
        assert_eq!(ranked, ["Build", "builder", "rebuild", "b-u-i-l-d"]);
    }

    #[test]
    fn scattered_letters_are_kept_apart_from_real_matches() {
        let sessions = [session("s-e-t-t-i-n-g-s", "a.example", &[]), session("nas", "b", &[])];
        let matches = matching(&sessions, &Filter::default(), "settings");
        assert_eq!((matches.close.len(), matches.fuzzy.len()), (0, 1));
        assert!(names("Open settings", "SETT open") && !names("Open settings", "stgs"));
    }

    #[test]
    fn ties_keep_the_saved_order_and_prefer_names() {
        let sessions = [
            session("one", "web.example", &["web"]),
            session("two", "x.example", &["web"]),
            session("web", "y.example", &[]),
        ];
        assert_eq!(found(&sessions, &Filter::default(), "web"), ["web", "one", "two"]);
        assert_eq!(found(&sessions, &Filter::default(), ""), ["one", "two", "web"]);
    }

    #[test]
    fn every_word_has_to_match() {
        let sessions = [session("build", "eu.example", &["ci"]), session("build2", "us", &[])];
        assert_eq!(found(&sessions, &Filter::default(), "build ci"), ["build"]);
        assert_eq!(found(&sessions, &Filter::default(), "build zz"), [""; 0]);
    }

    #[test]
    fn an_address_finds_the_session_it_belongs_to() {
        let sessions = [session("a", "one.example", &[]), session("b", "2001:db8::1", &[])];
        let by = |query: &str| found(&sessions, &Filter::default(), query);
        assert_eq!(by("dev@one.example:22"), ["a"]);
        assert_eq!(by("dev@[2001:db8::1]:22"), ["b"]);
        assert_eq!(by("dev@2001:db8::1"), ["b"]);
        assert_eq!(by("22"), [""; 0], "a port alone says nothing");
    }

    #[test]
    fn filters_narrow_the_same_list() {
        let mut sessions =
            [session("a", "a", &["x"]), session("b", "b", &[]), session("c", "c", &[])];
        sessions[1].fields.favorite = true;
        sessions[1].last_used_at = Some(1);
        sessions[2].last_used_at = Some(2);
        for (session, folder) in sessions.iter_mut().zip(["Lab", "Lab", "Office"]) {
            session.fields.folder = Some(folder.into());
        }
        sessions[0].fields.protocol = Protocol::Rdp;
        sessions[2].fields.protocol = Protocol::Rdp;
        let by = |filter: Filter| found(&sessions, &filter, "");
        assert_eq!(by(Filter { favorites: true, ..Filter::default() }), ["b"]);
        assert_eq!(by(Filter { recent: true, ..Filter::default() }), ["c", "b"]);
        assert_eq!(by(Filter { tag: Some("x".into()), ..Filter::default() }), ["a"]);
        let rdp = Filter { protocol: Some(Protocol::Rdp), ..Filter::default() };
        assert_eq!(by(rdp.clone()), ["a", "c"]);
        assert_eq!(by(Filter { folder: Some("Lab".into()), ..rdp }), ["a"], "each of them counts");
    }
}
