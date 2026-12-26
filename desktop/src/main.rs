//! Starts RuneDesk and shuts it down.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod desktop;

#[cfg(not(any(target_os = "android", target_os = "ios")))]
use desktop::main as start;
#[cfg(any(target_os = "android", target_os = "ios"))]
use runedesk::platform::phone::main as start;

fn main() -> std::process::ExitCode {
    start()
}
