//! Asks a server how busy it is, on a channel beside its shell.

use std::time::Duration;

use russh::client::{Handle, Msg};
use russh::{Channel, ChannelMsg, ChannelReadHalf};
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::task::yield_now;
use tokio::time::{Instant, sleep_until, timeout};

use super::handler::Handler;
use super::tunnel::Sending;
use super::{beside, describe};
use crate::attempt::Report;
use crate::metrics::{Line, Reader, Report as Metrics, Sample};
use crate::runtime::Progress;

const PACE: Duration = Duration::from_secs(1);
/// How long the server may take for one look at itself.
const PATIENCE: Duration = Duration::from_secs(10);

/// Prints one line of numbers for each line it reads, so it ends together with
/// the channel. It uses what every shell has built in and `df`, because small
/// systems have little else.
///
/// The account may have any shell. This one goes to `sh` in single quotes, so
/// it has none itself. It also has no `!` and no line ends, which mean
/// something to csh even there.
const SCRIPT: &str = concat!(
    "[ -r /proc/stat ] || { echo \"N|$(uname -s)\"; exit; }; ",
    "echo \"O|$(uname -sr)\"; ",
    "while read -r _; do ",
    "c=; t=; a=; n=; p=; ",
    "read -r _ c < /proc/stat; ",
    "while read -r k v _; do case $k in MemTotal:) t=$v;; MemAvailable:) a=$v; break;; esac; ",
    "done < /proc/meminfo; ",
    "while IFS=\": \" read -r i r _ _ _ _ _ _ _ s _; do n=${n:-0}; ",
    "case $i in lo|face|Inter*) ;; *) n=$((n + r + s));; esac; done < /proc/net/dev; ",
    "d=$(df -Pk / 2>/dev/null | { read -r _; read -r _ z u _; echo \"$u $z\"; }); ",
    "read -r p _ < /proc/uptime; ",
    "echo \"M|$c|$t $a|$d|$n|$p\" || exit; ",
    "done",
);

/// Collects whenever `wanted` last said so, until it cannot say so any more.
pub async fn serve(connection: &Handle<Handler>, wanted: UnboundedReceiver<bool>, report: Report) {
    let gave_up = |reason| report(Progress::Metrics(Metrics::Unavailable(reason)));
    beside::serve(connection, wanted, |channel| collect(channel, &report), gave_up).await;
}

/// Asks once a second. Returns why it cannot go on. The script ends with the
/// channel, and that with this.
async fn collect(channel: Channel<Msg>, report: &Report) -> String {
    let (channel, questions) = channel.split();
    let questions = Sending::new(questions);
    if let Err(error) = questions.exec(true, format!("sh -c '{SCRIPT}'")).await {
        return describe(&error);
    }
    let mut answers = Answers { channel, reader: Reader::default(), knows_system: false };
    loop {
        let next = Instant::now() + PACE;
        let answer = async {
            tokio::select! {
                answer = answers.next(report) => answer,
                // This waits until the server takes it, and it may never do so.
                Err(error) = questions.data_bytes(&b"\n"[..]) => Err(describe(&error)),
            }
        };
        match timeout(PATIENCE, answer).await {
            Ok(Ok(sample)) => report(Progress::Metrics(Metrics::Sample(sample))),
            Ok(Err(reason)) => return reason,
            Err(_) => {
                let seconds = PATIENCE.as_secs();
                return format!("The server sent no statistics for {seconds} seconds.");
            }
        }
        // Nothing is read meanwhile, so a server that sends more has to wait.
        sleep_until(next).await;
    }
}

/// What the script prints.
struct Answers {
    channel: ChannelReadHalf,
    reader: Reader,
    knows_system: bool,
}

impl Answers {
    /// Waits for the next sample, or says why none will come.
    async fn next(&mut self, report: &Report) -> Result<Sample, String> {
        loop {
            match self.channel.wait().await {
                Some(ChannelMsg::Data { data }) => {
                    for line in self.reader.read(&data) {
                        match line {
                            Line::System(name) => {
                                if !self.knows_system {
                                    self.knows_system = true;
                                    report(Progress::Metrics(Metrics::System(name)));
                                }
                            }
                            Line::Unsupported(name) => {
                                return Err(format!(
                                    "They need a Linux server. This one is {name}."
                                ));
                            }
                            Line::Sample(sample) => return Ok(sample),
                        }
                    }
                    // More may be there already, and the shell needs a turn too.
                    yield_now().await;
                }
                Some(ChannelMsg::Failure) => {
                    return Err("The server does not run commands for this account.".to_owned());
                }
                Some(ChannelMsg::Eof | ChannelMsg::Close) | None => {
                    return Err(if self.knows_system {
                        "The server stopped sending statistics.".to_owned()
                    } else {
                        "The server sent nothing. They need Linux and a shell that runs \
                         commands."
                            .to_owned()
                    });
                }
                Some(_) => {}
            }
        }
    }
}
