//! Only start programs by their full path. In particular an empty PATH
//! entry must never make us look beside whatever RuneDesk opened.

use std::env::join_paths;
use std::fs;
#[cfg(windows)]
use std::path::Path;
use std::path::PathBuf;

use tokio::process::Command;

pub struct LocalPaths {
    pub home: Option<PathBuf>,
    pub search: Vec<PathBuf>,
    pub extra: Vec<PathBuf>,
    pub codex_home: Option<PathBuf>,
    #[cfg(windows)]
    pub bash: Option<PathBuf>,
    #[cfg(windows)]
    pub programs: Vec<PathBuf>,
}

impl LocalPaths {
    /// No implicit search outside this home. Only startup adds the system folders.
    pub fn new(home: Option<PathBuf>) -> Self {
        Self {
            home: home.filter(|p| p.is_absolute()),
            search: Vec::new(),
            extra: Vec::new(),
            codex_home: None,
            #[cfg(windows)]
            bash: None,
            #[cfg(windows)]
            programs: Vec::new(),
        }
    }

    pub(super) fn folders(&self) -> Vec<PathBuf> {
        let mut folders = self.search.clone();
        if let Some(home) = &self.home {
            folders.extend([".local/bin", ".npm-global/bin", ".bun/bin"].map(|dir| home.join(dir)));
        }
        folders.extend_from_slice(&self.extra);
        if let Some(home) = &self.home
            && let Ok(versions) = fs::read_dir(home.join(".nvm/versions/node"))
        {
            let mut bins: Vec<_> = versions.flatten().map(|dir| dir.path().join("bin")).collect();
            bins.sort();
            folders.extend(bins);
        }
        folders.retain(|folder| folder.is_absolute());
        folders
    }

    pub(super) fn codex(&self, search: &[PathBuf]) -> Option<Command> {
        let home = self.home.as_ref()?;
        let folder = self.codex_home.clone().unwrap_or_else(|| home.join(".codex"));
        if !folder.is_absolute() || !folder.is_dir() {
            return None;
        }
        let program = find(search, "codex")?;
        let bin = program.parent()?;
        let path =
            join_paths(std::iter::once(bin).chain(search.iter().map(PathBuf::as_path))).ok()?;
        let mut command = Command::new(&program);
        command.current_dir(home).env("PATH", path).arg("app-server");
        #[cfg(windows)]
        command.env("NoDefaultCurrentDirectoryInExePath", "1");
        Some(command)
    }

    #[cfg(windows)]
    pub(super) fn has_git_bash(&self) -> bool {
        let bash = |path: &Path| {
            path.is_absolute()
                && path.is_file()
                && path.canonicalize().is_ok_and(|real| {
                    !real.components().any(|part| part.as_os_str().eq_ignore_ascii_case("System32"))
                })
        };
        if self.bash.as_deref().is_some_and(bash) {
            return true;
        }
        for folder in &self.search {
            if !folder.is_absolute() || !folder.join("git.exe").is_file() {
                continue;
            }
            // git.exe can be in cmd, bin, or mingw64/bin.
            let Some(mut root) = folder.parent() else { continue };
            if root.file_name().is_some_and(|name| name.eq_ignore_ascii_case("mingw64"))
                && let Some(parent) = root.parent()
            {
                root = parent;
            }
            if bash(&root.join("bin/bash.exe")) {
                return true;
            }
        }
        self.programs.iter().any(|root| bash(&root.join("Git/bin/bash.exe")))
    }
}

pub(super) fn find(search: &[PathBuf], name: &str) -> Option<PathBuf> {
    #[cfg(windows)]
    let names = [format!("{name}.exe"), format!("{name}.cmd")];
    #[cfg(unix)]
    let names = [name];
    search.iter().flat_map(|folder| names.iter().map(move |name| folder.join(name))).find(|path| {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            path.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        }
        #[cfg(windows)]
        path.is_file()
    })
}
