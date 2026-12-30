//! Looks up which folder the shell is in, on a channel beside it. Linux knows
//! that of every process, so the shell does not have to say anything, and nothing
//! is typed into it to find out.
//!
//! It also has the shell go to another folder when someone wants that. This types a
//! command, but only once the server has said that the shell waits for one.

use std::time::Duration;

use russh::client::{Handle, Msg};
use russh::{Channel, ChannelMsg, ChannelReadHalf};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::sync::{Notify, watch};
use tokio::task::yield_now;
use tokio::time::{sleep, timeout};

use super::handler::Handler;
use super::tunnel::Sending;
use super::{READY_WITHIN, beside, describe};
use crate::attempt::{Report, announce};
use crate::files::{Answer as Outcome, RemotePath, Ticket};
use crate::runtime::Progress;
use crate::terminal::{Lookup, SharedTerminal};
use crate::working_directory;

/// How long after some output the shell should be done with a command.
const SETTLE: Duration = Duration::from_millis(100);
/// The shortest time between two questions.
const PACE: Duration = Duration::from_millis(500);
/// How long the server may take for an answer.
const PATIENCE: Duration = Duration::from_secs(10);
/// How often it may find no shell. One that was just started may not be there yet.
const TRIES: usize = 3;
/// More than the longest folder and a greeting before it.
const ANSWER_LIMIT: usize = 64 * 1024;

/// Answers each line it reads, between `START` and `END`: with a folder, with
/// `?` if it finds no shell, or with nothing while another program runs in it.
///
/// If there is something in the line, the shell also has to wait for a command, and must
/// not run a script. A shell that lets people edit a command reads every key by itself
/// while it waits, and has the terminal collect whole lines again as soon as it does
/// anything else.
///
/// With `program` in the line, the folder is the one of whatever has the keyboard.
///
/// The shell is the process with a terminal that the same server process started
/// as this one, or as one of those before this one. If other shells run inside
/// it, the one that has the keyboard counts. A program that has it may well go to
/// other folders, but nobody who types is there.
///
/// It goes to `sh` in single quotes and has the same limits as the script for
/// the statistics.
const SCRIPT: &str = concat!(
    // Somebody may have a variable of this name.
    "[ -r /proc/$$/stat ] || exit; l=; ",
    "while read -r q; do ",
    "if [ -z \"$l\" ]; then p=$$; ",
    "while [ -z \"$l\" ] && { read -r s < /proc/$p/stat; } 2>/dev/null; do ",
    // What comes after the name: the state, the parent, the group, the session,
    // the terminal, and the group that has the keyboard there.
    "set -- ${s##*) }; p=$2; [ \"$p\" -gt 1 ] || break; ",
    "for f in /proc/[0-9]*/stat; do ",
    "{ read -r s < $f; } 2>/dev/null || continue; ",
    "f=${f%/stat}; f=${f#/proc/}; set -- ${s##*) }; ",
    "[ \"$2 $4\" = \"$p $f\" ] && [ \"$5\" != 0 ] && { l=$f; break; }; ",
    "done; done; fi; ",
    "printf \"\\001\"; ",
    "if [ \"$l\" ] && { read -r s < /proc/$l/stat; } 2>/dev/null; then ",
    "set -- ${s##*) }; f=$6; n=; { read -r n < /proc/$f/comm; } 2>/dev/null; ",
    "if [ \"$q\" != program ]; then ",
    "[ \"$f$q\" = \"$l\" ] || case $n in ",
    "sh|ash|bash|dash|zsh|fish|ksh|ksh93|mksh|csh|tcsh|nu|pwsh|xonsh|elvish) ;; *) f=-;; esac; ",
    "if [ \"$q\" ]; then ",
    "case $({ stty -a < /proc/$f/fd/0; } 2>/dev/null) in *-icanon*) ;; *) f=-;; esac; ",
    // A script is an argument that is no option.
    "a=$({ tr \"\\000\" \" \" < /proc/$f/cmdline; } 2>/dev/null); ",
    "case \" ${a#* }\" in *\\ [!\\ -]*) f=-;; esac; fi; fi; ",
    "cd -P /proc/$f/cwd 2>/dev/null && pwd -P; ",
    // Nobody could unmount or remove the folder while this is in it.
    "cd /; ",
    "else l=; printf \"?\"; fi; ",
    "printf \"\\000\" || exit; ",
    "done",
);
const START: u8 = 1;
const END: u8 = 0;

/// Where the shell should go, and what the answer is for.
#[derive(Clone)]
pub struct Destination {
    pub ticket: Ticket,
    pub folder: RemotePath,
}

/// The shell that this looks after.
pub struct Shell<'a> {
    pub terminal: SharedTerminal,
    /// Hears of all output.
    pub printed: &'a Notify,
    /// Types into it.
    pub typing: UnboundedSender<Vec<u8>>,
    pub wish: watch::Receiver<Option<Destination>>,
}

/// Looks whenever something was printed, as long as `wanted` last said so.
pub async fn serve(
    connection: &Handle<Handler>,
    wanted: UnboundedReceiver<bool>,
    shell: Shell<'_>,
    report: Report,
) {
    let tell = |lookup| {
        if shell.terminal.lock().set_lookup(lookup) {
            announce(&shell.terminal, &report);
        }
    };
    let talk = |channel| async {
        // Nobody may go by what this found once it no longer looks.
        let _forgetting = Forgetting(&shell.terminal);
        look_after(channel, &shell, &tell, &report).await
    };
    beside::serve(connection, wanted, talk, |_| tell(Lookup::Impossible)).await;
}

struct Forgetting<'a>(&'a SharedTerminal);

impl Drop for Forgetting<'_> {
    fn drop(&mut self) {
        self.0.lock().set_lookup(Lookup::Pending);
    }
}

/// Returns why it cannot go on. The script ends with the channel, and that with
/// this.
async fn look_after(
    channel: Channel<Msg>,
    shell: &Shell<'_>,
    tell: &impl Fn(Lookup),
    report: &Report,
) -> String {
    let (channel, questions) = channel.split();
    let questions = Sending::new(questions);
    if let Err(error) = questions.exec(true, format!("sh -c '{SCRIPT}'")).await {
        return describe(&error);
    }
    let mut answers = Answers { channel, unread: Vec::new() };
    let mut tries = 0;
    // What someone wanted while nobody looked is long over.
    let mut wishes = shell.wish.clone();
    wishes.mark_unchanged();
    let mut wish: Option<Destination> = None;
    // The shell is on its way. The next folder shows how that ended.
    let mut on_the_way = None;
    let tell_about = |ticket, outcome| report(Progress::Files(ticket, outcome));
    loop {
        let inputs = shell.terminal.lock().inputs();
        let question: &[u8] = if wish.is_some() { b"waits?\n" } else { b"\n" };
        let answer = async {
            tokio::select! {
                answer = answers.next() => answer,
                // This waits until the server takes it, and it may never do so.
                Err(error) = questions.data_bytes(question) => Err(describe(&error)),
            }
        };
        match timeout(PATIENCE, answer).await {
            Ok(Ok(Answer::Folder(folder))) => {
                let is_there = wish.as_ref().is_some_and(|wish| wish.folder == folder);
                shell.terminal.lock().set_busy(false);
                tell(Lookup::Found(folder));
                if let Some(ticket) = on_the_way.take() {
                    tell_about(ticket, Outcome::Done);
                }
                if let Some(Destination { ticket, folder }) = wish.take() {
                    if is_there {
                        tell_about(ticket, Outcome::Done);
                    } else if let Err(reason) = shell.send_to(&folder, inputs) {
                        tell_about(ticket, Outcome::Failed(reason.to_owned()));
                    } else {
                        on_the_way = Some(ticket);
                    }
                }
            }
            Ok(Ok(Answer::Busy)) => {
                shell.terminal.lock().set_busy(true);
                if let Some(Destination { ticket, .. }) = wish.take() {
                    let reason = "The terminal stayed in its folder, because something else may \
                                  be running in it.";
                    tell_about(ticket, Outcome::Failed(reason.to_owned()));
                }
            }
            Ok(Ok(Answer::NoShell)) => {
                tries += 1;
                if tries == TRIES {
                    return "The server does not show its shell.".to_owned();
                }
                sleep(PACE).await;
                continue;
            }
            Ok(Err(reason)) => return reason,
            Err(_) => {
                let seconds = PATIENCE.as_secs();
                return format!("The server did not answer for {seconds} seconds.");
            }
        }
        tries = 0;
        let output = async {
            sleep(PACE - SETTLE).await;
            shell.printed.notified().await;
            sleep(SETTLE).await;
        };
        tokio::select! {
            () = output => {}
            Ok(()) = wishes.changed() => wish = wishes.borrow_and_update().clone(),
        }
    }
}

/// Opens a channel to ask for the folder of a program. `None` if the server does not.
pub async fn beside_program(connection: &Handle<Handler>) -> Option<Channel<Msg>> {
    timeout(READY_WITHIN, connection.channel_open_session()).await.ok()?.ok()
}

/// The folder of the program that has the keyboard in the terminal, if the server knows it.
pub async fn of_program(channel: Channel<Msg>) -> Option<RemotePath> {
    let (channel, question) = channel.split();
    let question = Sending::new(question);
    let mut answers = Answers { channel, unread: Vec::new() };
    let asked = async {
        question.exec(true, format!("sh -c '{SCRIPT}'")).await.ok()?;
        question.data_bytes(b"program\n".as_slice()).await.ok()?;
        answers.next().await.ok()
    };
    match timeout(PATIENCE, asked).await {
        Ok(Some(Answer::Folder(folder))) => Some(folder),
        _ => None,
    }
}

impl Shell<'_> {
    /// Has it go to a folder, or returns why it cannot. The server saw it wait for a command
    /// when it had `inputs`. What was typed since then may have started something.
    fn send_to(&self, folder: &RemotePath, inputs: u64) -> Result<(), &'static str> {
        let command = go_to(folder).ok_or(
            "The terminal stayed in its folder, because the name of this one has characters \
             that are not safe to type.",
        )?;
        let mut terminal = self.terminal.lock();
        if terminal.inputs() != inputs || terminal.has_unfinished_command() {
            return Err("The terminal stayed in its folder, because there may be an unfinished \
                        command in it. Finish it there, or press Ctrl+C.");
        }
        terminal.note_command();
        // The other end lives as long as the shell.
        let _ = self.typing.send(command.into_bytes());
        Ok(())
    }
}

fn go_to(folder: &RemotePath) -> Option<String> {
    working_directory::go_to(folder.exact()?).ok()
}

#[derive(Debug, PartialEq, Eq)]
enum Answer {
    Folder(RemotePath),
    /// Something else than a shell has the keyboard.
    Busy,
    NoShell,
}

/// What the script prints.
struct Answers {
    channel: ChannelReadHalf,
    unread: Vec<u8>,
}

impl Answers {
    async fn next(&mut self) -> Result<Answer, String> {
        loop {
            if let Some(answer) = take(&mut self.unread) {
                return Ok(answer);
            }
            if self.unread.len() > ANSWER_LIMIT {
                return Err("The server sent something else.".to_owned());
            }
            match self.channel.wait().await {
                Some(ChannelMsg::Data { data }) => {
                    self.unread.extend_from_slice(&data);
                    // More may be there already, and the shell needs a turn too.
                    yield_now().await;
                }
                Some(ChannelMsg::Failure) => {
                    return Err("The server does not run commands for this account.".to_owned());
                }
                Some(ChannelMsg::Eof | ChannelMsg::Close) | None => {
                    return Err("The server stopped answering.".to_owned());
                }
                Some(_) => {}
            }
        }
    }
}

/// Takes the next whole answer out. A greeting can come before it.
fn take(unread: &mut Vec<u8>) -> Option<Answer> {
    let start = unread.iter().position(|byte| *byte == START)? + 1;
    let length = unread[start..].iter().position(|byte| *byte == END)?;
    let answer = match &unread[start..start + length] {
        b"?" => Answer::NoShell,
        [folder @ .., b'\n'] if folder.starts_with(b"/") => Answer::Folder(RemotePath::new(folder)),
        _ => Answer::Busy,
    };
    unread.drain(..=start + length);
    Some(answer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_is_typed_so_that_nothing_in_its_name_runs() {
        let typed = |folder: &[u8]| go_to(&RemotePath::new(folder));
        for (folder, command) in [
            ("/srv/www", " cd '/srv/www'\r"),
            ("/srv/a b; $(reboot) `x` !y", " cd '/srv/a b; $(reboot) `x` !y'\r"),
            ("/srv/Joe's", " cd '/srv/Joe'\\''s'\r"),
            ("~", " cd ~\r"),
            ("~/Joe's $work", " cd ~/'Joe'\\''s $work'\r"),
        ] {
            assert_eq!(typed(folder.as_bytes()).as_deref(), Some(command));
        }
        for folder in [&b"/srv/a\nreboot"[..], b"/srv/\x1b[A", b"/srv/a\\", b"/srv/caf\xe9"] {
            assert_eq!(typed(folder), None);
        }
    }

    #[test]
    fn an_answer_is_understood_wherever_it_is_split() {
        let output = b"Wel\0come!\n\x01/srv/a\nb\n\0\x01\0\x01?\0\x01(unreachable)/srv\n\0";
        for cut in 0..output.len() {
            let mut unread = output[..cut].to_vec();
            let mut answers: Vec<_> = std::iter::from_fn(|| take(&mut unread)).collect();
            unread.extend_from_slice(&output[cut..]);
            answers.extend(std::iter::from_fn(|| take(&mut unread)));
            let folder = Answer::Folder(RemotePath::new("/srv/a\nb"));
            assert_eq!(answers, [folder, Answer::Busy, Answer::NoShell, Answer::Busy], "{cut}");
        }
    }
}
