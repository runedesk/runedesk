use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use p256::ecdsa::signature::{Signer, Verifier};
use p256::ecdsa::{Signature, SigningKey};

use super::*;

const APPLICATION: &str = "ssh:";
const PIN: &str = "synthetic-1234";
const TOKEN: [u8; 32] = [7; 32];

/// A security key made of software. It checks what it is asked the way a real
/// one does.
struct Virtual {
    key: SigningKey,
    /// Long enough to need several reports.
    handle: Vec<u8>,
    protocol: PinProtocol,
    options: Vec<(&'static str, bool)>,
    /// Whether it says nothing about its key before it knows who asks, as one
    /// made with `verify-required` does.
    protects_key: bool,
    /// Whether it could do that at all.
    can_protect: bool,
    speaks_ctap2: bool,
    /// The longest handle it says it takes, if it says so.
    longest_handle: Option<u32>,
    /// How many requests it turns away, because it works for someone else.
    turns_away: u8,
    /// The same for programs that ask for a channel.
    refuses_channels: u8,
    /// Whether somebody pulls it out before it can say what it knows.
    pulled_out: bool,
    tries: u8,
    /// Whether someone touches it when it blinks.
    touched: bool,
    secret: SecretKey,
    request: Vec<u8>,
    expected: usize,
    answers: VecDeque<[u8; REPORT]>,
    asked_to_sign: bool,
    blinking: bool,
    canceled: bool,
    /// Whether it cannot read the finger on it.
    misreads_finger: bool,
    /// How often it wanted a touch before it said that it does not have a key.
    wasted_touches: u32,
}

impl Default for Virtual {
    fn default() -> Self {
        Self {
            key: SigningKey::from_slice(&[3; 32]).unwrap(),
            handle: vec![5; 200],
            protocol: PinProtocol::Two,
            options: vec![("clientPin", true)],
            protects_key: false,
            can_protect: true,
            speaks_ctap2: true,
            longest_handle: None,
            turns_away: 0,
            refuses_channels: 0,
            pulled_out: false,
            tries: 8,
            touched: true,
            secret: SecretKey::from_slice(&[2; 32]).unwrap(),
            request: Vec::new(),
            expected: 0,
            answers: VecDeque::new(),
            asked_to_sign: false,
            blinking: false,
            canceled: false,
            misreads_finger: false,
            wasted_touches: 0,
        }
    }
}

const CHANNEL: [u8; 4] = [1, 2, 3, 4];

impl Virtual {
    fn take(&mut self, report: &[u8; REPORT]) {
        match report[4] {
            INIT => {
                assert_eq!(report[..7], [0xff, 0xff, 0xff, 0xff, INIT, 0, 8]);
                if self.refuses_channels > 0 {
                    self.refuses_channels -= 1;
                    return self.answer_on(EVERYONE, ERROR, &[CHANNEL_BUSY]);
                }
                let abilities = if self.speaks_ctap2 { SPEAKS_CTAP2 } else { 0 };
                let mut answer = report[7..15].to_vec();
                // Somebody else gets a channel at the same moment.
                self.answer_on(EVERYONE, INIT, &[[9; 8].as_slice(), &[0; 9]].concat());
                answer.extend(CHANNEL);
                answer.extend([2, 5, 4, 3, abilities]);
                self.answer_on(EVERYONE, INIT, &answer);
            }
            CANCEL => {
                assert_eq!(report[..4], CHANNEL);
                (self.canceled, self.blinking) = (true, false);
            }
            CBOR => {
                assert_eq!(report[..4], CHANNEL);
                self.expected = usize::from(u16::from_be_bytes([report[5], report[6]]));
                self.request = report[7..].to_vec();
            }
            _ => self.request.extend(&report[5..]),
        }
        if self.expected > 0 && self.request.len() >= self.expected {
            self.request.truncate(self.expected);
            self.expected = 0;
            if self.turns_away > 0 {
                self.turns_away -= 1;
                return self.answer_on(CHANNEL, ERROR, &[CHANNEL_BUSY]);
            }
            let request = std::mem::take(&mut self.request);
            let parameters = match &request[1..] {
                [] => Value::Null,
                body => ciborium::from_reader(body).unwrap(),
            };
            match self.obey(request[0], &parameters) {
                Ok(answer) => {
                    let mut message = vec![0];
                    ciborium::into_writer(&answer, &mut message).unwrap();
                    // Another program's answer comes in between.
                    self.answer_on([8; 4], CBOR, &[0x7f]);
                    self.answer_on(CHANNEL, KEEPALIVE, &[1]);
                    self.answer_on(CHANNEL, CBOR, &message);
                }
                Err(None) => self.blinking = true,
                Err(Some(status)) => self.answer_on(CHANNEL, CBOR, &[status]),
            }
        }
    }

    /// It is gone once it was asked for a signature.
    fn pulled_out_now(&self) -> bool {
        self.pulled_out && self.asked_to_sign
    }

    fn answer_on(&mut self, channel: [u8; 4], command: u8, message: &[u8]) {
        let mut head = channel.to_vec();
        head.push(command);
        head.extend((message.len() as u16).to_be_bytes());
        let (first, rest) = message.split_at(message.len().min(57));
        head.extend(first);
        let rest = rest.chunks(59).enumerate().map(|(number, part)| {
            let mut report = channel.to_vec();
            report.push(number as u8);
            report.extend(part);
            report
        });
        for mut report in std::iter::once(head).chain(rest) {
            report.resize(REPORT, 0);
            self.answers.push_back(report.try_into().unwrap());
        }
    }

    /// `Err(None)` means that it waits for a touch.
    fn obey(&mut self, command: u8, request: &Value) -> Result<Value, Option<u8>> {
        let number = |key| get(request, key).and_then(Value::as_integer).map(i128::from);
        match command {
            GET_INFO => {
                let options = self.options.iter().map(|(name, on)| (text(name), Value::from(*on)));
                let protocols = Value::Array(vec![self.protocol.number()]);
                let extensions = if self.can_protect { vec![text("credProtect")] } else { vec![] };
                let extensions = Value::Array(extensions);
                let options = Value::Map(options.collect());
                let mut about = vec![(2, extensions), (4, options), (6, protocols)];
                about.extend(self.longest_handle.map(|length| (8, Value::from(length))));
                Ok(map(about))
            }
            CLIENT_PIN => {
                assert_eq!(get(request, 1), Some(&self.protocol.number()));
                match number(2) {
                    Some(1) => Ok(map(vec![(3, Value::from(self.tries))])),
                    Some(2) => Ok(map(vec![(1, to_cose(&self.secret.public_key()))])),
                    Some(5) => {
                        let theirs = from_cose(get(request, 3).unwrap()).unwrap();
                        let shared = self.protocol.agree(&self.secret, &theirs);
                        let hash = shared.decrypt(&bytes(request, 6).unwrap()).unwrap();
                        if self.tries == 0 {
                            return Err(Some(0x32));
                        }
                        if hash[..] != Sha256::digest(PIN)[..16] {
                            self.tries -= 1;
                            return Err(Some(PIN_INVALID));
                        }
                        self.tries = 8;
                        Ok(map(vec![(2, Value::Bytes(shared.encrypt(&TOKEN).unwrap()))]))
                    }
                    other => panic!("{other:?}"),
                }
            }
            GET_ASSERTION => {
                self.asked_to_sign = true;
                self.assert(request)
            }
            MAKE_CREDENTIAL => self.make(request),
            other => panic!("{other}"),
        }
    }

    fn assert(&mut self, request: &Value) -> Result<Value, Option<u8>> {
        let for_ssh = get(request, 1) == Some(&text(APPLICATION));
        let hash = bytes(request, 2).unwrap();
        let wanted = get(request, 3).and_then(Value::as_array).unwrap()[0].as_map().unwrap();
        assert_eq!(wanted[1], (text("type"), text("public-key")));
        let length = wanted[0].1.as_bytes().unwrap().len() as u32;
        assert!(self.longest_handle.is_none_or(|longest| length <= longest));
        let options = get(request, 5).and_then(Value::as_map);
        let option = |name: &str| {
            let mut options = options.into_iter().flatten();
            options.find(|(key, _)| *key == text(name)).and_then(|(_, value)| value.as_bool())
        };
        let mut flags = 0;
        if let Some(proof) = get(request, 6) {
            assert_eq!(get(request, 7), Some(&self.protocol.number()));
            if *proof != Value::Bytes(self.protocol.authenticate(&TOKEN, &hash)) {
                return Err(Some(0x33));
            }
            flags |= 4;
        } else if option("uv") == Some(true) {
            assert!(self.options.contains(&("uv", true)));
            if self.misreads_finger {
                return Err(Some(0x3c));
            }
            flags |= 4;
        } else if self.options.contains(&("alwaysUv", true)) {
            return Err(Some(0x36));
        }
        let hides = self.protects_key && flags & 4 == 0;
        if !for_ssh || hides || wanted[0] != (text("id"), Value::Bytes(self.handle.clone())) {
            self.wasted_touches += u32::from(option("up") != Some(false));
            return Err(Some(NO_CREDENTIALS));
        }
        if option("up") != Some(false) {
            flags |= 1;
            if !self.touched {
                return Err(None);
            }
        }
        let mut data = Sha256::digest(APPLICATION).to_vec();
        data.extend([flags, 0, 0, 1, 2]);
        let signature: Signature = self.key.sign(&[&data[..], &hash].concat());
        let key = Value::Map(wanted.clone());
        let signature = Value::Bytes(signature.to_der().as_bytes().to_vec());
        Ok(map(vec![(1, key), (2, Value::Bytes(data)), (3, signature)]))
    }
}

impl Virtual {
    /// Makes a key, which is always the same one.
    fn make(&mut self, request: &Value) -> Result<Value, Option<u8>> {
        let hash = bytes(request, 1).unwrap();
        let application = get(request, 2).unwrap().as_map().unwrap()[0].1.as_text().unwrap();
        if let Some(proof) = get(request, 8) {
            assert_eq!(get(request, 9), Some(&self.protocol.number()));
            assert_eq!(*proof, Value::Bytes(self.protocol.authenticate(&TOKEN, &hash)));
        } else {
            assert_eq!(get(request, 7), Some(&option("uv", true)));
            assert!(self.options.contains(&("uv", true)));
        }
        if !self.touched {
            return Err(None);
        }
        let mut data = Sha256::digest(application).to_vec();
        data.extend([0x45, 0, 0, 1, 2]);
        data.extend([1; 16]);
        data.extend((self.handle.len() as u16).to_be_bytes());
        data.extend(&self.handle);
        data.push(0xa0);
        Ok(map(vec![(1, text("none")), (2, Value::Bytes(data)), (3, Value::Map(Vec::new()))]))
    }
}

/// The cable to a [`Virtual`] key, which the test keeps an eye on.
#[derive(Clone)]
struct Cable(Arc<Mutex<Virtual>>);

impl Cable {
    fn to(key: Virtual) -> Self {
        Self(Arc::new(Mutex::new(key)))
    }
}

impl Reports for Cable {
    fn send(&mut self, report: &[u8; REPORT]) -> io::Result<()> {
        self.0.lock().unwrap().take(report);
        Ok(())
    }

    async fn receive(&mut self) -> io::Result<[u8; REPORT]> {
        for _ in 0..300 {
            if self.0.lock().unwrap().pulled_out_now() {
                return Err(io::Error::from_raw_os_error(5));
            }
            if let Some(report) = self.0.lock().unwrap().answers.pop_front() {
                return Ok(report);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
            let mut key = self.0.lock().unwrap();
            if key.blinking {
                key.answer_on(CHANNEL, KEEPALIVE, &[2]);
            }
        }
        std::future::pending().await
    }
}

fn challenge(verify: bool) -> Challenge {
    Challenge {
        application: APPLICATION.to_owned(),
        handles: vec![vec![5; 200]],
        message: b"what the server wants signed".to_vec(),
        verify,
    }
}

async fn ask(
    keys: impl IntoIterator<Item = &Cable>,
    challenge: &Challenge,
    pin: Option<&str>,
) -> Result<Assertion, SecurityKeyError> {
    let pin = pin.map(|pin| Secret::new(pin.to_owned()));
    sign(keys.into_iter().cloned().map(Ok).collect(), challenge, pin.as_ref()).await
}

fn assert_signed(assertion: &Assertion, challenge: &Challenge, flags: u8) {
    assert_eq!(assertion.data.flags_and_counter(), [flags, 0, 0, 1, 2]);
    let mut signed = Sha256::digest(APPLICATION).to_vec();
    signed.extend(assertion.data.flags_and_counter());
    signed.extend(Sha256::digest(&challenge.message));
    let signature = Signature::from_der(&assertion.signature).unwrap();
    Virtual::default().key.verifying_key().verify(&signed, &signature).unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_touch_signs_the_challenge() {
    let key = Cable::to(Virtual::default());
    let assertion = ask([&key], &challenge(false), None).await.unwrap();
    assert_signed(&assertion, &challenge(false), 1);
    assert!(!key.0.lock().unwrap().canceled);
}

#[tokio::test(start_paused = true)]
async fn the_pin_is_asked_for_only_when_it_is_needed() {
    for protocol in [PinProtocol::One, PinProtocol::Two] {
        let key = Cable::to(Virtual { protocol, ..Default::default() });
        let challenge = challenge(true);
        let ask = |pin| ask([&key], &challenge, pin);
        assert_eq!(ask(None).await, Err(SecurityKeyError::PinNeeded));
        assert_eq!(ask(Some("wrong")).await, Err(SecurityKeyError::WrongPin(7)));
        assert_eq!(ask(Some("")).await, Err(SecurityKeyError::WrongPin(6)));
        assert_signed(&ask(Some(PIN)).await.unwrap(), &challenge, 5);

        key.0.lock().unwrap().tries = 0;
        let Err(SecurityKeyError::Failed(reason)) = ask(Some(PIN)).await else { panic!() };
        assert!(reason.contains("has to be reset"), "{reason}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_key_may_want_a_pin_or_a_finger_of_its_own_accord() {
    let options = vec![("clientPin", true), ("alwaysUv", true)];
    let key = Cable::to(Virtual { options, ..Default::default() });
    let asked = ask([&key], &challenge(false), None).await;
    assert_eq!(asked, Err(SecurityKeyError::PinNeeded));
    assert_signed(&ask([&key], &challenge(false), Some(PIN)).await.unwrap(), &challenge(false), 5);

    // Nobody types a PIN where a finger will do.
    for options in [vec![("uv", true)], vec![("clientPin", true), ("uv", true)]] {
        let key = Cable::to(Virtual { options, ..Default::default() });
        assert_signed(&ask([&key], &challenge(true), None).await.unwrap(), &challenge(true), 5);
    }
}

#[tokio::test(start_paused = true)]
async fn the_right_key_is_found_among_several() {
    let other = || Cable::to(Virtual { handle: vec![6; 64], ..Default::default() });
    let right = Cable::to(Virtual::default());
    let assertion = ask([&other(), &right, &other()], &challenge(false), None).await.unwrap();
    assert_signed(&assertion, &challenge(false), 1);
    let asked = ask([&other(), &other()], &challenge(false), None).await;
    assert_eq!(asked, Err(SecurityKeyError::WrongKey));
    let asked = ask([&other()], &challenge(false), None).await;
    assert_eq!(asked, Err(SecurityKeyError::WrongKey));
    assert_eq!(ask([], &challenge(false), None).await, Err(SecurityKeyError::NotFound));

    // One that wants a PIN for everything may have it as well.
    let options = vec![("clientPin", true), ("alwaysUv", true)];
    let right = Cable::to(Virtual { options, ..Default::default() });
    let asked = ask([&other(), &right], &challenge(false), None).await;
    assert_eq!(asked, Err(SecurityKeyError::PinNeeded));
    let asked = ask([&other(), &right], &challenge(false), Some(PIN)).await;
    assert_signed(&asked.unwrap(), &challenge(false), 5);
}

#[tokio::test(start_paused = true)]
async fn a_key_that_works_for_someone_else_does_not_hold_up_the_right_one() {
    let busy = |turns_away| Virtual { handle: vec![6; 64], turns_away, ..Default::default() };
    let (busy, right) = (Cable::to(busy(250)), Cable::to(Virtual::default()));
    let started = tokio::time::Instant::now();
    let assertion = ask([&busy, &right], &challenge(false), None).await.unwrap();
    assert_signed(&assertion, &challenge(false), 1);
    assert!(started.elapsed() < Duration::from_secs(1));
    // It is waited for where only it can have the key.
    let other = Cable::to(Virtual { handle: vec![6; 64], ..Default::default() });
    let right = Cable::to(Virtual { turns_away: 40, ..Default::default() });
    let assertion = ask([&other, &right], &challenge(false), None).await.unwrap();
    assert_signed(&assertion, &challenge(false), 1);
}

#[tokio::test(start_paused = true)]
async fn a_key_that_is_pulled_out_while_it_is_asked_is_the_problem() {
    let other = Cable::to(Virtual { handle: vec![6; 64], ..Default::default() });
    let right = Cable::to(Virtual { pulled_out: true, ..Default::default() });
    let asked = ask([&right, &other], &challenge(false), None).await;
    assert_eq!(asked, Err(SecurityKeyError::Failed("it was unplugged".to_owned())));
}

#[tokio::test(start_paused = true)]
async fn one_of_several_handles_is_enough() {
    let of_others = [vec![6; 300], vec![7; 64]];
    let challenge = Challenge {
        handles: of_others.iter().cloned().chain([vec![5; 200]]).collect(),
        ..challenge(true)
    };
    let longest_handle = Some(200);
    let right =
        |protects_key| Cable::to(Virtual { longest_handle, protects_key, ..Default::default() });
    let other = Cable::to(Virtual { handle: vec![8; 64], ..Default::default() });
    for keys in [vec![right(false)], vec![other.clone(), right(false)], vec![right(true)]] {
        let answer = ask(&keys, &challenge, Some(PIN)).await.unwrap();
        assert_eq!(answer.handle, [5; 200]);
        assert_signed(&answer, &challenge, 5);
    }
    assert_eq!(ask([&other], &challenge, Some(PIN)).await, Err(SecurityKeyError::WrongKey));
}

/// Two keys, of which the second is on [`Virtual`].
fn either() -> Challenge {
    Challenge { handles: vec![vec![6; 64], vec![5; 200]], ..challenge(true) }
}

#[tokio::test(start_paused = true)]
async fn nobody_touches_a_device_for_a_key_that_it_does_not_have() {
    for protects_key in [false, true] {
        let right = Cable::to(Virtual { protects_key, ..Default::default() });
        assert_signed(&ask([&right], &either(), Some(PIN)).await.unwrap(), &either(), 5);
        let wrong = Virtual { protects_key, handle: vec![8; 64], ..Default::default() };
        let wrong = Cable::to(wrong);
        let asked = ask([&wrong], &either(), Some(PIN)).await;
        assert_eq!(asked, Err(SecurityKeyError::WrongKey));
        for key in [right, wrong] {
            assert_eq!(key.0.lock().unwrap().wasted_touches, 0, "{protects_key}");
        }
    }
    // It finds out what to ask for while nobody is there.
    let key = Cable::to(Virtual { touched: false, ..Default::default() });
    let asked = timeout(Duration::from_secs(5), ask([&key], &either(), None)).await;
    assert_eq!(asked.unwrap(), Err(SecurityKeyError::PinNeeded));
}

#[tokio::test(start_paused = true)]
async fn a_handle_that_is_too_long_is_from_another_device() {
    let longest_handle = Some(64);
    let key = Cable::to(Virtual { handle: vec![6; 64], longest_handle, ..Default::default() });
    for pin in [None, Some(PIN)] {
        assert_eq!(ask([&key], &challenge(true), pin).await, Err(SecurityKeyError::WrongKey));
    }
    let new = NewKey { known: vec![vec![5; 200]], ..new_key() };
    let pin = Secret::new(PIN.to_owned());
    create(vec![Ok(key)], &new, Some(&pin)).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn several_keys_need_no_more_than_one_does() {
    // A device that says which keys it has needs no PIN for those of others.
    let handle = vec![8; 64];
    let other = Cable::to(Virtual { handle, can_protect: false, ..Default::default() });
    assert_eq!(ask([&other], &either(), None).await, Err(SecurityKeyError::WrongKey));

    let options = vec![("uv", true)];
    let finger = Cable::to(Virtual { options, protects_key: true, ..Default::default() });
    assert_signed(&ask([&finger], &either(), None).await.unwrap(), &either(), 5);

    let options = vec![("clientPin", true), ("alwaysUv", true)];
    let strict = Cable::to(Virtual { options, can_protect: false, ..Default::default() });
    let options = vec![("clientPin", true), ("uv", true)];
    let finger = Cable::to(Virtual { options, misreads_finger: true, ..Default::default() });
    for key in [strict, finger] {
        assert_eq!(ask([&key], &either(), None).await, Err(SecurityKeyError::PinNeeded));
        assert_signed(&ask([&key], &either(), Some(PIN)).await.unwrap(), &either(), 5);
    }
}

fn new_key() -> NewKey {
    NewKey {
        application: "synthetic.example".to_owned(),
        name: "Synthetic".to_owned(),
        account: vec![4; 32],
        message: b"what a website would send".to_vec(),
        known: vec![vec![6; 64]],
    }
}

#[tokio::test(start_paused = true)]
async fn a_key_is_made_for_someone_the_device_knows() {
    let make = |keys: Vec<Virtual>, key: NewKey, pin: Option<&'static str>| async move {
        let pin = pin.map(|pin| Secret::new(pin.to_owned()));
        let keys = keys.into_iter().map(|key| Ok(Cable::to(key))).collect();
        create(keys, &key, pin.as_ref()).await
    };
    let device = Virtual::default;
    let finger = || Virtual { options: vec![("uv", true)], ..device() };
    let no_pin = || Virtual { options: vec![("clientPin", false)], ..device() };

    let asked = make(vec![device()], new_key(), None).await;
    assert_eq!(asked, Err(SecurityKeyError::PinNeeded));
    let asked = make(vec![device()], new_key(), Some("wrong")).await;
    assert_eq!(asked, Err(SecurityKeyError::WrongPin(7)));
    for (device, pin) in [(device(), Some(PIN)), (finger(), None)] {
        let made = make(vec![device], new_key(), pin).await.unwrap();
        assert_eq!(made.application_hash(), &Sha256::digest("synthetic.example")[..]);
        assert_eq!(made.new_key(), Some((&[5; 200][..], &[0xa0][..])));
    }
    let known = NewKey { known: vec![vec![6; 64], vec![5; 200]], ..new_key() };
    let ssh = NewKey { application: APPLICATION.to_owned(), ..known };
    assert_eq!(make(vec![device()], ssh, None).await, Err(SecurityKeyError::AlreadyAdded));

    let reason = make(vec![no_pin()], new_key(), None).await.unwrap_err().to_string();
    assert!(reason.contains("no PIN yet"), "{reason}");
    let reason = make(vec![device(), device()], new_key(), None).await.unwrap_err().to_string();
    assert!(reason.contains("Leave only the one to add"), "{reason}");
    assert_eq!(make(vec![], new_key(), None).await, Err(SecurityKeyError::NotFound));
}

#[tokio::test(start_paused = true)]
async fn an_old_or_silent_key_is_an_error() {
    let old = Cable::to(Virtual { speaks_ctap2: false, ..Default::default() });
    let Err(SecurityKeyError::Failed(reason)) = ask([&old], &challenge(false), None).await else {
        panic!()
    };
    assert!(reason.contains("FIDO2"), "{reason}");

    struct Silent;
    impl Reports for Silent {
        fn send(&mut self, _: &[u8; REPORT]) -> io::Result<()> {
            Ok(())
        }
        async fn receive(&mut self) -> io::Result<[u8; REPORT]> {
            std::future::pending().await
        }
    }
    let answer = sign(vec![Ok(Silent)], &challenge(false), None).await;
    assert_eq!(answer, Err(SecurityKeyError::Failed("it does not answer".to_owned())));

    // What is wrong with one is worth more than that the others do not have it.
    let other = Cable::to(Virtual { handle: vec![6; 64], ..Default::default() });
    let answer = ask([&other, &old], &challenge(false), None).await;
    assert_eq!(answer, Err(SecurityKeyError::Failed(reason)));
    let denied = SecurityKeyError::Failed("no access".to_owned());
    let answer = sign(vec![Err(denied.clone()), Ok(other)], &challenge(false), None).await;
    assert_eq!(answer, Err(denied.clone()));
    let right = Cable::to(Virtual::default());
    let answer = sign(vec![Err(denied), Ok(right)], &challenge(false), None).await;
    assert_signed(&answer.unwrap(), &challenge(false), 1);
}

#[tokio::test(start_paused = true)]
async fn a_key_that_keeps_quiet_without_a_pin_is_found_among_several() {
    let right = Cable::to(Virtual { protects_key: true, ..Default::default() });
    let challenge = challenge(true);
    // This one has no PIN, so it cannot hold such a key.
    let options = vec![("clientPin", false)];
    let other = Cable::to(Virtual { handle: vec![6; 64], options, ..Default::default() });
    for keys in [vec![&right], vec![&other, &right]] {
        let asked = ask(keys.clone(), &challenge, None).await;
        assert_eq!(asked, Err(SecurityKeyError::PinNeeded));
        assert_signed(&ask(keys, &challenge, Some(PIN)).await.unwrap(), &challenge, 5);
    }
    // This one has a PIN, but is too old to keep quiet about a key.
    let other = Virtual { handle: vec![6; 64], can_protect: false, ..Default::default() };
    let asked = ask([&Cable::to(other), &right], &challenge, Some(PIN)).await;
    assert_signed(&asked.unwrap(), &challenge, 5);
    // And this one knows its owner without a PIN.
    let options = vec![("uv", true)];
    let finger = Cable::to(Virtual { protects_key: true, options, ..Default::default() });
    let options = Vec::new();
    let other = Cable::to(Virtual { handle: vec![6; 64], options, ..Default::default() });
    assert_signed(&ask([&other, &finger], &challenge, None).await.unwrap(), &challenge, 5);
    // Trying the PIN on each would use up tries of the wrong one.
    let other = Cable::to(Virtual { handle: vec![6; 64], ..Default::default() });
    let Err(SecurityKeyError::Failed(reason)) = ask([&other, &right], &challenge, None).await
    else {
        panic!()
    };
    assert!(reason.contains("Leave only the right one"), "{reason}");
}

#[tokio::test(start_paused = true)]
async fn a_pin_is_used_whenever_someone_gave_one_and_never_asked_for_in_vain() {
    let options = || vec![("clientPin", true)];
    let key = Cable::to(Virtual { options: options(), ..Default::default() });
    assert_signed(&ask([&key], &challenge(false), Some(PIN)).await.unwrap(), &challenge(false), 5);

    let key = Cable::to(Virtual { options: vec![("clientPin", false)], ..Default::default() });
    assert_eq!(ask([&key], &challenge(true), None).await, Err(SecurityKeyError::WrongKey));
    let options = vec![("clientPin", false), ("alwaysUv", true)];
    let key = Cable::to(Virtual { options, ..Default::default() });
    let Err(SecurityKeyError::Failed(reason)) = ask([&key], &challenge(false), None).await else {
        panic!()
    };
    assert!(reason.contains("no PIN yet"), "{reason}");
}

#[tokio::test(start_paused = true)]
async fn a_busy_key_is_asked_again_until_it_is_free() {
    for (turns_away, refuses_channels) in [(40, 0), (0, 40)] {
        let key = Cable::to(Virtual { turns_away, refuses_channels, ..Default::default() });
        let started = tokio::time::Instant::now();
        assert_signed(&ask([&key], &challenge(false), None).await.unwrap(), &challenge(false), 1);
        assert!(started.elapsed() >= 40 * BUSY_PAUSE);
    }
}

#[tokio::test(start_paused = true)]
async fn an_answer_that_is_too_long_is_not_read() {
    let key = Cable::to(Virtual::default());
    let mut device = Device { reports: key.clone(), channel: CHANNEL, busy: false };
    key.0.lock().unwrap().answer_on(CHANNEL, CBOR, &vec![0; LONGEST]);
    assert_eq!(device.receive(CBOR).await.unwrap().len(), LONGEST);
    key.0.lock().unwrap().answer_on(CHANNEL, CBOR, &vec![0; 0xffff]);
    assert!(matches!(device.receive(CBOR).await, Err(Failure::Broken(_))));
}

#[test]
fn an_unplugged_key_is_not_a_mystery() {
    let words = |code| SecurityKeyError::from(Failure::from(io::Error::from_raw_os_error(code)));
    assert!(words(5).to_string().contains("was unplugged"));
    assert!(words(19).to_string().contains("was unplugged"));
}

#[tokio::test(start_paused = true)]
async fn giving_up_stops_the_blinking() {
    let key = Cable::to(Virtual { touched: false, ..Default::default() });
    let challenge = challenge(false);
    let waiting = ask([&key], &challenge, None);
    // Much longer than a device may stay silent.
    assert!(timeout(Duration::from_secs(20), waiting).await.is_err());
    let key = key.0.lock().unwrap();
    assert!(key.canceled && !key.blinking);
}

#[test]
fn failures_have_words_of_their_own() {
    let words = |status| SecurityKeyError::from(Failure::Refused(status));
    assert_eq!(words(0x2f), SecurityKeyError::TimedOut);
    assert_eq!(words(0x3a), SecurityKeyError::TimedOut);
    assert_eq!(words(0x2d), SecurityKeyError::Canceled);
    assert_eq!(words(0x3f), SecurityKeyError::PinNeeded, "a finger it does not know");
    assert!(words(0x35).to_string().contains("no PIN yet"));
    assert!(words(0x7f).to_string().contains("0x7f"));
}

#[test]
fn only_security_keys_are_opened() {
    let yubikey = [
        0x06, 0xd0, 0xf1, 0x09, 0x01, 0xa1, 0x01, 0x09, 0x20, 0x15, 0x00, 0x26, 0xff, 0x00, 0x75,
        0x08, 0x95, 0x40, 0x81, 0x02, 0xc0,
    ];
    let keyboard = [0x05, 0x01, 0x09, 0x06, 0xa1, 0x01, 0x05, 0x07, 0x19, 0xe0, 0x29, 0xe7, 0xc0];
    assert!(is_security_key(&yubikey));
    assert!(!is_security_key(&keyboard));
    assert!(!is_security_key(&yubikey[..4]));
    assert!(!is_security_key(&[]));
}

/// Made with python-fido2 2.3.0, so this and [`Virtual`] cannot agree on the same
/// mistake. The private keys are 32 bytes of 1 for this side and of 2 for the
/// device.
#[test]
fn it_agrees_with_another_implementation() {
    let ours = SecretKey::from_slice(&[1; 32]).unwrap();
    let theirs = SecretKey::from_slice(&[2; 32]).unwrap().public_key();
    let hash = &Sha256::digest(PIN)[..16];

    let one = PinProtocol::One.agree(&ours, &theirs);
    assert_eq!(hex(&one.encrypt(hash).unwrap()), "765e388a21d4c157427e0cce21c76513");
    let token = "3951acfa018b1470c066795d91768420d6924c4b92cdbb67be19344c3ca9908c";
    assert_eq!(one.decrypt(&unhex(token)).unwrap()[..], TOKEN);
    let proof = PinProtocol::One.authenticate(&TOKEN, &[9; 32]);
    assert_eq!(hex(&proof), "650c9bcf997fbfe17284d4977c89545d");

    let two = PinProtocol::Two.agree(&ours, &theirs);
    let sent = "000102030405060708090a0b0c0d0e0f3b9439c9ffa320adaa6c2f8708690029";
    assert_eq!(two.decrypt(&unhex(sent)).unwrap()[..], *hash);
    let token = "000102030405060708090a0b0c0d0e0f\
                 68ac526a55044fcf53f3fd209ea66a8755e34de4ebec64c76a810c538332647b";
    assert_eq!(two.decrypt(&unhex(token)).unwrap()[..], TOKEN);
    let proof = PinProtocol::Two.authenticate(&TOKEN, &[9; 32]);
    let expected = "650c9bcf997fbfe17284d4977c89545d13be53ef46f67b7385061cbe993cbe84";
    assert_eq!(hex(&proof), expected);

    let written = |value: &Value| {
        let mut bytes = Vec::new();
        ciborium::into_writer(value, &mut bytes).unwrap();
        hex(&bytes)
    };
    let key = "a5010203381820012158206ff03b949241ce1dadd43519e6960e0a85b41a69a05c328103aa2bce1594\
               ca162258203c4f753a55bf01dc53f6c0b0c7eee78b40c6ff7d25a96e2282b989cef71c144a";
    assert_eq!(written(&to_cose(&ours.public_key())), key);
    let mut request = assertion_request(APPLICATION, &[5; 4], &[9; 32]);
    request.push((ASSERTION_OPTIONS, option("up", false)));
    let expected = "a401647373683a02582009090909090909090909090909090909090909090909090909090909\
                    0909090903\
                    81a2626964440505050564747970656a7075626c69632d6b657905a1627570f4";
    assert_eq!(written(&map(request)), expected);
    let key = NewKey {
        application: "runedesk.app".to_owned(),
        name: "RuneDesk vault".to_owned(),
        account: vec![4; 4],
        message: Vec::new(),
        known: Vec::new(),
    };
    let mut request = creation_request(&key, &[9; 32]);
    request.extend(Proof::Finger.parameters(CREATION_OPTIONS));
    let expected = "\
        a5015820090909090909090909090909090909090909090909090909090909090909090902a26269\
        646c72756e656465736b2e617070646e616d656e52756e654465736b207661756c7403a362696444\
        04040404646e616d656e52756e654465736b207661756c746b646973706c61794e616d656e52756e\
        654465736b207661756c740481a263616c672664747970656a7075626c69632d6b657907a1627576\
        f5";
    assert_eq!(written(&map(request)), expected);
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex(text: &str) -> Vec<u8> {
    let digits = |at| u8::from_str_radix(&text[at..at + 2], 16).unwrap();
    (0..text.len()).step_by(2).map(digits).collect()
}
