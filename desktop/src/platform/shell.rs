//! What a terminal on this computer runs.

use std::collections::HashMap;
use std::env::var_os;

use alacritty_terminal::tty::Shell;

/// What runs if nobody chose anything else.
#[cfg(windows)]
pub const USUAL: &str = "PowerShell";
#[cfg(windows)]
pub const EXAMPLES: &str = "A program or a whole command line, such as cmd or wsl -d Debian.";
#[cfg(not(windows))]
pub const USUAL: &str = "your usual shell";
#[cfg(not(windows))]
pub const EXAMPLES: &str = "A program or a whole command line, such as htop or fish --private.";

/// How to start a command line that someone entered, or else the usual shell. Windows
/// takes it apart by itself.
#[cfg(windows)]
pub fn command(program: Option<&str>) -> Option<Shell> {
    let program = program.map_or_else(powershell, str::to_owned);
    Some(Shell::new(program, Vec::new()))
}

/// The same. `None` is the shell that the account has.
#[cfg(not(windows))]
pub fn command(program: Option<&str>) -> Option<Shell> {
    // A program that the Dock starts on a Mac does not know where most others are. The
    // profile of a login shell says it.
    let run = if cfg!(target_os = "macos") { "-lc" } else { "-c" };
    let arguments = |program: &str| vec![run.to_owned(), program.to_owned()];
    program.map(|program| Shell::new("/bin/sh".to_owned(), arguments(program)))
}

/// What the programs in it need to know. A shell adds the rest.
pub fn environment() -> HashMap<String, String> {
    let mut variables = vec![
        ("TERM", "xterm-256color"),
        ("COLORTERM", "truecolor"),
        // RuneDesk may have been started in another terminal, which it is not.
        ("TERM_PROGRAM", "RuneDesk"),
        ("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION")),
    ];
    if passes_pictures() {
        // Codex and others do not ask whether a terminal shows pictures. They go by this.
        variables.push(("KITTY_WINDOW_ID", "1"));
    }
    // Only a terminal that the Dock starts has to say so on a Mac. Programs would not write
    // letters outside of ASCII otherwise.
    let is_known = ["LC_ALL", "LC_CTYPE", "LANG"].iter().any(|name| var_os(name).is_some());
    if cfg!(target_os = "macos") && !is_known {
        variables.push(("LC_CTYPE", "UTF-8"));
    }
    variables.into_iter().map(|(name, value)| (name.to_owned(), value.to_owned())).collect()
}

/// Whether what programs say about pictures gets here. The console that comes with Windows
/// leaves it out, but not the newer one that is beside the program in our packages.
#[cfg(windows)]
fn passes_pictures() -> bool {
    let program = std::env::current_exe().unwrap_or_default();
    ["conpty.dll", "OpenConsole.exe"].iter().all(|file| program.with_file_name(file).is_file())
}

#[cfg(not(windows))]
fn passes_pictures() -> bool {
    true
}

/// PowerShell 7 if it is there, and the one that comes with Windows if not.
#[cfg(windows)]
fn powershell() -> String {
    use std::env::split_paths;
    use std::path::PathBuf;

    let folders = var_os("PATH").unwrap_or_default();
    let newer = split_paths(&folders).map(|folder| folder.join("pwsh.exe"));
    let older = var_os("SystemRoot").map(PathBuf::from);
    let older = older.map(|root| root.join(r"System32\WindowsPowerShell\v1.0\powershell.exe"));
    let found = newer
        .chain(older)
        // The one from the Microsoft Store is a link that cannot be followed.
        .filter(|path| path.is_absolute() && path.symlink_metadata().is_ok())
        .find_map(|path| path.to_str().map(str::to_owned));
    format!(r#""{}" -NoLogo"#, found.as_deref().unwrap_or("powershell.exe"))
}

#[cfg(all(test, windows))]
mod tests {
    use std::path::Path;

    #[test]
    fn powershell_is_started_from_where_it_is() {
        let command = super::powershell();
        let path = command.strip_prefix('"').and_then(|rest| rest.strip_suffix("\" -NoLogo"));
        let path = Path::new(path.expect("a path in quotes"));
        assert!(path.is_absolute() && path.symlink_metadata().is_ok(), "{command}");
    }
}
