//! What a screen with files asks of a connection, for tests.

use std::path::{Path, PathBuf};

use runedesk::files::{Answer, Listing, Order, RemotePath, Ticket, Transfer, Work};
use runedesk::runtime::{Input, Progress};

use super::{Attempt, Client, until};

/// A screen with files: it numbers its orders and collects the answers.
pub struct Screen<'a> {
    client: &'a Client,
    attempt: &'a Attempt,
    pub ticket: u64,
}

impl<'a> Screen<'a> {
    pub fn of(client: &'a Client, attempt: &'a Attempt) -> Self {
        Self { client, attempt, ticket: 0 }
    }

    pub fn start(&mut self, work: Work) -> Ticket {
        self.ticket += 1;
        let ticket = Ticket(self.ticket);
        self.client.send(self.attempt, Input::Files(Order::Start(ticket, work)));
        ticket
    }

    pub fn stop(&self, ticket: Ticket) {
        self.client.send(self.attempt, Input::Files(Order::Stop(ticket)));
    }

    /// Everything that was said about some work so far.
    pub fn said(&self, ticket: Ticket) -> Vec<Answer> {
        // Picks before it copies, because a listing can be long.
        let reports = self.client.reports.lock().unwrap();
        let own = reports.iter().filter_map(|(connection, report)| match report {
            Progress::Files(it, answer)
                if *connection == self.attempt.connection && *it == ticket =>
            {
                Some(answer.clone())
            }
            _ => None,
        });
        own.collect()
    }

    /// How some work ended.
    pub fn end(&self, ticket: Ticket) -> Answer {
        until("the work is over", || {
            let last = self.said(ticket).pop();
            last.filter(|answer| !matches!(answer, Answer::Moved { .. }))
        })
    }

    pub fn do_it(&mut self, work: Work) -> Answer {
        let ticket = self.start(work);
        self.end(ticket)
    }

    pub fn list(&mut self, folder: &str) -> Listing {
        match self.do_it(Work::List(Some(path(folder)))) {
            Answer::Listed(listing) => listing,
            other => panic!("{other:?}"),
        }
    }

    pub fn refusal(&mut self, work: Work) -> String {
        match self.do_it(work) {
            Answer::Failed(reason) => reason,
            other => panic!("{other:?}"),
        }
    }

    pub fn download(&mut self, from: &str, to: &Path) -> Answer {
        self.do_it(Work::Transfer(Transfer::Download { from: path(from), to: to.to_owned() }))
    }

    pub fn upload(&mut self, from: &Path, to: &str, replace: bool) -> Answer {
        self.do_it(upload(from, to, replace))
    }
}

pub fn path(path: &str) -> RemotePath {
    RemotePath::new(path)
}

pub fn upload(from: &Path, to: &str, replace: bool) -> Work {
    Work::Transfer(Transfer::Upload { from: from.to_owned(), to: path(to), replace })
}

/// The text of a file, and whether there is more of it.
pub fn text(answer: Answer) -> (String, bool) {
    match answer {
        Answer::Read(preview) => (String::from_utf8(preview.contents.0).unwrap(), preview.is_cut),
        other => panic!("{other:?}"),
    }
}

pub fn names(listing: &Listing) -> Vec<String> {
    listing.entries().iter().map(|entry| entry.name.to_string()).collect()
}

/// Bytes that differ everywhere, so a part in the wrong place is noticed.
pub fn noise(length: usize) -> Vec<u8> {
    let mut state = 0x9e37_79b9_u32;
    let next = || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state as u8
    };
    std::iter::repeat_with(next).take(length).collect()
}

pub fn local(folder: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    let path = folder.join(name);
    std::fs::write(&path, bytes).unwrap();
    path
}

pub fn names_in(folder: &Path) -> Vec<String> {
    let entries = std::fs::read_dir(folder).unwrap();
    let mut names: Vec<_> =
        entries.map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
    names.sort();
    names
}
