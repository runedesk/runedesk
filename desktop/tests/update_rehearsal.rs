//! Rehearses updates from beginning to end, with a feed on this computer and a made-up
//! key. This program plays every part itself: the versions of RuneDesk, the installer,
//! and the helper that puts the new version in the place of the old one. No part opens a
//! window or touches anything outside its own folder.

use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::{Duration, Instant};

use fastframe_update::{Launch, Source, UpdateConfig};
use ring::digest::{SHA256, digest};
use ring::signature::{Ed25519KeyPair, KeyPair};
use runedesk::identity::{NAME, PREVIEW_NAME};
use runedesk::updates::{Aftermath, CONFIG, Releases, Update, Updates, Way};

const PREVIEW: &str = "0.2.0-preview.5";
const OLD: &str = "0.2.0";
const NEW: &str = "0.2.1";

/// Tells a copy of this program where its feed is. Without it, the program directs.
const FEED: &str = "REHEARSAL_FEED";
/// The file in which every process says what it did.
const LOG: &str = "REHEARSAL_LOG";
/// What goes wrong in the scene, besides what the feed does.
const FAULT: &str = "REHEARSAL_FAULT";
const NO_START: &str = "no start";
const NO_RESTART: &str = "no restart";

const PATIENCE: Duration = Duration::from_secs(60);

fn main() -> ExitCode {
    let program = std::env::current_exe().unwrap();
    let Some(Part { name, version }) = part_of(&program) else { return direct(&program) };
    if program.to_string_lossy().ends_with("-setup.exe") {
        install(&program);
        return ExitCode::SUCCESS;
    }
    let config = config(version);
    // In the order of `main.rs`.
    let launch = fastframe_update::intercept(&config);
    if launch.arguments.get(1).is_some_and(|argument| argument == "--version") {
        println!("{name} {}", config.current_version);
        return ExitCode::SUCCESS;
    }
    let mut log = OpenOptions::new().append(true).open(std::env::var_os(LOG).unwrap()).unwrap();
    writeln!(log, "{} {}", config.current_version, act(config, launch)).unwrap();
    ExitCode::SUCCESS
}

/// What a version of RuneDesk does, without a window and without anybody to ask.
fn act(config: UpdateConfig, launch: Launch) -> String {
    let Aftermath { problem, keep } = launch.into();
    if let Some(problem) = problem {
        return format!("is back. {problem}");
    }
    if let Some(keep) = keep {
        if has_fault(NO_START) {
            return "ends without a window".to_owned();
        }
        return keep.run().map_or_else(|reason| reason, |()| "stays".to_owned());
    }
    let feed = Source::local(&std::env::var(FEED).unwrap()).unwrap();
    let releases = Releases::new(config, feed);
    let update = match releases.look() {
        Ok(Some(Update { way: Way::ByHand(advice), .. })) => return format!("advises: {advice}"),
        Ok(Some(update)) => update,
        Ok(None) => return "is the newest".to_owned(),
        Err(reason) => return format!("finds nothing. {reason}"),
    };
    if has_fault(NO_RESTART) {
        releases.download(&update.version, &|_| {}).unwrap();
        let again = releases.download(&update.version, &|_| panic!("it is already here"));
        return again.map_or_else(|reason| reason, |_| "still has it".to_owned());
    }
    let install = match releases.download(&update.version, &|_| {}) {
        Ok(install) => install,
        Err(reason) => return format!("refuses. {reason}"),
    };
    install.run().map_or_else(|reason| reason, |()| format!("makes room for {}", update.version))
}

/// What the installer does with the arguments that the helper passes to it.
fn install(program: &Path) {
    let folder = std::env::args().find_map(|it| it.strip_prefix("/DIR=").map(PathBuf::from));
    let folder = folder.unwrap();
    fs::copy(program, folder.join(format!("{NAME}.exe"))).unwrap();
    let preview = folder.join(format!("{PREVIEW_NAME}.exe"));
    if preview.exists() {
        fs::copy(program, preview).unwrap();
    }
}

fn has_fault(fault: &str) -> bool {
    std::env::var(FAULT).is_ok_and(|it| it == fault)
}

fn config(version: String) -> UpdateConfig {
    let key: String =
        signer(42).public_key().as_ref().iter().map(|it| format!("{it:02x}")).collect();
    let is_preview = version.contains("-preview");
    let config =
        UpdateConfig { current_version: version.leak(), publisher_key: Some(key.leak()), ..CONFIG };
    // What the previews out there have.
    if is_preview {
        UpdateConfig { slug: PREVIEW_NAME, legacy_names: &[], ..config }
    } else {
        config
    }
}

fn signer(seed: u8) -> Ed25519KeyPair {
    Ed25519KeyPair::from_seed_unchecked(&[seed; 32]).unwrap()
}

/// Which RuneDesk a copy of this program plays.
#[derive(Debug, PartialEq, Eq)]
struct Part {
    /// What it calls itself. An AppImage has this inside.
    name: String,
    version: String,
}

/// Comes before the part at the end of a copy of this program.
const MARK: &[u8] = b"\0rehearsed part ";
const LONGEST_PART: usize = 48;

fn program_of(name: &str, version: &str, original: &Path) -> Vec<u8> {
    let mut program = fs::read(original).unwrap();
    program.extend_from_slice(MARK);
    let part = format!("{name} {version}");
    program.extend_from_slice(format!("{part:LONGEST_PART$}").as_bytes());
    program
}

fn part_of(program: &Path) -> Option<Part> {
    let mut file = File::open(program).unwrap();
    let mut end = vec![0; MARK.len() + LONGEST_PART];
    file.seek(SeekFrom::End(-(end.len() as i64))).unwrap();
    file.read_exact(&mut end).unwrap();
    let part = String::from_utf8(end.strip_prefix(MARK)?.to_owned()).unwrap();
    let (name, version) = part.trim_end().split_once(' ').unwrap();
    Some(Part { name: name.to_owned(), version: version.to_owned() })
}

struct Scene {
    name: &'static str,
    /// The version that is installed, and the name of its program.
    installed: &'static str,
    program: &'static str,
    /// The version in the feed.
    offers: &'static str,
    /// Who signs it. RuneDesk trusts 42.
    signer: u8,
    /// Whether the old version came from the archive and not from the installer.
    is_portable: bool,
    /// How the download arrives.
    sends: fn(&mut Vec<u8>),
    fault: &'static str,
    /// What each process says, in order.
    says: &'static [&'static str],
    /// The version that is installed in the end, and the name of its program.
    leaves: &'static str,
    leaves_program: &'static str,
}

const UNEVENTFUL: Scene = Scene {
    name: "",
    installed: OLD,
    program: NAME,
    offers: NEW,
    signer: 42,
    is_portable: false,
    sends: |_| {},
    fault: "",
    says: &[],
    leaves: OLD,
    leaves_program: NAME,
};

const SCENES: &[Scene] = &[
    Scene {
        name: "a signed version takes the place of the old one",
        says: &["0.2.0 makes room for 0.2.1", "0.2.1 stays"],
        leaves: NEW,
        ..UNEVENTFUL
    },
    #[cfg(windows)]
    Scene {
        name: "a portable copy replaces itself too",
        is_portable: true,
        says: &["0.2.0 makes room for 0.2.1", "0.2.1 stays"],
        leaves: NEW,
        ..UNEVENTFUL
    },
    Scene {
        name: "a version that does not start makes room for the old one",
        fault: NO_START,
        says: &[
            "0.2.0 makes room for 0.2.1",
            "0.2.1 ends without a window",
            "0.2.0 is back. The update did not work",
        ],
        ..UNEVENTFUL
    },
    Scene {
        name: "a version from someone else is not even announced",
        signer: 7,
        says: &["0.2.0 finds nothing. The update publisher signature could not be"],
        ..UNEVENTFUL
    },
    Scene {
        name: "a changed download is refused",
        sends: |file| file[0] ^= 1,
        says: &["0.2.0 refuses. The download couldn't be verified."],
        ..UNEVENTFUL
    },
    Scene {
        name: "an interrupted download is refused",
        sends: |file| file.truncate(file.len() / 2),
        says: &["0.2.0 refuses. "],
        ..UNEVENTFUL
    },
    Scene {
        name: "a download that nobody installed is still there",
        fault: NO_RESTART,
        says: &["0.2.0 still has it"],
        ..UNEVENTFUL
    },
    Scene {
        name: "the same version is no news",
        offers: OLD,
        says: &["0.2.0 is the newest"],
        ..UNEVENTFUL
    },
    Scene {
        name: "a preview is no news",
        offers: "0.3.0-preview.1",
        says: &["0.2.0 is the newest"],
        ..UNEVENTFUL
    },
    Scene {
        name: "the last preview becomes the first version without that name",
        installed: PREVIEW,
        program: PREVIEW_NAME,
        offers: OLD,
        says: &["0.2.0-preview.5 makes room for 0.2.0", "0.2.0 stays"],
        leaves_program: PREVIEW_NAME,
        ..UNEVENTFUL
    },
    Scene {
        name: "a program that still has the name of the previews gets the new one",
        program: PREVIEW_NAME,
        says: &["0.2.0 makes room for 0.2.1", "0.2.1 stays"],
        leaves: NEW,
        ..UNEVENTFUL
    },
    #[cfg(windows)]
    Scene {
        name: "a portable preview becomes that version too",
        installed: PREVIEW,
        program: PREVIEW_NAME,
        offers: OLD,
        is_portable: true,
        says: &["0.2.0-preview.5 makes room for 0.2.0", "0.2.0 stays"],
        leaves_program: PREVIEW_NAME,
        ..UNEVENTFUL
    },
    #[cfg(windows)]
    Scene {
        name: "and gets the new name after it",
        program: PREVIEW_NAME,
        is_portable: true,
        says: &["0.2.0 makes room for 0.2.1", "0.2.1 stays"],
        leaves: NEW,
        ..UNEVENTFUL
    },
    Scene {
        name: "an older version is no news",
        offers: "0.1.99",
        says: &["0.2.0 is the newest"],
        ..UNEVENTFUL
    },
];

/// Plays every scene and reports like other tests do.
fn direct(program: &Path) -> ExitCode {
    if cfg!(target_os = "macos") {
        println!("On a Mac, RuneDesk does not replace itself. There is nothing to rehearse.");
        return ExitCode::SUCCESS;
    }
    let mut failed = 0;
    for scene in SCENES {
        let result = std::panic::catch_unwind(|| scene.play(program));
        failed += usize::from(result.is_err());
        println!("test {} ... {}", scene.name, if result.is_ok() { "ok" } else { "FAILED" });
    }
    let passed = SCENES.len() - failed;
    let result = if failed == 0 { "ok" } else { "FAILED" };
    println!("\ntest result: {result}. {passed} passed; {failed} failed; 0 ignored");
    ExitCode::from(u8::from(failed > 0))
}

impl Scene {
    fn play(&self, original: &Path) {
        let folder = tempfile::tempdir().unwrap();
        // A folder of its own, because the update is prepared beside the program.
        let place = folder.path().join("place");
        fs::create_dir(&place).unwrap();
        let app = place.join(file_name(self.program));
        fs::write(&app, program_of(self.program, self.installed, original)).unwrap();
        mark(&place, &app, self.program, self.is_portable);
        let log = folder.path().join("log");
        File::create(&log).unwrap();

        // A preview only looks for files with its own name.
        let asks_for = if self.installed == PREVIEW { PREVIEW_NAME } else { NAME };
        let program = program_of(asks_for, self.offers, original);
        let (name, file) = if self.is_portable {
            archive(folder.path(), asks_for, self.offers, &program)
        } else {
            (download_name(asks_for, self.offers), program)
        };
        let feed = self.serve(name, file);
        let mut runedesk = Command::new(&app);
        runedesk.env(FEED, feed).env(LOG, &log).env(FAULT, self.fault);
        // An AppImage finds both of these. The program is not in an image here.
        runedesk.env("APPIMAGE", &app).env("APPDIR", &place);
        assert!(runedesk.status().unwrap().success());

        let said = wait_until("everybody has had their say", || {
            let said = fs::read_to_string(&log).unwrap();
            (said.lines().count() >= self.says.len()).then_some(said)
        });
        let said: Vec<_> = said.lines().collect();
        assert_eq!(said.len(), self.says.len(), "{said:#?}");
        for (said, expected) in said.iter().zip(self.says) {
            assert!(said.starts_with(expected), "“{said}” instead of “{expected}”");
        }
        let leaves = place.join(file_name(self.leaves_program));
        assert_eq!(part_of(&leaves).unwrap().version, self.leaves);
        if leaves != app {
            wait_until("the old name is gone", || (!app.exists()).then_some(()));
        }
        if self.says.len() == 1 {
            let expected = usize::from(self.fault == NO_RESTART);
            assert_eq!(leftovers(&place).len(), expected, "{:?}", leftovers(&place));
        }
        // The helper ends a moment after the last version it starts.
        wait_until("the folder can go", || fs::remove_dir_all(&place).ok());
    }

    /// Publishes the program as the only release, and returns where.
    fn serve(&self, name: String, file: Vec<u8>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let hash: String =
            digest(&SHA256, &file).as_ref().iter().map(|it| format!("{it:02x}")).collect();
        let checksums = format!("{hash}  {name}\n").into_bytes();
        let signature = signer(self.signer).sign(&checksums).as_ref().to_vec();
        let mut arrives = file.clone();
        (self.sends)(&mut arrives);
        // The size that is announced, and what is sent.
        let files = [
            (name, file.len(), arrives),
            ("checksums.txt".to_owned(), checksums.len(), checksums),
            ("checksums.txt.sig".to_owned(), signature.len(), signature),
        ];
        let assets: Vec<_> = files
            .iter()
            .map(|(name, size, _)| {
                let address = format!("{base}/{name}");
                serde_json::json!({"name": name, "size": size, "browser_download_url": address})
            })
            .collect();
        let release = serde_json::json!({
            "tag_name": format!("v{}", self.offers),
            "html_url": base,
            "prerelease": self.offers.contains('-'),
            "assets": assets,
        });
        // A preview reads the list, and other versions only read which one is the latest.
        let latest = release.to_string().into_bytes();
        let releases = serde_json::json!([release]).to_string().into_bytes();
        std::thread::spawn(move || {
            for client in listener.incoming() {
                let mut client = client.unwrap();
                let asked = asked_for(&client);
                let file = files.iter().find(|(name, ..)| *name == asked);
                let (size, content) = match file {
                    Some((_, size, content)) => (*size, content),
                    None if asked == "releases.json" => (releases.len(), &releases),
                    None if asked == "latest.json" => (latest.len(), &latest),
                    None => panic!("nobody published {asked}"),
                };
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {size}\r\nConnection: close\r\n\r\n"
                );
                client.write_all(head.as_bytes()).unwrap();
                // Whoever has heard enough hangs up.
                let _ = client.write_all(content);
            }
        });
        base
    }
}

/// Reads a request and returns the name of the file in it.
fn asked_for(client: &TcpStream) -> String {
    let mut lines = BufReader::new(client).lines().map(Result::unwrap);
    let first = lines.next().unwrap();
    lines.find(String::is_empty).unwrap();
    first.split(' ').nth(1).unwrap().trim_start_matches('/').to_owned()
}

/// What downloads left beside the program.
fn leftovers(place: &Path) -> Vec<PathBuf> {
    let paths = fs::read_dir(place).unwrap().map(|entry| entry.unwrap().path());
    paths.filter(|path| path.is_dir()).collect()
}

fn wait_until<T>(what: &str, mut done: impl FnMut() -> Option<T>) -> T {
    let started = Instant::now();
    loop {
        if let Some(result) = done() {
            return result;
        }
        assert!(started.elapsed() < PATIENCE, "waited too long until {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

// The names are those of the files that `packaging/` makes.

#[cfg(windows)]
fn file_name(program: &str) -> String {
    format!("{program}.exe")
}

#[cfg(windows)]
fn download_name(program: &str, version: &str) -> String {
    format!("{program}-v{version}-x86_64-pc-windows-msvc-setup.exe")
}

/// The archive that is there for people who do not want to install anything.
#[cfg(windows)]
fn archive(folder: &Path, name: &str, version: &str, program: &[u8]) -> (String, Vec<u8>) {
    let inside = format!("{name}-v{version}-x86_64-pc-windows-msvc");
    fs::create_dir(folder.join(&inside)).unwrap();
    fs::write(folder.join(&inside).join(file_name(name)), program).unwrap();
    let name = format!("{inside}.zip");
    let made = Command::new("tar").current_dir(folder).args(["-acf", &name, &inside]).status();
    assert!(made.unwrap().success());
    let file = fs::read(folder.join(&name)).unwrap();
    (name, file)
}

/// The installer and the archive leave one of these files. Those of a preview had its name.
#[cfg(windows)]
fn mark(place: &Path, _: &Path, program: &str, is_portable: bool) {
    let kind = if is_portable { "portable" } else { "installer" };
    let mark = fs::read_to_string(format!("packaging/windows/{NAME}-{kind}.txt")).unwrap();
    fs::write(place.join(format!("{program}-{kind}.txt")), mark.replace(NAME, program)).unwrap();
}

/// People name an AppImage as they like, and an update leaves it that way.
#[cfg(not(windows))]
fn file_name(_: &str) -> String {
    "RuneDesk.AppImage".to_owned()
}

#[cfg(not(windows))]
fn download_name(program: &str, version: &str) -> String {
    format!("{program}-{version}-x86_64.AppImage")
}

#[cfg(not(windows))]
fn archive(_: &Path, _: &str, _: &str, _: &[u8]) -> (String, Vec<u8>) {
    unreachable!("there is no archive for Linux")
}

#[cfg(not(windows))]
fn mark(_: &Path, app: &Path, _: &str, _: bool) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(app, fs::Permissions::from_mode(0o755)).unwrap();
}
