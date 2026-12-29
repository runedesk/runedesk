//! One conversation with codex app-server. No part of a reply goes to a log.

use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::time::{Instant, timeout_at};

use crate::metrics::limits::{Account, Limits};
use crate::usage::{ACCOUNT_WAIT, INITIALIZE, READ, add_window, checked_account};

const WAIT: Duration = Duration::from_secs(8);
const GOODBYE: Duration = Duration::from_millis(200);
const LONGEST: usize = 64 * 1024;
type Answer = (Limits, Option<Arc<Account>>);

pub(super) async fn ask(mut command: Command) -> Option<Answer> {
    let deadline = Instant::now() + WAIT;
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
    let (mut child, _family) = family::start(&mut command)?;
    let answer = talk(&mut child, deadline - GOODBYE).await;
    // Closing stdin usually ends even the npm launcher within a few milliseconds.
    drop(child.stdin.take());
    let until = deadline.min(Instant::now() + GOODBYE);
    let _ = timeout_at(until, child.wait()).await;
    answer
}

async fn talk(child: &mut Child, mut deadline: Instant) -> Option<Answer> {
    let input = child.stdin.as_mut()?;
    let mut output = BufReader::new(child.stdout.take()?);
    timeout_at(deadline, input.write_all(INITIALIZE.as_bytes())).await.ok()?.ok()?;
    let mut ready = false;
    let mut limits = None;
    let mut account = None;
    while let Ok(Some(reply)) = timeout_at(deadline, reply(&mut output)).await {
        let error = !reply["error"].is_null();
        let result = &reply["result"];
        match reply["id"].as_u64() {
            Some(0) if !ready => {
                if error || !result.is_object() {
                    return None;
                }
                timeout_at(deadline, input.write_all(READ.as_bytes())).await.ok()?.ok()?;
                ready = true;
            }
            Some(1) if ready && limits.is_none() => {
                if error || !result.is_object() {
                    return Some((Limits::default(), None));
                }
                limits = Some(windows(result, jiff::Timestamp::now().as_second()));
                deadline = deadline.min(Instant::now() + ACCOUNT_WAIT);
            }
            Some(2) if ready => {
                let user = &result["account"];
                account = Some(if !error && user["type"] == "chatgpt" {
                    user["email"].as_str().and_then(|email| {
                        checked_account(
                            email.to_owned(),
                            user["workspaceName"].as_str().map(str::to_owned),
                        )
                    })
                } else {
                    None
                });
            }
            _ => continue,
        }
        if limits.is_some() && account.is_some() {
            break;
        }
    }
    Some((limits?, account.flatten()))
}

/// A launcher can print greetings, notifications or even a line that never ends.
async fn reply(output: &mut (impl AsyncBufRead + Unpin)) -> Option<Value> {
    let mut line = Vec::new();
    let mut too_long = false;
    loop {
        let bytes = output.fill_buf().await.ok()?;
        if bytes.is_empty() {
            return None;
        }
        let end = bytes.iter().position(|&byte| byte == b'\n');
        let part = &bytes[..end.unwrap_or(bytes.len())];
        too_long |= line.len() + part.len() > LONGEST;
        if !too_long {
            line.extend_from_slice(part);
        }
        let used = part.len() + usize::from(end.is_some());
        output.consume(used);
        if end.is_some() {
            if !too_long
                && let Ok(value) = serde_json::from_slice::<Value>(&line)
                && value["id"].is_u64()
            {
                return Some(value);
            }
            line.clear();
            too_long = false;
        }
        // A full pipe must not starve the timeout.
        tokio::task::yield_now().await;
    }
}

fn windows(result: &Value, now: i64) -> Limits {
    let mut limits = Limits { measured: now, ..Default::default() };
    let mut base = &result["rateLimitsByLimitId"]["codex"];
    if !base.is_object() {
        base = &result["rateLimits"];
        if base["limitId"].as_str().is_some_and(|id| id != "codex") {
            return limits;
        }
    }
    for window in [&base["primary"], &base["secondary"]] {
        if let (Some(percent), Some(reset), Some(minutes)) = (
            window["usedPercent"].as_f64(),
            window["resetsAt"].as_i64(),
            window["windowDurationMins"].as_i64(),
        ) {
            add_window(&mut limits, percent, reset, minutes);
        }
    }
    limits
}

#[tokio::test]
async fn a_long_answer_is_skipped_whole() {
    let text = format!("{{\"id\":2,\"text\":\"{}\"}}\n{{\"id\":1}}\n", "x".repeat(LONGEST));
    let mut input = BufReader::new(text.as_bytes());
    assert_eq!(reply(&mut input).await.unwrap()["id"], 1);
}

#[cfg(unix)]
mod family {
    use rustix::process::{Pid, Signal, kill_process_group};
    use tokio::process::{Child, Command};

    pub struct Group(Pid);

    pub fn start(command: &mut Command) -> Option<(Child, Group)> {
        let child = command.process_group(0).spawn().ok()?;
        let pid = Pid::from_raw(child.id()? as i32)?;
        Some((child, Group(pid)))
    }

    impl Drop for Group {
        fn drop(&mut self) {
            // Usually the whole group has already gone.
            let _ = kill_process_group(self.0, Signal::KILL);
        }
    }
}

#[cfg(windows)]
mod family {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use std::ptr;

    use tokio::process::{Child, Command};
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };
    use windows::Win32::System::Threading::{
        CREATE_NO_WINDOW, CREATE_SUSPENDED, OpenThread, ResumeThread, THREAD_SUSPEND_RESUME,
    };

    pub fn start(command: &mut Command) -> Option<(Child, OwnedHandle)> {
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: Each successful creation hands its handle to exactly one owner.
        // The job borrows the limits and the process handle only for these calls.
        unsafe {
            let job = CreateJobObjectW(None, None).ok()?;
            let owner = OwnedHandle::from_raw_handle(job.0);
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                ptr::from_ref(&limits).cast(),
                size_of_val(&limits) as u32,
            )
            .ok()?;
            // cmd can start node before spawn even returns. Give it no chance
            // to do that until the job owns the entire family.
            let child =
                command.creation_flags((CREATE_NO_WINDOW | CREATE_SUSPENDED).0).spawn().ok()?;
            AssignProcessToJobObject(job, HANDLE(child.raw_handle()?)).ok()?;
            resume(child.id()?)?;
            Some((child, owner))
        }
    }

    /// Command keeps the process handle but closes the one for its initial thread.
    fn resume(pid: u32) -> Option<()> {
        let mut entry =
            THREADENTRY32 { dwSize: size_of::<THREADENTRY32>() as u32, ..Default::default() };
        // SAFETY: The snapshot and thread handles stay open for their calls.
        // This suspended child has only its initial thread.
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0).ok()?;
            let _snapshot = OwnedHandle::from_raw_handle(snapshot.0);
            Thread32First(snapshot, &mut entry).ok()?;
            while entry.th32OwnerProcessID != pid {
                Thread32Next(snapshot, &mut entry).ok()?;
            }
            let thread = OpenThread(THREAD_SUSPEND_RESUME, false, entry.th32ThreadID).ok()?;
            let _thread = OwnedHandle::from_raw_handle(thread.0);
            (ResumeThread(thread) != u32::MAX).then_some(())
        }
    }
}
