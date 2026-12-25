//! What the program does with its arguments, before there is a window.

use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use runedesk::platform::instance::{self, Front, Start};
use runedesk::platform::paths::AppPaths;

const PATIENCE: Duration = Duration::from_secs(30);

/// Runs the program with everything it saves in `folder`.
fn run(folder: &Path, arguments: &[&str]) -> Output {
    let mut program = Command::new(env!("CARGO_BIN_EXE_runedesk"))
        .args(arguments)
        .env("LOCALAPPDATA", folder)
        .env("XDG_DATA_HOME", folder)
        // Where a Mac keeps data depends on nothing else.
        .env("HOME", folder)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let started = Instant::now();
    while program.try_wait().unwrap().is_none() {
        if started.elapsed() > PATIENCE {
            program.kill().unwrap();
            panic!("RuneDesk goes on, so it probably has a window");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    program.wait_with_output().unwrap()
}

/// Packages and the updater rely on this.
#[test]
fn it_says_its_version() {
    let folder = tempfile::tempdir().unwrap();
    let output = run(folder.path(), &["--version"]);
    assert!(output.status.success());
    let said = String::from_utf8(output.stdout).unwrap();
    assert_eq!(said.trim(), concat!("runedesk-app ", env!("CARGO_PKG_VERSION")));
}

#[test]
fn a_preview_recognizes_the_new_version_in_a_file_with_its_own_name() {
    let folder = tempfile::tempdir().unwrap();
    let name = format!("runedesk-preview{}", std::env::consts::EXE_SUFFIX);
    let program = folder.path().join(name);
    std::fs::copy(env!("CARGO_BIN_EXE_runedesk"), &program).unwrap();
    let output = Command::new(program).arg("--version").output().unwrap();
    let said = String::from_utf8(output.stdout).unwrap();
    assert_eq!(said.trim(), concat!("runedesk-preview ", env!("CARGO_PKG_VERSION")));
}

#[test]
fn a_second_start_leaves_everything_to_the_first() {
    let folder = tempfile::tempdir().unwrap();
    let place = if cfg!(windows) {
        "RuneDesk"
    } else if cfg!(target_os = "macos") {
        "Library/Application Support/runedesk"
    } else {
        "runedesk"
    };
    let paths = AppPaths::at(folder.path().join(place).join("native"));
    paths.prepare().unwrap();
    let first = instance::start(&paths, &Front::default());
    assert!(matches!(first, Start::First(Some(_))));
    assert!(run(folder.path(), &[]).status.success());
    assert!(!paths.database().exists());
}

#[test]
fn as_the_helper_of_an_update_it_never_opens_the_library() {
    let folder = tempfile::tempdir().unwrap();
    let job = folder.path().join("handoff.json");
    let output = run(folder.path(), &["--apply-update", job.to_str().unwrap()]);
    let said = String::from_utf8(output.stderr).unwrap();
    assert!(!output.status.success() && said.contains("update"), "{said}");
    assert_eq!(folder.path().read_dir().unwrap().count(), 0, "it looks for the job and stops");
}
