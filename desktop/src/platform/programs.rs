//! The programs that run in a terminal on this computer.

use std::path::{Path, PathBuf};

use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

/// The folders that a shell and everything it started are in. What it started comes first:
/// PowerShell does not tell the system where it goes, but the programs in it start there.
pub fn folders(shell: u32) -> Vec<PathBuf> {
    // If the system does not tell, the folder where the shell started still counts.
    let Ok(mut system) = System::new() else { return Vec::new() };
    let nothing = ProcessRefreshKind::nothing().without_tasks();
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, nothing);
    let mut found = vec![Pid::from_u32(shell)];
    let mut looked_at = 0;
    while let Some(parent) = found.get(looked_at).copied() {
        // Windows gives the numbers of processes that are gone to others. A child that is older
        // than its parent belongs to the one that had the number before.
        let since = system.process(parent).map_or(0, |it| it.start_time());
        let children = system.processes().iter();
        let children =
            children.filter(|(_, it)| it.parent() == Some(parent) && it.start_time() >= since);
        let mut new: Vec<_> =
            children.map(|(id, _)| *id).filter(|id| !found.contains(id)).collect();
        new.sort();
        found.extend(new);
        looked_at += 1;
    }
    found.rotate_left(1);
    let folder = nothing.with_cwd(UpdateKind::Always);
    system.refresh_processes_specifics(ProcessesToUpdate::Some(&found), true, folder);
    let folder = |id: &Pid| system.process(*id)?.cwd().map(Path::to_owned);
    found.iter().filter_map(folder).collect()
}
