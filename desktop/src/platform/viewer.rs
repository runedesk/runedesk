//! Opens a remote desktop in another program, for when RuneDesk cannot. It only gets
//! the address. That program asks for the account and the password itself, and decides
//! itself whom it trusts.

#[cfg(not(windows))]
use std::path::Path;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use crate::model::{host_port, parse_host};

/// What people call that program.
pub const NAME: &str = if cfg!(windows) { "Remote Desktop Connection" } else { "FreeRDP" };

/// The files of the FreeRDP program that asks for the password in a window, the
/// likeliest first.
#[cfg(not(windows))]
const CLIENTS: [&str; 2] = ["sdl-freerdp3", "sdl-freerdp"];

/// Where Homebrew puts programs on a Mac. One that the Dock starts would not look there.
#[cfg(not(windows))]
const FOLDERS: &[&str] =
    if cfg!(target_os = "macos") { &["", "/opt/homebrew/bin", "/usr/local/bin"] } else { &[""] };

#[cfg(not(windows))]
fn programs() -> Vec<PathBuf> {
    let everywhere = |client| FOLDERS.iter().map(move |folder| Path::new(folder).join(client));
    CLIENTS.into_iter().flat_map(everywhere).collect()
}

/// With its folder. Otherwise a file next to RuneDesk would come first, and that can be a
/// folder full of downloads.
#[cfg(windows)]
fn programs() -> Vec<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows::Win32::Foundation::MAX_PATH;
    use windows::Win32::System::SystemInformation::GetSystemDirectoryW;

    let mut folder = [0; MAX_PATH as usize];
    // SAFETY: it writes no more than fits.
    let length = unsafe { GetSystemDirectoryW(Some(&mut folder)) } as usize;
    // Otherwise it says how much room it needs.
    let folder = folder.get(..length).filter(|folder| !folder.is_empty());
    folder
        .map(|folder| PathBuf::from(std::ffi::OsString::from_wide(folder)).join("mstsc.exe"))
        .into_iter()
        .collect()
}

/// Returns as soon as the program runs, or with the reason why it does not.
pub fn open(host: &str, port: u16) -> Result<(), String> {
    start(&programs(), &destination(host, port)?)
}

/// Both programs take the address like this.
fn destination(host: &str, port: u16) -> Result<String, String> {
    let host = parse_host(host)?;
    Ok(format!("/v:{}", host_port(&host, port)))
}

fn start(programs: &[PathBuf], argument: &str) -> Result<(), String> {
    for program in programs {
        let mut command = Command::new(program);
        command.arg(argument).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        match command.spawn() {
            Ok(mut child) => {
                // Linux keeps what is left of a program until someone asks how it ended.
                std::thread::spawn(move || child.wait());
                return Ok(());
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("{NAME} did not start: {error}")),
        }
    }
    Err(missing())
}

#[cfg(windows)]
fn missing() -> String {
    format!("{NAME} is not on this computer.")
}

#[cfg(not(windows))]
fn missing() -> String {
    let names = CLIENTS.join(" or ");
    format!("{NAME} is not installed. RuneDesk needs its SDL client, {names}.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_program_that_is_there_starts() {
        let nowhere = PathBuf::from("runedesk-has-no-such-program");
        let this = std::env::current_exe().unwrap();
        assert_eq!(start(&[nowhere.clone(), this], "--list"), Ok(()));
        let reason = start(&[nowhere], "--list").unwrap_err();
        assert!(reason.starts_with(NAME), "{reason}");
    }

    #[cfg(windows)]
    #[test]
    fn only_the_program_of_windows_itself_starts() {
        let programs = programs();
        assert!(programs[0].is_absolute() && programs[0].is_file(), "{programs:?}");
        assert_eq!(programs.len(), 1);
    }

    #[test]
    fn only_an_address_gets_to_the_other_program() {
        assert_eq!(destination("lab.example", 3389).as_deref(), Ok("/v:lab.example:3389"));
        assert_eq!(destination("::1", 3390).as_deref(), Ok("/v:[::1]:3390"));
        for host in ["", "lab /shadow:1", "file://lab"] {
            assert!(destination(host, 3389).is_err(), "{host:?}");
        }
    }
}
