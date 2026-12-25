//! What people see of new versions, and when one is installed.

mod harness;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use egui::Key;
use egui_kittest::kittest::Queryable;
use harness::{CTRL, Desktop, Options};
use runedesk::files::{Answer, Contents, Order, Preview, RemotePath};
use runedesk::model::Settings;
use runedesk::runtime::{Input, Progress};
use runedesk::store::Store;
use runedesk::updates::{Aftermath, Job, Update, Updates, Way};

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// A source of versions that does what the test says.
#[derive(Default)]
struct Source {
    /// What the next looks find, in order. After that, there is nothing new.
    finds: Mutex<Vec<Result<Option<Update>, String>>>,
    looks: AtomicUsize,
    /// Waits for these before the download goes on or ends.
    download: Mutex<Option<mpsc::Receiver<Result<u8, String>>>>,
    /// Why the next installation fails.
    refuses: Mutex<Option<String>>,
    installs: Arc<AtomicUsize>,
}

impl Updates for Source {
    fn look(&self) -> Result<Option<Update>, String> {
        self.looks.fetch_add(1, Ordering::Relaxed);
        let mut finds = self.finds.lock().unwrap();
        if finds.is_empty() { Ok(None) } else { finds.remove(0) }
    }

    fn download(&self, _: &str, progress: &dyn Fn(u8)) -> Result<Job, String> {
        if let Some(steps) = self.download.lock().unwrap().take() {
            for step in steps {
                progress(step?);
            }
        }
        let (installs, refuses) = (self.installs.clone(), self.refuses.lock().unwrap().take());
        Ok(Job::new(move || {
            installs.fetch_add(1, Ordering::Relaxed);
            refuses.map_or(Ok(()), Err)
        }))
    }
}

impl Source {
    fn with(finds: impl IntoIterator<Item = Result<Option<Update>, String>>) -> Arc<Self> {
        Arc::new(Self { finds: Mutex::new(finds.into_iter().collect()), ..Self::default() })
    }

    /// Lets the test say how a download goes on.
    fn steer_download(&self) -> mpsc::Sender<Result<u8, String>> {
        let (sender, steps) = mpsc::channel();
        *self.download.lock().unwrap() = Some(steps);
        sender
    }

    fn looks(&self) -> usize {
        self.looks.load(Ordering::Relaxed)
    }

    fn installs(&self) -> usize {
        self.installs.load(Ordering::Relaxed)
    }
}

fn found(version: &str, way: Way) -> Result<Option<Update>, String> {
    Ok(Some(Update { version: version.to_owned(), way }))
}

fn by_hand(version: &str) -> Result<Option<Update>, String> {
    found(version, Way::ByHand("Download it yourself.".to_owned()))
}

fn start(updates: &Arc<Source>) -> Desktop {
    Desktop::new(Options { updates: updates.clone(), ..Options::default() })
}

/// Starts without looking for new versions.
fn start_out_of_date(updates: &Arc<Source>) -> Desktop {
    Desktop::new(Options {
        updates: updates.clone(),
        prepare: Box::new(|store: &mut Store| {
            let settings = Settings { look_for_updates: false, ..Settings::default() };
            store.save_settings(&settings).unwrap();
        }),
        ..Options::default()
    })
}

#[test]
fn a_new_version_announces_itself_and_says_how_to_get_it() {
    let updates = Source::with([by_hand("9.0.0")]);
    let mut desktop = start(&updates);
    desktop.wait_for("RuneDesk 9.0.0 is out");
    assert!(desktop.listed().len() > 1, "the list stays in front");

    desktop.click("See");
    desktop.wait_for("Download it yourself.");
    assert!(!desktop.shows("Restart and install"));
    let page = desktop.opens("Open the download page");
    assert_eq!(page.as_deref(), Some("https://github.com/runedesk/runedesk/releases/tag/v9.0.0"));
}

#[test]
fn runedesk_looks_once_a_day_and_announces_a_version_once() {
    let updates = Source::with([by_hand("9.0.0"), by_hand("9.0.0"), by_hand("9.1.0")]);
    let mut desktop = start(&updates);
    desktop.wait_for("9.0.0 is out");
    desktop.click("Close");
    desktop.skip(DAY - Duration::from_secs(1));
    assert_eq!(updates.looks(), 1);

    desktop.skip(Duration::from_secs(2));
    desktop.wait_until("it looks again", |_| updates.looks() == 2);
    desktop.rest();
    assert!(!desktop.shows("is out"), "that one is known");

    desktop.skip(DAY);
    desktop.wait_for("9.1.0 is out");
}

#[test]
fn nobody_asks_for_new_versions_once_that_is_turned_off() {
    let updates = Source::with([]);
    let mut desktop = start_out_of_date(&updates);
    desktop.skip(DAY * 2);
    assert_eq!(updates.looks(), 0);

    desktop.click("Settings");
    desktop.click("Look for a new version");
    desktop.wait_for("This is the newest version.");
    assert_eq!(updates.looks(), 1);

    desktop.click("Keep RuneDesk up to date");
    desktop.wait_until_saved("the choice", |library| library.settings.look_for_updates);
}

#[test]
fn nothing_is_downloaded_without_a_click_once_that_is_turned_off() {
    let updates = Source::with([found("9.0.0", Way::Here)]);
    let mut desktop = start_out_of_date(&updates);
    desktop.click("Settings");
    desktop.click("Look for a new version");
    desktop.wait_for("9.0.0 is out");
    desktop.settle();
    assert!(!desktop.shows("9.0.0 is ready"));

    desktop.click("Download");
    desktop.wait_for("9.0.0 is ready");
    desktop.click_and_close("Restart and install");
    assert_eq!(updates.installs(), 1);
}

#[test]
fn a_look_without_a_network_bothers_nobody_and_can_be_repeated() {
    let offline = || Err("no such host".to_owned());
    let updates = Source::with([offline(), offline(), by_hand("9.0.0"), offline()]);
    let mut desktop = start(&updates);
    desktop.wait_until("it looks", |_| updates.looks() == 1);
    desktop.rest();
    assert!(!desktop.shows("no such host"));

    desktop.click("Settings");
    desktop.wait_for("RuneDesk could not look for a new version. no such host");
    desktop.click("Look for a new version");
    desktop.wait_until("it looks again", |_| updates.looks() == 2);
    desktop.wait_for("no such host");
    desktop.click("Look for a new version");
    desktop.wait_for("9.0.0 is out");
    assert!(!desktop.shows("no such host"));
    assert!(!desktop.shows("See"), "whoever asked is already looking");

    desktop.click("Look for a new version");
    desktop.wait_for("no such host");
    assert!(desktop.shows("9.0.0 is out"), "it still is");
}

#[test]
fn a_new_version_arrives_by_itself_and_waits_for_someone_to_restart() {
    let updates = Source::with([found("9.0.0", Way::Here)]);
    let steps = updates.steer_download();
    let mut desktop = start(&updates);
    steps.send(Ok(41)).unwrap();
    desktop.wait_until("it looks", |_| updates.looks() == 1);
    desktop.settle();
    assert!(!desktop.shows("9.0.0"), "nobody has to know before there is something to do");
    desktop.click("Settings");
    desktop.wait_for("Downloading RuneDesk 9.0.0, 41 %");
    desktop.skip(DAY * 2);
    assert_eq!(updates.looks(), 1, "it does not look for the next one meanwhile");

    desktop.click("Sessions");
    drop(steps);
    desktop.wait_for("9.0.0 is ready");
    assert_eq!(updates.installs(), 0);
    desktop.click_and_close("Restart");
    assert_eq!(updates.installs(), 1);
}

#[test]
fn a_version_that_nobody_wanted_to_install_is_not_installed_at_the_end() {
    let updates = Source::with([found("9.0.0", Way::Here)]);
    let mut desktop = start(&updates);
    desktop.wait_for("9.0.0 is ready");
    drop(desktop);
    assert_eq!(updates.installs(), 0);
}

#[test]
fn a_restart_asks_first_while_sessions_are_open() {
    let updates = Source::with([found("9.0.0", Way::Here)]);
    let mut desktop = start(&updates);
    desktop.wait_for("9.0.0 is ready");
    let connection = desktop.open("build");
    desktop.click("Restart");
    desktop.wait_for("This ends 1 session");
    desktop.press(Key::Escape);
    desktop.wait_gone("This ends 1 session");
    assert_eq!(updates.installs(), 0);

    // The message is gone after the click, but the settings still have the button.
    desktop.click("Settings");
    desktop.click("Restart and install");
    desktop.wait_for("This ends 1 session");
    desktop.press(Key::Escape);
    desktop.wait_gone("This ends 1 session");

    desktop.report(&connection, Progress::Ended(None));
    desktop.click_and_close("Restart and install");
    assert_eq!(updates.installs(), 1);
}

#[test]
fn a_restart_does_not_throw_away_what_someone_is_typing() {
    let updates = Source::with([found("9.0.0", Way::Here)]);
    let mut desktop = start(&updates);
    desktop.wait_for("9.0.0 is ready");
    desktop.press_with(CTRL, Key::N);
    desktop.fill("Name", "half a session");
    desktop.click("Restart");
    desktop.wait_for("Discard");
    assert_eq!(updates.installs(), 0);
    assert_eq!(desktop.value("Name").as_deref(), Some("half a session"));
}

#[test]
fn a_restart_does_not_throw_away_the_text_of_a_file() {
    let updates = Source::with([found("9.0.0", Way::Here)]);
    let mut desktop = start(&updates);
    desktop.wait_for("9.0.0 is ready");
    let connect = desktop.open("nas");
    let ticket = |desktop: &Desktop| match desktop.inputs(&connect).pop() {
        Some(Input::Files(Order::Start(ticket, _))) => ticket,
        other => panic!("{other:?}"),
    };
    let file = RemotePath::new("/srv/notes.txt");
    let read = Preview { file, contents: Contents(b"one\n".to_vec()), is_cut: false };
    let answer = Progress::Files(ticket(&desktop), Answer::Read(read));
    desktop.report(&connect, answer);
    desktop.type_text("zero ");
    desktop.click("Restart");
    desktop.click("Restart and install");
    desktop.wait_for("Discard your changes?");
    assert_eq!(updates.installs(), 0);
}

#[test]
fn a_failed_download_or_installation_says_why_and_can_be_repeated() {
    let updates = Source::with([found("9.0.0", Way::Here)]);
    let steps = updates.steer_download();
    let mut desktop = start(&updates);
    steps.send(Err("The signature is wrong.".to_owned())).unwrap();
    desktop.wait_for("9.0.0 is out");
    desktop.click("See");
    desktop.wait_for("The download failed. The signature is wrong.");
    assert!(!desktop.shows("Restart and install"));

    *updates.refuses.lock().unwrap() = Some("The disk is full.".to_owned());
    desktop.click("Download");
    desktop.wait_for("9.0.0 is ready");
    assert!(!desktop.shows("The signature is wrong."));
    desktop.click("Restart and install");
    desktop.wait_for("The update did not start. The disk is full.");

    desktop.click("Download");
    desktop.wait_for("9.0.0 is ready");
}

#[test]
fn a_failed_update_is_explained_after_the_version_from_before_came_back() {
    let problem = Some("The update did not work.".to_owned());
    let aftermath = Aftermath { problem, keep: None };
    let mut desktop = Desktop::new(Options { aftermath, ..Options::default() });
    desktop.wait_for("The update did not work.");
    // Nothing repeats it, and someone may only look later.
    (0..5).for_each(|_| desktop.rest());
    assert!(desktop.shows("The update did not work."));
}

/// Counts how often this version is kept.
fn keeping(result: Result<(), String>) -> (Aftermath, Arc<AtomicUsize>) {
    let kept = Arc::new(AtomicUsize::new(0));
    let count = kept.clone();
    let keep = Job::new(move || {
        count.fetch_add(1, Ordering::Relaxed);
        result
    });
    (Aftermath { problem: None, keep: Some(keep) }, kept)
}

#[test]
fn a_new_version_stays_once_it_shows_the_library() {
    let (aftermath, kept) = keeping(Ok(()));
    let mut desktop = Desktop::new(Options { aftermath, ..Options::default() });
    desktop.wait_for(&format!("RuneDesk is now version {}", env!("CARGO_PKG_VERSION")));
    assert_eq!(kept.load(Ordering::Relaxed), 1);

    // Whoever starts it may not be able to unlock it before the old one comes back.
    let (aftermath, kept) = keeping(Ok(()));
    let options = Options { aftermath, verify: harness::canceled, ..Options::default() };
    let mut desktop = Desktop::new(options.locked());
    desktop.wait_for("Verification was canceled.");
    desktop.settle();
    assert_eq!(kept.load(Ordering::Relaxed), 1);

    let (aftermath, _) = keeping(Err("No such folder.".to_owned()));
    let mut desktop = Desktop::new(Options { aftermath, ..Options::default() });
    desktop.wait_for("RuneDesk could not keep this version.");
}

#[test]
fn a_new_version_that_cannot_open_the_library_makes_room_for_the_one_from_before() {
    let (aftermath, kept) = keeping(Ok(()));
    let mut desktop = Desktop::new(Options { aftermath, is_damaged: true, ..Options::default() });
    // The window was already told to close. It says so again after another try.
    desktop.click_and_close("Try again");
    assert_eq!(kept.load(Ordering::Relaxed), 0);
}

fn picture_options() -> Options {
    let updates = Source::with([found("0.3.0", Way::Here)]);
    Options { updates, ..Options::default() }
}

fn show_about(desktop: &mut Desktop) {
    desktop.wait_for("is out");
    desktop.click("See");
}

/// Draws the screens for people to look at, into Cargo's temporary folder.
#[test]
#[ignore = "draws pictures and checks nothing"]
fn pictures() {
    harness::draw(vec![
        ("update-ready", picture_options, |desktop| desktop.wait_for("is ready")),
        (
            "update-by-hand",
            || Options {
                updates: Source::with([found(
                    "0.3.0",
                    Way::ByHand(
                        "This copy was installed with apt. Download the new .deb file and \
                         install it the same way."
                            .to_owned(),
                    ),
                )]),
                ..Options::default()
            },
            show_about,
        ),
        (
            "update-arriving",
            || {
                let updates = Source::with([found("0.3.0", Way::Here)]);
                let steps = updates.steer_download();
                steps.send(Ok(41)).unwrap();
                // Long enough for the picture.
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_secs(10));
                    drop(steps);
                });
                Options { updates, ..Options::default() }
            },
            |desktop| {
                desktop.click("Settings");
                desktop.wait_for("41 %");
                desktop.window.get_by_label("Keep RuneDesk up to date").scroll_to_me();
            },
        ),
        ("update-restart", picture_options, |desktop| {
            desktop.wait_for("is ready");
            desktop.open("build");
            desktop.click("Restart");
        }),
    ]);
}
