//! Errors in RuneDesk itself. The part that had one says so, the rest goes on, and a
//! line in a file says where in the program it was.
//!
//! This needs panics to unwind, so no build profile may set `panic = "abort"`.

use std::fs::OpenOptions;
use std::io::Write;
use std::panic::{AssertUnwindSafe, catch_unwind};

use futures_util::FutureExt;
use jiff::Timestamp;

use crate::identity;
use crate::platform::paths::AppPaths;

/// Notes the time, the version and the place of every panic from now on. The message
/// stays out of it, because it can quote what someone typed or saved.
pub fn record(paths: &AppPaths) {
    let path = paths.crashes();
    std::panic::set_hook(Box::new(move |panic| {
        let (now, version) = (Timestamp::now(), identity::VERSION);
        let place = panic.location().map(ToString::to_string).unwrap_or_default();
        let line = format!("{now} {version} {place}\n");
        eprint!("{line}");
        let file = OpenOptions::new().create(true).append(true).open(&path);
        if let Err(error) = file.and_then(|mut file| file.write_all(line.as_bytes())) {
            eprintln!("{}: {error}", path.display());
        }
    }));
}

/// Returns `None` if `work` panicked. The caller has to make sure that what it changed
/// until then can still be used.
pub fn contain<T>(work: impl FnOnce() -> T) -> Option<T> {
    catch_unwind(AssertUnwindSafe(work)).ok()
}

/// Like [`contain`], for a task.
pub async fn contain_task<T>(work: impl Future<Output = T>) -> Option<T> {
    AssertUnwindSafe(work).catch_unwind().await.ok()
}
