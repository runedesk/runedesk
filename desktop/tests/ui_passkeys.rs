//! Unlocking RuneDesk with a security key instead of Windows Hello or polkit.

mod device;
mod harness;

use std::sync::Arc;
use std::time::Duration;

use device::{Device, PIN};
use egui::Key;
use harness::{CTRL, Desktop, Gate, LOCKED, Memory, Options, Scene, Slow, canceled};
use runedesk::platform::security_key::SecurityKeyError;
use runedesk::platform::verify::VerifyError;
use runedesk::platform::window::ParentWindow;
use runedesk::runtime::{Input, Progress, SecretAnswer};
use runedesk::store::{SecretLink, SecretRef};
use runedesk::ui::Event;
use runedesk::vault::{Secret, SecretError, SecretStore};
use runedesk::workspace::{Question, SecretKind, SecretRequest};

const SECRET: &str = "synthetic-reveal-me";
const ADD: &str = "Add a passkey or security key…";
const NAME: &str = "It can then unlock RuneDesk.";
const ASKS_PIN: &str = "PIN of the security key";
const TOUCH: &str = "Touch your security key.";
const SWITCH: &str = "Lock RuneDesk";
/// Only there while RuneDesk locks.
const LOCKS: &str = "Lock it by itself";
const FORGET: &str = "Forget all secrets…";
const BY_SYSTEM: &str = if cfg!(windows) { "Use Windows Hello" } else { "Use the system password" };

fn missing() -> VerifyError {
    VerifyError::Unavailable("Nothing is set up here.".to_owned())
}

fn cannot_verify(_: ParentWindow, _: &str) -> Result<(), VerifyError> {
    Err(missing())
}

/// A computer with this security key. Its settings ask for a lock after 15 minutes.
fn with(device: &Arc<Device>) -> Options {
    let fixture = Some("shared-credentials.json");
    Options { fixture, security_keys: device.keys(), ..Options::default() }
}

/// The same, where the system cannot verify anyone.
fn only(device: &Arc<Device>) -> Options {
    Options { verify: cannot_verify, can_verify: || Err(missing()), ..with(device) }
}

/// Answers the dialog that is open, with a PIN and a touch.
fn use_key(desktop: &mut Desktop, device: &Device) {
    desktop.wait_for(ASKS_PIN);
    desktop.type_text(PIN);
    desktop.press(Key::Enter);
    desktop.wait_for(TOUCH);
    device.touch();
    desktop.wait_gone(TOUCH);
}

/// Adds a key from the settings, where nobody was verified yet.
fn add(desktop: &mut Desktop, device: &Device, name: &str) {
    desktop.open_settings();
    desktop.click(ADD);
    desktop.wait_for(NAME);
    desktop.type_text(name);
    desktop.press(Key::Enter);
    use_key(desktop, device);
    desktop.wait_for(&format!("Remove {}", name.trim()));
}

/// Has RuneDesk lock from now on, which takes the key that was added.
fn lock_from_now_on(desktop: &mut Desktop, device: &Device) {
    desktop.open_settings();
    desktop.click(SWITCH);
    use_key(desktop, device);
    desktop.wait_for(LOCKS);
}

#[test]
fn a_security_key_opens_runedesk() {
    let device = Device::plugged_in();
    let mut desktop = Desktop::new(with(&device));
    add(&mut desktop, &device, "YubiKey");
    let saved = desktop.saved().passkeys;
    assert_eq!((saved.len(), saved[0].name.as_str()), (1, "YubiKey"));
    lock_from_now_on(&mut desktop, &device);

    let mut desktop = desktop.restart_with(with(&device));
    // Nobody has to click for that.
    desktop.wait_for(ASKS_PIN);
    assert!(desktop.shows(LOCKED) && desktop.shows("Unlock RuneDesk"));
    assert!(!desktop.shows("web-a") && !desktop.shows("YubiKey"));
    assert!(desktop.is_focused("PIN") && !desktop.is_readable("PIN"));
    desktop.type_text("wrong");
    desktop.press(Key::Enter);
    desktop.wait_for("That PIN is wrong. 7 tries are left");
    assert_eq!(desktop.value("PIN").as_deref(), Some(""));
    use_key(&mut desktop, &device);
    desktop.wait_gone(LOCKED);
    let (challenge, _) = device.asked().pop().unwrap();
    assert_eq!(challenge.application, "runedesk.app");
    assert!(challenge.verify, "a stolen key is not enough");
}

#[test]
fn a_key_makes_locking_possible_where_the_system_verifies_nobody() {
    let device = Device::plugged_in();
    let mut desktop = Desktop::new(only(&device));
    desktop.click("Settings");
    desktop.wait_for("Nothing could unlock it for now. Nothing is set up here.");
    assert!(!desktop.is_enabled(SWITCH));
    add(&mut desktop, &device, "YubiKey");
    assert!(desktop.is_enabled(SWITCH) && !desktop.shows("Nothing could unlock it"));
    lock_from_now_on(&mut desktop, &device);
    desktop.skip(Duration::from_secs(15 * 60));
    desktop.settle();
    assert!(desktop.shows(LOCKED) && !desktop.shows(ASKS_PIN), "nobody is here to answer");
    desktop.click("Unlock");
    desktop.wait_for(ASKS_PIN);
    assert!(!desktop.shows(BY_SYSTEM), "it would lead nowhere");
    use_key(&mut desktop, &device);
    desktop.wait_gone(LOCKED);
}

#[test]
fn a_secret_is_shown_after_a_touch_and_not_after_giving_up() {
    let device = Device::plugged_in();
    let passkey = made_before(&device);
    // The system would refuse, so only the key can lead there.
    let mut desktop = Desktop::new(Options {
        verify: canceled,
        prepare: Box::new(move |store| store.add_passkey(&passkey).unwrap()),
        ..with(&device)
    });
    desktop.save_login();
    desktop.click("Reveal");
    desktop.wait_for(ASKS_PIN);
    desktop.fill("PIN", PIN);
    desktop.press(Key::Enter);
    desktop.wait_for(TOUCH);
    desktop.press(Key::Escape);
    desktop.wait_gone(TOUCH);
    desktop.settle();
    assert_eq!(desktop.tasks(), 0, "nothing waits for the key any more");
    device.touch();
    desktop.settle();
    assert!(!desktop.shows(SECRET), "nobody waits for this touch");

    desktop.click("Reveal");
    desktop.wait_for(ASKS_PIN);
    desktop.fill("PIN", PIN);
    desktop.press(Key::Enter);
    desktop.wait_for(SECRET);
}

/// A passkey that was added in an earlier life of the library.
fn made_before(device: &Arc<Device>) -> runedesk::model::Passkey {
    let mut desktop = Desktop::new(with(device));
    add(&mut desktop, device, "made before");
    desktop.saved().passkeys.remove(0)
}

#[test]
fn the_system_can_verify_instead_of_a_key_that_is_not_here() {
    let device = Device::plugged_in();
    let passkey = made_before(&device);
    device.refuse(SecurityKeyError::NotFound);
    let options = Options {
        prepare: Box::new(move |store| store.add_passkey(&passkey).unwrap()),
        ..with(&device)
    };
    let mut desktop = Desktop::new(options.locked());
    desktop.wait_for("No security key is plugged in.");
    device.refuse(SecurityKeyError::TimedOut);
    desktop.click("Try again");
    desktop.wait_for("Nobody touched the security key in time.");
    assert!(desktop.shows(LOCKED));
    desktop.click(BY_SYSTEM);
    desktop.wait_gone(LOCKED);
    assert!(!desktop.shows("Nobody touched"), "the dialog is gone too");
}

#[test]
fn a_key_that_nobody_added_unlocks_nothing() {
    let device = Device::plugged_in();
    let mut passkey = made_before(&device);
    // The device signs with another key than the one that was added.
    *passkey.public_key.last_mut().unwrap() ^= 1;
    let options = Options {
        prepare: Box::new(move |store| store.add_passkey(&passkey).unwrap()),
        ..with(&device)
    };
    let mut desktop = Desktop::new(options.locked());
    use_key(&mut desktop, &device);
    desktop.wait_for("its signature is wrong");
    assert!(desktop.shows(LOCKED));
}

#[test]
fn adding_and_removing_a_key_needs_someone_to_be_verified() {
    let device = Device::plugged_in();
    let passkey = made_before(&device);
    let mut desktop = Desktop::new(Options {
        verify: canceled,
        prepare: Box::new(move |store| store.add_passkey(&passkey).unwrap()),
        ..with(&device)
    });
    desktop.click("Settings");
    for (button, confirm) in [(ADD, None), ("Remove made before", Some("Remove passkey"))] {
        desktop.click(button);
        if let Some(confirm) = confirm {
            desktop.click(confirm);
        }
        desktop.wait_for(ASKS_PIN);
        desktop.click(BY_SYSTEM);
        desktop.wait_for("Verification was canceled.");
        assert!(!desktop.shows(NAME));
        assert_eq!(desktop.saved().passkeys.len(), 1);
        desktop.window.run_ok();
    }
    desktop.click("Remove made before");
    desktop.click("Remove passkey");
    use_key(&mut desktop, &device);
    desktop.wait_until_saved("the removal", |library| library.passkeys.is_empty());
    desktop.wait_gone("Remove made before");
}

#[test]
fn a_broken_system_prompt_is_no_way_around_a_key() {
    let device = Device::plugged_in();
    let passkey = made_before(&device);
    // It says that it can verify people, and then it cannot.
    let mut desktop = Desktop::new(Options {
        verify: cannot_verify,
        prepare: Box::new(move |store| store.add_passkey(&passkey).unwrap()),
        ..with(&device)
    });
    desktop.click("Settings");
    desktop.click(ADD);
    desktop.wait_for(ASKS_PIN);
    desktop.click(BY_SYSTEM);
    desktop.wait_for("Nothing is set up here.");
    assert!(!desktop.shows(NAME));
    desktop.click("Verify it is you before each reveal");
    desktop.wait_for(ASKS_PIN);
    desktop.click(BY_SYSTEM);
    desktop.settle();
    assert!(desktop.saved().settings.require_os_auth);
}

#[test]
fn the_only_key_to_a_locked_runedesk_stays() {
    let device = Device::plugged_in();
    let mut desktop = Desktop::new(only(&device));
    add(&mut desktop, &device, "last");
    assert!(desktop.is_enabled("Remove last"));
    lock_from_now_on(&mut desktop, &device);
    assert!(!desktop.is_enabled("Remove last"));
    assert!(desktop.shows("so this one stays until you turn its lock off."));
    desktop.click(ADD);
    use_key(&mut desktop, &device);
    desktop.wait_for(NAME);
    desktop.type_text("spare");
    desktop.press(Key::Enter);
    use_key(&mut desktop, &device);
    desktop.wait_for("Remove spare");
    assert!(desktop.is_enabled("Remove last") && desktop.is_enabled("Remove spare"));

    // Where the system can verify people, no key is the only way.
    let mut desktop = Desktop::new(with(&device));
    add(&mut desktop, &device, "one of two ways");
    lock_from_now_on(&mut desktop, &device);
    assert!(desktop.is_enabled("Remove one of two ways"));
}

#[test]
fn a_lock_takes_the_dialog_and_its_answer_away() {
    let device = Device::plugged_in();
    let mut desktop = Desktop::new(with(&device).locked());
    desktop.wait_gone(LOCKED);
    desktop.click("Settings");
    desktop.click(ADD);
    desktop.wait_for(NAME);
    desktop.type_text("late");
    desktop.press(Key::Enter);
    desktop.wait_for(ASKS_PIN);
    desktop.fill("PIN", PIN);
    desktop.press(Key::Enter);
    desktop.wait_for(TOUCH);
    // Otherwise it could still make a key for nobody, because it starts to wait too late.
    desktop.wait_until("the security key", |_| device.waits());
    desktop.skip(Duration::from_secs(15 * 60));
    assert!(desktop.shows(LOCKED) && !desktop.shows(TOUCH));
    device.touch();
    desktop.settle();
    assert!(desktop.saved().passkeys.is_empty() && device.made().is_empty());
}

#[test]
fn a_key_needs_a_name_and_is_added_once() {
    let device = Device::plugged_in();
    let mut desktop = Desktop::new(with(&device));
    desktop.click("Settings");
    desktop.click(ADD);
    desktop.wait_for(NAME);
    assert!(!desktop.is_enabled("Continue"));
    desktop.type_text("  ");
    desktop.press(Key::Enter);
    assert!(desktop.is_focused("Passkey name") && !desktop.is_enabled("Continue"));
    assert!(!desktop.shows(BY_SYSTEM), "nobody has to be verified now");
    desktop.press(Key::Escape);
    desktop.wait_gone(NAME);

    add(&mut desktop, &device, " YubiKey ");
    desktop.click(ADD);
    use_key(&mut desktop, &device);
    desktop.wait_for(NAME);
    device.refuse(SecurityKeyError::AlreadyAdded);
    desktop.type_text("again");
    desktop.press(Key::Enter);
    desktop.wait_for("This one was added before.");
    desktop.click("Cancel");
    desktop.wait_gone("This one was added before.");
    let saved = desktop.saved().passkeys;
    assert_eq!((saved.len(), saved[0].name.as_str()), (1, "YubiKey"));
    assert_eq!(saved[0].created_at, harness::NOW);

    desktop.click(ADD);
    use_key(&mut desktop, &device);
    desktop.wait_for(NAME);
    desktop.type_text("spare");
    desktop.press(Key::Enter);
    use_key(&mut desktop, &device);
    desktop.wait_for("Remove spare");
    let known: Vec<_> = device.made().into_iter().map(|key| key.known).collect();
    assert_eq!(known, [vec![], vec![vec![0]]], "so a device can tell that it was added");
}

/// A vault whose values outlive the app, as the system's own does.
struct Kept;

static KEPT: std::sync::LazyLock<Memory> = std::sync::LazyLock::new(Memory::default);

impl SecretStore for Kept {
    fn put(&self, it: &SecretRef, secret: &Secret) -> Result<(), SecretError> {
        KEPT.put(it, secret)
    }

    fn read(&self, it: &SecretRef) -> Result<Secret, SecretError> {
        KEPT.read(it)
    }

    fn delete(&self, it: &SecretRef) -> Result<(), SecretError> {
        KEPT.delete(it)
    }
}

#[test]
fn someone_who_lost_the_only_key_can_start_over() {
    let device = Device::plugged_in();
    let options = || Options { open_vault: |_| Ok(Box::new(Kept)), ..only(&device) };
    let mut desktop = Desktop::new(options());
    desktop.save_login();
    add(&mut desktop, &device, "lost");
    let stored = |library: &runedesk::store::Library| {
        library.secrets.values().find_map(|link| match link {
            SecretLink::Stored(reference) => Some(reference.clone()),
            SecretLink::NeedsInput => None,
        })
    };
    let before = desktop.saved();
    let reference = stored(&before).unwrap();
    lock_from_now_on(&mut desktop, &device);
    let mut desktop = desktop.restart_with(options());
    desktop.wait_for(ASKS_PIN);
    desktop.press(Key::Escape);
    desktop.wait_gone(ASKS_PIN);
    // What would help, before someone deletes everything.
    desktop.wait_for("Only a passkey can unlock it for now. Nothing is set up here.");
    desktop.click(FORGET);
    desktop.click("Cancel");
    assert!(desktop.shows(LOCKED) && KEPT.read(&reference).is_ok());

    desktop.click(FORGET);
    desktop.click("Forget all secrets");
    desktop.wait_gone(LOCKED);
    assert_eq!(KEPT.read(&reference), Err(SecretError::Missing));
    let saved = desktop.saved();
    assert!(saved.passkeys.is_empty() && stored(&saved).is_none());
    assert_eq!((saved.sessions, saved.credentials), (before.sessions, before.credentials));
    desktop.click("Settings");
    desktop.click("Open revealed");
    assert!(desktop.shows("This secret is not saved here. Enter it again."));
    assert!(!desktop.shows(LOCKS) && !desktop.is_enabled(SWITCH), "nothing could unlock it");
    let desktop = desktop.restart_with(options());
    assert!(!desktop.shows(LOCKED));
}

/// A keyring that is locked and deletes nothing, as they can be on Linux.
#[derive(Default)]
struct Stubborn(Memory);

impl SecretStore for Stubborn {
    fn put(&self, it: &SecretRef, secret: &Secret) -> Result<(), SecretError> {
        self.0.put(it, secret)
    }

    fn read(&self, it: &SecretRef) -> Result<Secret, SecretError> {
        self.0.read(it)
    }

    fn delete(&self, _: &SecretRef) -> Result<(), SecretError> {
        Err(SecretError::StoreLocked)
    }
}

#[test]
fn nobody_is_told_that_secrets_are_gone_which_are_not() {
    let device = Device::plugged_in();
    let open_vault = |_: &std::path::Path| Ok(Box::<Stubborn>::default() as Box<dyn SecretStore>);
    let mut desktop = Desktop::new(Options { open_vault, ..only(&device) });
    desktop.save_login();
    add(&mut desktop, &device, "lost");
    lock_from_now_on(&mut desktop, &device);
    desktop.click("Lock");
    desktop.click(FORGET);
    desktop.click("Forget all secrets");
    desktop.wait_for("could not delete all of them yet");
    assert!(!desktop.shows(LOCKED) && !desktop.shows("is gone"));
}

#[test]
fn nobody_forgets_everything_once_it_is_unlocked() {
    static PROMPT: Gate = Gate::open();
    let prompt = PROMPT.close();
    let options = Options {
        verify: |_, _| {
            PROMPT.pass();
            Ok(())
        },
        can_verify: || Err(missing()),
        ..Options::default()
    };
    let mut desktop = Desktop::new(options.locked());
    desktop.wait_for("Nothing can unlock it for now. Nothing is set up here.");
    desktop.click(FORGET);
    assert!(desktop.shows("Forget every saved secret?"));
    drop(prompt);
    desktop.wait_gone(LOCKED);
    assert!(!desktop.shows("Forget every saved secret?"));
}

/// The system says that it can verify people, and then it never can.
#[test]
fn a_prompt_that_does_not_work_leaves_a_way_out() {
    for keys in [0, 1] {
        let device = Device::plugged_in();
        device.refuse(SecurityKeyError::NotFound);
        let options = Options {
            verify: cannot_verify,
            prepare: Box::new(move |store| {
                for _ in 0..keys {
                    store.add_passkey(&passkey("lost", 3)).unwrap();
                }
            }),
            ..with(&device)
        };
        let mut desktop = Desktop::new(options.locked());
        let by_system = |desktop: &mut Desktop| {
            if keys > 0 {
                desktop.wait_for("No security key is plugged in.");
                // Always there, because someone may have repaired it.
                desktop.click(BY_SYSTEM);
            }
        };
        if keys > 0 {
            desktop.settle();
            assert!(!desktop.shows(FORGET), "nobody has tried the system yet");
        }
        by_system(&mut desktop);
        desktop.wait_for("can unlock it for now. Nothing is set up here.");
        assert_eq!(desktop.shows("Only a passkey"), keys > 0);
        device.refuse(SecurityKeyError::NotFound);
        desktop.click("Unlock");
        by_system(&mut desktop);
        desktop.settle();
        desktop.click(FORGET);
        desktop.click("Forget all secrets");
        desktop.wait_gone(LOCKED);
    }
}

#[test]
fn a_prompt_that_fails_once_is_no_reason_to_do_without() {
    fn busy(_: ParentWindow, _: &str) -> Result<(), VerifyError> {
        Err(VerifyError::NotNow("It is busy.".to_owned()))
    }
    let device = Device::plugged_in();
    let mut desktop = Desktop::new(Options { verify: busy, ..with(&device) });
    desktop.click("Settings");
    for button in [ADD, "Verify it is you before each reveal"] {
        desktop.click(button);
        desktop.wait_for("It is busy.");
        desktop.settle();
        assert!(!desktop.shows(NAME), "{button}");
        assert!(desktop.saved().settings.require_os_auth, "{button}");
        desktop.skip(Duration::from_secs(60));
        desktop.wait_gone("It is busy.");
    }
    let mut desktop = Desktop::new(Options { verify: busy, ..with(&device) }.locked());
    desktop.wait_for("It is busy.");
    desktop.settle();
    assert!(desktop.shows(LOCKED) && !desktop.shows(FORGET));
}

#[test]
fn a_late_system_prompt_starts_nothing_that_nobody_waits_for() {
    static PROMPT: Gate = Gate::open();
    fn verify(_: ParentWindow, _: &str) -> Result<(), VerifyError> {
        PROMPT.pass();
        Ok(())
    }
    let device = Device::plugged_in();
    let mut desktop = Desktop::new(Options { verify, ..with(&device) }.locked());
    desktop.wait_gone(LOCKED);
    let locked = PROMPT.close();
    desktop.click("Settings");
    desktop.click(ADD);
    desktop.skip(Duration::from_secs(15 * 60));
    assert!(desktop.shows(LOCKED));
    drop(locked);
    desktop.settle();
    assert!(desktop.shows(LOCKED) && !desktop.shows(NAME), "that was not for unlocking");
    desktop.click("Unlock");
    desktop.wait_gone(LOCKED);
    desktop.settle();
    assert!(!desktop.shows(NAME));

    let busy = PROMPT.close();
    let mut desktop = Desktop::new(Options {
        verify,
        prepare: Box::new(|store| store.add_passkey(&passkey("one", 3)).unwrap()),
        ..with(&device)
    });
    desktop.save_login();
    desktop.click("Settings");
    desktop.click(ADD);
    desktop.wait_for(ASKS_PIN);
    desktop.click(BY_SYSTEM);
    desktop.wait_gone(ASKS_PIN);
    desktop.click("Reveal");
    desktop.wait_for(ASKS_PIN);
    drop(busy);
    desktop.settle();
    assert!(desktop.shows(ASKS_PIN) && !desktop.shows(NAME), "the reveal goes on");
}

#[test]
fn nobody_can_lock_it_with_a_key_that_is_on_its_way_out() {
    static READING: Gate = Gate::open();
    let device = Device::plugged_in();
    let open_vault = |_: &std::path::Path| Ok(Box::new(Slow(Memory::default(), &READING)) as _);
    let mut desktop = Desktop::new(Options { open_vault, ..only(&device) });
    desktop.save_login();
    add(&mut desktop, &device, "last");
    // From here on the library has no time for anything else.
    let reading = READING.close();
    desktop.click("Reveal");
    use_key(&mut desktop, &device);
    desktop.click("Remove last");
    desktop.click("Remove passkey");
    use_key(&mut desktop, &device);
    assert_eq!(desktop.saved().passkeys.len(), 1, "it is not removed yet");
    assert!(!desktop.is_enabled(SWITCH));
    drop(reading);
    desktop.wait_until_saved("the removal", |library| library.passkeys.is_empty());
}

#[test]
fn removing_a_key_says_what_that_means_and_can_be_canceled() {
    let device = Device::plugged_in();
    for (options, is_only_way) in [(only(&device), true), (with(&device), false)] {
        let prepare = Box::new(|store: &mut runedesk::store::Store| {
            store.add_passkey(&passkey("one", 3)).unwrap();
        });
        let mut desktop = Desktop::new(Options { prepare, ..options });
        desktop.click("Settings");
        desktop.settle();
        desktop.click("Remove one");
        assert_eq!(desktop.shows("Nothing else can show that it is you"), is_only_way);
        desktop.press_with(CTRL, Key::K);
        assert!(!desktop.shows("Open settings"), "the question has the keyboard");
        desktop.click("Cancel");
        desktop.settle();
        assert!(!desktop.shows("Remove one?") && !desktop.shows(ASKS_PIN));
    }
    assert!(device.asked().is_empty());
}

#[test]
fn the_system_can_verify_for_everything_a_key_can() {
    let device = Device::plugged_in();
    let mut desktop = Desktop::new(Options {
        prepare: Box::new(|store| store.add_passkey(&passkey("one", 3)).unwrap()),
        ..with(&device)
    });
    desktop.save_login();
    desktop.click("Reveal");
    desktop.wait_for(ASKS_PIN);
    desktop.click(BY_SYSTEM);
    desktop.wait_for(SECRET);
    desktop.click("Settings");
    desktop.click(ADD);
    desktop.wait_for(ASKS_PIN);
    desktop.click(BY_SYSTEM);
    desktop.wait_for(NAME);
    desktop.press(Key::Escape);
    desktop.wait_gone(NAME);
    desktop.click(SWITCH);
    desktop.wait_for(ASKS_PIN);
    desktop.click(BY_SYSTEM);
    desktop.wait_for(LOCKS);
    desktop.click("Lock");
    desktop.settle();
    assert!(desktop.shows(LOCKED) && !desktop.shows(FORGET), "the system can unlock it");
    desktop.click("Unlock");
    desktop.wait_for(ASKS_PIN);
    desktop.click(BY_SYSTEM);
    desktop.wait_gone(LOCKED);
    desktop.click("Settings");
    desktop.click("Remove one");
    desktop.click("Remove passkey");
    desktop.wait_for(ASKS_PIN);
    desktop.click(BY_SYSTEM);
    desktop.wait_until_saved("the removal", |library| library.passkeys.is_empty());
}

#[test]
fn the_dialog_takes_only_what_is_meant_for_it() {
    let device = Device::plugged_in();
    let options = Options {
        prepare: Box::new(|store| store.add_passkey(&passkey("one", 3)).unwrap()),
        ..with(&device)
    };
    let mut desktop = Desktop::new(options.locked());
    desktop.wait_for(ASKS_PIN);
    assert!(!desktop.is_enabled("Continue"));
    desktop.press(Key::Enter);
    desktop.settle();
    assert_eq!(device.asked().len(), 1, "an empty PIN is not tried");
    desktop.press_with(CTRL, Key::K);
    assert!(desktop.shows(ASKS_PIN) && !desktop.shows("Open settings"));

    // The first question was answered. This says so again, much later.
    desktop.type_text(PIN);
    desktop.press(Key::Enter);
    desktop.wait_for(TOUCH);
    desktop.mailbox.send(Event::Passkey(1, Err(SecurityKeyError::TimedOut)));
    desktop.settle();
    assert!(desktop.shows(TOUCH) && !desktop.shows("Nobody touched"));
    desktop.click("Cancel");
    desktop.wait_gone(TOUCH);

    desktop.click("Unlock");
    desktop.wait_for(ASKS_PIN);
    desktop.type_text(PIN);
    desktop.focus("Cancel");
    desktop.press(Key::Enter);
    desktop.settle();
    assert!(!desktop.shows(ASKS_PIN) && !desktop.shows(TOUCH), "Enter presses that button");
    assert_eq!(device.asked().len(), 3);
}

#[test]
fn the_pin_can_be_typed_when_the_key_answers_before_the_dialog_is_drawn() {
    let device = Device::plugged_in();
    let mut desktop = Desktop::new(with(&device));
    add(&mut desktop, &device, "YubiKey");
    lock_from_now_on(&mut desktop, &device);
    desktop.click("Lock");
    desktop.settle();
    assert!(desktop.is_focused("Unlock"), "so the dialog takes the keyboard from it");
    // Only that, so nothing is drawn until the key has answered.
    desktop.window.key_down(Key::Enter);
    let before = device.asked().len();
    while device.asked().len() == before {
        desktop.window.step();
        std::thread::sleep(Duration::from_millis(50));
    }
    desktop.window.key_up(Key::Enter);
    desktop.settle();
    assert!(desktop.is_focused("PIN"));
    use_key(&mut desktop, &device);
    desktop.wait_gone(LOCKED);
}

#[test]
fn a_waiting_connection_goes_on_after_a_touch() {
    let device = Device::plugged_in();
    let mut desktop = Desktop::new(with(&device));
    add(&mut desktop, &device, "YubiKey");
    lock_from_now_on(&mut desktop, &device);
    let connect = desktop.open("web-a");
    desktop.click("Lock");
    let request = SecretRequest {
        kind: SecretKind::Password { credential: None },
        problem: None,
        saved_but_locked: true,
        remember: None,
    };
    desktop.report(&connect, Progress::Asked(Question::Secret(request)));
    desktop.inputs(&connect);
    desktop.click("Unlock");
    desktop.wait_for(ASKS_PIN);
    desktop.press(Key::Escape);
    desktop.wait_gone(ASKS_PIN);
    desktop.settle();
    assert!(desktop.shows(LOCKED) && desktop.inputs(&connect).is_empty());
    desktop.click("Unlock");
    desktop.wait_for(ASKS_PIN);
    assert!(desktop.is_focused("PIN"), "and not the button behind it");
    use_key(&mut desktop, &device);
    desktop.wait_gone(LOCKED);
    let answers = desktop.inputs(&connect);
    let used = answers.iter().filter(|it| matches!(it, Input::Secret(SecretAnswer::UseSaved)));
    assert_eq!(used.count(), 1, "{answers:?}");
}

#[test]
fn a_pin_is_masked_and_forgotten() {
    let device = Device::plugged_in();
    let mut desktop = Desktop::new(with(&device));
    add(&mut desktop, &device, "YubiKey");
    lock_from_now_on(&mut desktop, &device);
    desktop.click("Lock");
    desktop.click("Unlock");
    desktop.wait_for(ASKS_PIN);
    desktop.fill("PIN", PIN);
    desktop.click("Show password");
    assert!(desktop.is_readable("PIN"));
    desktop.look_elsewhere();
    assert!(!desktop.is_readable("PIN"));
    desktop.press(Key::Escape);
    desktop.wait_gone(ASKS_PIN);
    desktop.click("Unlock");
    desktop.wait_for(ASKS_PIN);
    assert_eq!(desktop.value("PIN").as_deref(), Some(""));
    desktop.press_with(CTRL, Key::Z);
    assert_eq!(desktop.value("PIN").as_deref(), Some(""));
}

#[test]
#[ignore = "draws pictures and checks nothing"]
fn pictures() {
    let device: fn() -> Options = || only(&Device::plugged_in());
    let two: fn() -> Options = || Options {
        prepare: Box::new(|store| {
            store.add_passkey(&passkey("YubiKey on my key ring", 60)).unwrap();
            store.add_passkey(&passkey("Spare key in the safe", 3)).unwrap();
        }),
        ..with(&Device::plugged_in())
    };
    let locked: fn() -> Options = || {
        let prepare = Box::new(|store: &mut runedesk::store::Store| {
            store.add_passkey(&passkey("YubiKey on my key ring", 60)).unwrap();
        });
        Options { prepare, ..with(&Device::plugged_in()) }.locked()
    };
    let scenes: Vec<Scene> = vec![
        ("passkey-name", device, |desktop| {
            desktop.click("Settings");
            desktop.click(ADD);
            desktop.wait_for(NAME);
        }),
        ("passkey-pin", locked, |desktop| {
            desktop.wait_for(ASKS_PIN);
            desktop.fill("PIN", PIN);
        }),
        ("passkey-touch", locked, |desktop| {
            desktop.wait_for(ASKS_PIN);
            desktop.fill("PIN", PIN);
            desktop.press(Key::Enter);
            desktop.wait_for(TOUCH);
        }),
        ("passkey-list", two, |desktop| {
            desktop.click("Settings");
            desktop.click(ADD);
            desktop.wait_for(ASKS_PIN);
            desktop.press(Key::Escape);
        }),
    ];
    harness::draw(scenes);
}

fn passkey(name: &str, days: i64) -> runedesk::model::Passkey {
    runedesk::model::Passkey {
        name: name.to_owned(),
        handle: name.as_bytes().to_vec(),
        public_key: Vec::new(),
        created_at: harness::NOW - days * 24 * 60 * 60 * 1000,
    }
}
