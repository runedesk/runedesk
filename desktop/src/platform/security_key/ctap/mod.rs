//! The part of FIDO's CTAP2 protocol that has a security key make a key or sign.
//! Windows does this by itself.

use std::io;
use std::time::Duration;

use cbc::cipher::block_padding::NoPadding;
use cbc::cipher::{BlockModeDecrypt, BlockModeEncrypt, KeyIvInit};
use ciborium::Value;
use futures_util::StreamExt;
use futures_util::stream::FuturesUnordered;
use hmac::{Hmac, KeyInit, Mac};
use p256::elliptic_curve::Generate;
use p256::{PublicKey, SecretKey};
use sha2::{Digest, Sha256};
use tokio::time::{sleep, timeout};
use zeroize::Zeroizing;

use super::{Assertion, AuthenticatorData, Challenge, NewKey, SecurityKeyError};
use crate::vault::Secret;

#[cfg(test)]
mod tests;

pub const REPORT: usize = 64;

/// A device that takes and gives reports of 64 bytes.
pub trait Reports: Send {
    fn send(&mut self, report: &[u8; REPORT]) -> io::Result<()>;
    fn receive(&mut self) -> impl Future<Output = io::Result<[u8; REPORT]>> + Send;
}

/// Everything about a request that a device can refuse.
#[derive(Debug)]
enum Failure {
    /// A status code of the protocol.
    Refused(u8),
    /// It works for another program, or for another tab of this one.
    Busy,
    /// The device, or what it said, made no sense.
    Broken(String),
}

const NO_CREDENTIALS: u8 = 0x2e;
const PIN_INVALID: u8 = 0x31;
const PIN_NOT_SET: u8 = 0x35;
const PIN_REQUIRED: u8 = 0x36;

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        // What Linux says about a device that is no longer there.
        const EIO: i32 = 5;
        const ENODEV: i32 = 19;
        let gone = error.kind() == io::ErrorKind::UnexpectedEof
            || matches!(error.raw_os_error(), Some(EIO | ENODEV));
        Self::Broken(if gone { "it was unplugged".to_owned() } else { error.to_string() })
    }
}

impl From<Failure> for SecurityKeyError {
    fn from(failure: Failure) -> Self {
        let reason = match failure {
            Failure::Refused(NO_CREDENTIALS) => return Self::WrongKey,
            Failure::Refused(0x27 | 0x2d) => return Self::Canceled,
            Failure::Refused(0x2f | 0x3a) => return Self::TimedOut,
            // It wants a PIN, or did not recognize the finger.
            Failure::Refused(PIN_REQUIRED | 0x3c | 0x3f) => return Self::PinNeeded,
            Failure::Refused(0x32) => {
                "it locked itself after too many wrong PINs and has to be reset".to_owned()
            }
            Failure::Refused(0x34) => {
                "there were too many wrong PINs. Unplug it and plug it in again".to_owned()
            }
            Failure::Refused(PIN_NOT_SET) => "it has no PIN yet. Set one first".to_owned(),
            Failure::Refused(status) => format!("it refused with code {status:#04x}"),
            Failure::Busy => "another program is using it".to_owned(),
            Failure::Broken(reason) => reason,
        };
        Self::Failed(reason)
    }
}

/// Whether a HID report descriptor belongs to a FIDO security key.
pub fn is_security_key(mut descriptor: &[u8]) -> bool {
    const FIDO: u32 = 0xf1d0;
    const AUTHENTICATOR: u32 = 1;
    let mut page = 0;
    while let [head, tail @ ..] = descriptor {
        let size = [0, 1, 2, 4][usize::from(head & 3)];
        let Some((data, rest)) = tail.split_at_checked(size) else { return false };
        let value = data.iter().rev().fold(0, |value, byte| value << 8 | u32::from(*byte));
        match head & 0xfc {
            0x04 => page = value,
            0x08 if page == FIDO && value == AUTHENTICATOR => return true,
            _ => {}
        }
        descriptor = rest;
    }
    false
}

/// Has a security key with one of these keys sign the challenge, and waits for a
/// touch. `plugged_in` says for some why they cannot be used.
pub async fn sign<R: Reports>(
    plugged_in: Vec<Result<R, SecurityKeyError>>,
    challenge: &Challenge,
    pin: Option<&Secret>,
) -> Result<Assertion, SecurityKeyError> {
    let (mut device, features, handles) = find(plugged_in, challenge).await?;
    let hash = Sha256::digest(&challenge.message);
    let mut proof = None;
    // Some want a PIN without saying so before.
    if challenge.verify || features.always_verifies || pin.is_some() {
        proof = device.proof(&features, pin, &hash).await?;
        if proof.is_none() {
            // Such a key can only be made on a device that knows its owner.
            let missing = SecurityKeyError::from(Failure::Refused(PIN_NOT_SET));
            return Err(if challenge.verify { SecurityKeyError::WrongKey } else { missing });
        }
    }
    // Knowing who asks, it says without a touch whether it has a key. Otherwise
    // it would want one for each that it does not have. A finger is no better.
    let ask_first = handles.len() > 1 && matches!(proof, Some(Proof::Pin(..)));
    let proof = proof.map(|it| it.parameters(ASSERTION_OPTIONS)).unwrap_or_default();
    for handle in handles {
        let mut request = assertion_request(&challenge.application, handle, &hash);
        if ask_first {
            let mut question = request.clone();
            question.push((ASSERTION_OPTIONS, option("up", false)));
            question.extend(proof.iter().cloned());
            match device.request(GET_ASSERTION, question).await {
                Ok(_) => {}
                Err(Failure::Refused(NO_CREDENTIALS)) => continue,
                Err(problem) => return Err(problem.into()),
            }
        }
        request.extend(proof.iter().cloned());
        match device.request(GET_ASSERTION, request).await {
            Ok(answer) => {
                let data = AuthenticatorData::new(bytes(&answer, 2)?)?;
                let signature = bytes(&answer, 3)?;
                return Ok(Assertion { handle: handle.to_vec(), data, signature });
            }
            Err(Failure::Refused(NO_CREDENTIALS)) => {}
            Err(problem) => return Err(problem.into()),
        }
    }
    Err(SecurityKeyError::WrongKey)
}

/// Has the only security key make a key, and waits for a touch.
pub async fn create<R: Reports>(
    plugged_in: Vec<Result<R, SecurityKeyError>>,
    key: &NewKey,
    pin: Option<&Secret>,
) -> Result<AuthenticatorData, SecurityKeyError> {
    if plugged_in.len() > 1 {
        let reason = "several are plugged in. Leave only the one to add plugged in";
        return Err(SecurityKeyError::Failed(reason.to_owned()));
    }
    let reports = plugged_in.into_iter().next().ok_or(SecurityKeyError::NotFound)??;
    let (mut device, features) = Device::open(reports).await?;
    for handle in features.fitting(&key.known) {
        let request = silent_request(&key.application, handle);
        if device.request(GET_ASSERTION, request).await.is_ok() {
            return Err(SecurityKeyError::AlreadyAdded);
        }
    }
    let hash = Sha256::digest(&key.message);
    let proof = device.proof(&features, pin, &hash).await?;
    let proof = proof.ok_or(Failure::Refused(PIN_NOT_SET))?;
    let mut request = creation_request(key, &hash);
    request.extend(proof.parameters(CREATION_OPTIONS));
    let answer = device.request(MAKE_CREDENTIAL, request).await?;
    AuthenticatorData::new(bytes(&answer, 2)?)
}

/// A device, and which of the keys to try on it.
type Candidate<'a, R> = (Device<R>, Features, Vec<&'a [u8]>);

/// What a device says about the keys before anyone touches it.
enum Search<'a, R: Reports> {
    Found(Candidate<'a, R>),
    /// It only talks about its keys to someone it knows.
    Silent(Candidate<'a, R>),
    Missing,
}

/// The only device, or the one that has one of the keys.
async fn find<R: Reports>(
    mut plugged_in: Vec<Result<R, SecurityKeyError>>,
    challenge: &Challenge,
) -> Result<Candidate<'_, R>, SecurityKeyError> {
    if plugged_in.is_empty() {
        return Err(SecurityKeyError::NotFound);
    }
    if let ([_], [_]) = (&plugged_in[..], &challenge.handles[..]) {
        let (device, features) = Device::open(plugged_in.remove(0)?).await?;
        let handles = features.fitting(&challenge.handles);
        return if handles.is_empty() {
            Err(SecurityKeyError::WrongKey)
        } else {
            Ok((device, features, handles))
        };
    }
    // All at once, because one that works for someone else can take a long time.
    let mut searches: FuturesUnordered<_> =
        plugged_in.into_iter().map(|reports| search(reports, challenge)).collect();
    let mut failure = None;
    let mut silent = Vec::new();
    while let Some(result) = searches.next().await {
        match result {
            Ok(Search::Found(candidate)) => return Ok(candidate),
            Ok(Search::Silent(candidate)) => silent.push(candidate),
            Ok(Search::Missing) => {}
            Err(problem) => failure = failure.or(Some(problem)),
        }
    }
    if silent.len() > 1 {
        let reason = "several are plugged in, and none says whether it has this key without its \
                      PIN. Leave only the right one plugged in";
        return Err(SecurityKeyError::Failed(reason.to_owned()));
    }
    silent.pop().ok_or(failure.unwrap_or(SecurityKeyError::WrongKey))
}

async fn search<R: Reports>(
    reports: Result<R, SecurityKeyError>,
    challenge: &Challenge,
) -> Result<Search<'_, R>, SecurityKeyError> {
    let (mut device, features) = Device::open(reports?).await?;
    let handles = features.fitting(&challenge.handles);
    let mut may_have_it = false;
    for handle in &handles {
        // Without a touch it only says whether it could.
        let request = silent_request(&challenge.application, handle);
        may_have_it |= match device.request(GET_ASSERTION, request).await {
            Ok(_) => return Ok(Search::Found((device, features, vec![handle]))),
            // It does not talk about protected keys before it knows who asks.
            Err(Failure::Refused(NO_CREDENTIALS)) => challenge.verify && features.protects_keys,
            Err(Failure::Refused(PIN_REQUIRED)) => true,
            Err(problem) => return Err(problem.into()),
        };
    }
    if may_have_it && (features.has_pin || features.knows_finger) {
        return Ok(Search::Silent((device, features, handles)));
    }
    Ok(Search::Missing)
}

type Parameters = Vec<(i64, Value)>;

/// Where a request has its options. The proof of who asks comes right behind.
const ASSERTION_OPTIONS: i64 = 5;
const CREATION_OPTIONS: i64 = 7;

/// Asks for one key at a time, because devices differ in how many they take.
fn assertion_request(application: &str, handle: &[u8], hash: &[u8]) -> Parameters {
    let key = Value::Map(vec![
        (text("id"), Value::Bytes(handle.to_vec())),
        (text("type"), text("public-key")),
    ]);
    vec![(1, text(application)), (2, Value::Bytes(hash.to_vec())), (3, Value::Array(vec![key]))]
}

/// Asks only whether the device has the key, so nobody has to touch it.
fn silent_request(application: &str, handle: &[u8]) -> Parameters {
    let mut request = assertion_request(application, handle, &[0; 32]);
    request.push((ASSERTION_OPTIONS, option("up", false)));
    request
}

fn creation_request(key: &NewKey, hash: &[u8]) -> Parameters {
    // ECDSA on P-256 with SHA-256, which every device can do.
    let kind = vec![(text("alg"), Value::from(-7)), (text("type"), text("public-key"))];
    let application = [("id", &key.application), ("name", &key.name)];
    let application = application.map(|(name, value)| (text(name), text(value)));
    let account = vec![
        (text("id"), Value::Bytes(key.account.clone())),
        (text("name"), text(&key.name)),
        (text("displayName"), text(&key.name)),
    ];
    vec![
        (1, Value::Bytes(hash.to_vec())),
        (2, Value::Map(application.into())),
        (3, Value::Map(account)),
        (4, Value::Array(vec![Value::Map(kind)])),
    ]
}

/// One that differs from what a device does anyway.
fn option(name: &str, on: bool) -> Value {
    Value::Map(vec![(text(name), Value::Bool(on))])
}

/// How a device knows who is using it.
enum Proof {
    Finger,
    Pin(PinProtocol, Vec<u8>),
}

impl Proof {
    fn parameters(self, options: i64) -> Parameters {
        match self {
            Self::Finger => vec![(options, option("uv", true))],
            Self::Pin(protocol, proof) => {
                vec![(options + 1, Value::Bytes(proof)), (options + 2, protocol.number())]
            }
        }
    }
}

/// What a device says about itself.
struct Features {
    pin_protocol: PinProtocol,
    has_pin: bool,
    /// It reads fingerprints, and has learned one.
    knows_finger: bool,
    /// It wants a PIN or a finger for every key.
    always_verifies: bool,
    /// It can keep quiet about a key until it knows who asks.
    protects_keys: bool,
    /// How long the handle of one of its keys can be.
    longest_handle: usize,
}

impl Features {
    /// Without those that are too long to be from this device. It may refuse them.
    fn fitting<'a>(&self, handles: &'a [Vec<u8>]) -> Vec<&'a [u8]> {
        let handles = handles.iter().map(Vec::as_slice);
        handles.filter(|handle| handle.len() <= self.longest_handle).collect()
    }
}

// Commands of CTAP2.
const MAKE_CREDENTIAL: u8 = 0x01;
const GET_ASSERTION: u8 = 0x02;
const GET_INFO: u8 = 0x04;
const CLIENT_PIN: u8 = 0x06;

// Commands of the layer that carries them over USB.
const INIT: u8 = 0x86;
const CBOR: u8 = 0x90;
const CANCEL: u8 = 0x91;
const KEEPALIVE: u8 = 0xbb;
const ERROR: u8 = 0xbf;

const EVERYONE: [u8; 4] = [0xff; 4];
/// In the answer to `INIT`: the device speaks CTAP2 and not only the older U2F.
const SPEAKS_CTAP2: u8 = 0x04;
/// A device that is waiting for a touch says so all the time.
const SILENCE: Duration = Duration::from_secs(3);
/// How often a device that is busy is asked again.
const BUSY_PAUSE: Duration = Duration::from_millis(100);
/// The error of one that is.
const CHANNEL_BUSY: u8 = 0x06;
/// What fits into one message: a first report and 128 more.
const LONGEST: usize = 57 + 128 * 59;

struct Device<R: Reports> {
    reports: R,
    channel: [u8; 4],
    /// Whether it is busy with a request.
    busy: bool,
}

impl<R: Reports> Drop for Device<R> {
    fn drop(&mut self) {
        if self.busy {
            // It would go on blinking. If this fails it stops by itself later.
            let _ = self.send(CANCEL, &[]);
        }
    }
}

impl<R: Reports> Device<R> {
    /// Gets a channel of its own, because other programs may use the device too,
    /// and asks what the device can do.
    async fn open(reports: R) -> Result<(Self, Features), Failure> {
        let mut device = Self { reports, channel: EVERYONE, busy: false };
        let mut nonce = [0; 8];
        getrandom::fill(&mut nonce).map_err(|error| Failure::Broken(error.to_string()))?;
        device.send(INIT, &nonce)?;
        let answer = loop {
            match device.receive(INIT).await {
                Ok(answer) if answer.starts_with(&nonce) => break answer,
                // Others may be asking for a channel right now.
                Ok(_) => {}
                Err(Failure::Busy) => {
                    sleep(BUSY_PAUSE).await;
                    device.send(INIT, &nonce)?;
                }
                Err(problem) => return Err(problem),
            }
        };
        let [_, _, _, _, _, _, _, _, a, b, c, d, _, _, _, _, abilities, ..] = answer[..] else {
            return Err(broken());
        };
        if abilities & SPEAKS_CTAP2 == 0 {
            return Err(Failure::Broken("it is too old. RuneDesk needs FIDO2".to_owned()));
        }
        device.channel = [a, b, c, d];
        let features = device.features().await?;
        Ok((device, features))
    }

    fn send(&mut self, command: u8, message: &[u8]) -> Result<(), Failure> {
        let mut report = [0; REPORT];
        report[..4].copy_from_slice(&self.channel);
        report[4] = command;
        report[5..7].copy_from_slice(&(message.len() as u16).to_be_bytes());
        let (first, rest) = message.split_at(message.len().min(REPORT - 7));
        report[7..7 + first.len()].copy_from_slice(first);
        self.reports.send(&report)?;
        for (number, part) in rest.chunks(REPORT - 5).enumerate() {
            let mut report = [0; REPORT];
            report[..4].copy_from_slice(&self.channel);
            report[4] = number as u8;
            report[5..5 + part.len()].copy_from_slice(part);
            self.reports.send(&report)?;
        }
        Ok(())
    }

    /// The next report on this channel.
    async fn report(&mut self) -> Result<[u8; REPORT], Failure> {
        let next = async {
            loop {
                let report = self.reports.receive().await?;
                if report[..4] == self.channel {
                    return Ok(report);
                }
            }
        };
        timeout(SILENCE, next)
            .await
            .unwrap_or_else(|_| Err(Failure::Broken("it does not answer".to_owned())))
    }

    async fn receive(&mut self, command: u8) -> Result<Vec<u8>, Failure> {
        let first = loop {
            let report = self.report().await?;
            match report[4] {
                KEEPALIVE => {}
                ERROR if report[7] == CHANNEL_BUSY => return Err(Failure::Busy),
                ERROR => {
                    let code = report[7];
                    return Err(Failure::Broken(format!("it reported error {code:#04x}")));
                }
                kind if kind == command => break report,
                // Left over from a request that was given up.
                _ => {}
            }
        };
        let length = usize::from(u16::from_be_bytes([first[5], first[6]]));
        if length > LONGEST {
            return Err(broken());
        }
        let mut message = first[7..].to_vec();
        let mut number = 0;
        while message.len() < length {
            let next = self.report().await?;
            if next[4] != number {
                return Err(broken());
            }
            message.extend(&next[5..]);
            number += 1;
        }
        message.truncate(length);
        Ok(message)
    }

    async fn request(&mut self, command: u8, parameters: Parameters) -> Result<Value, Failure> {
        let mut message = vec![command];
        if !parameters.is_empty() {
            ciborium::into_writer(&map(parameters), &mut message)
                .map_err(|error| Failure::Broken(error.to_string()))?;
        }
        self.busy = true;
        let answer = loop {
            self.send(CBOR, &message)?;
            match self.receive(CBOR).await {
                // Until nobody waits for this one any more.
                Err(Failure::Busy) => sleep(BUSY_PAUSE).await,
                answer => break answer?,
            }
        };
        self.busy = false;
        match answer.split_first() {
            Some((0, body)) => ciborium::from_reader(body).map_err(|_| broken()),
            Some((status, _)) => Err(Failure::Refused(*status)),
            None => Err(broken()),
        }
    }

    async fn features(&mut self) -> Result<Features, Failure> {
        let answer = self.request(GET_INFO, Vec::new()).await?;
        let options = get(&answer, 4).and_then(Value::as_map);
        let has = |name: &str| {
            let mut options = options.into_iter().flatten();
            options.any(|(key, value)| key.as_text() == Some(name) && value.as_bool() == Some(true))
        };
        let extensions = get(&answer, 2).and_then(Value::as_array);
        let mut extensions = extensions.into_iter().flatten().filter_map(Value::as_text);
        let protocols = get(&answer, 6).and_then(Value::as_array);
        let mut protocols = protocols.into_iter().flatten().filter_map(PinProtocol::from_number);
        let longest_handle = get(&answer, 8).and_then(Value::as_integer);
        let longest_handle = longest_handle.and_then(|length| length.try_into().ok());
        Ok(Features {
            // The device lists the one it likes best first.
            pin_protocol: protocols.next().unwrap_or(PinProtocol::One),
            has_pin: has("clientPin"),
            knows_finger: has("uv"),
            always_verifies: has("alwaysUv"),
            protects_keys: extensions.any(|name| name == "credProtect"),
            longest_handle: longest_handle.unwrap_or(usize::MAX),
        })
    }

    /// Lets the device know who asks for `hash` to be signed. `None` if it has no
    /// way to find out.
    async fn proof(
        &mut self,
        features: &Features,
        pin: Option<&Secret>,
        hash: &[u8],
    ) -> Result<Option<Proof>, SecurityKeyError> {
        match pin {
            Some(pin) if features.has_pin => {
                let protocol = features.pin_protocol;
                let token = self.pin_token(protocol, pin).await?;
                Ok(Some(Proof::Pin(protocol, protocol.authenticate(&token, hash))))
            }
            _ if features.knows_finger => Ok(Some(Proof::Finger)),
            _ if features.has_pin => Err(SecurityKeyError::PinNeeded),
            _ => Ok(None),
        }
    }

    /// Trades the PIN for a token, without the PIN itself crossing the cable.
    async fn pin_token(
        &mut self,
        protocol: PinProtocol,
        pin: &Secret,
    ) -> Result<Zeroizing<Vec<u8>>, SecurityKeyError> {
        const GET_RETRIES: i64 = 1;
        const GET_KEY_AGREEMENT: i64 = 2;
        const GET_PIN_TOKEN: i64 = 5;
        let step = |step: i64| vec![(1, protocol.number()), (2, Value::from(step))];

        let answer = self.request(CLIENT_PIN, step(GET_KEY_AGREEMENT)).await?;
        let theirs = get(&answer, 1).and_then(from_cose).ok_or_else(broken)?;
        let ours = SecretKey::generate();
        let shared = protocol.agree(&ours, &theirs);
        let hash = Zeroizing::new(<[u8; 32]>::from(Sha256::digest(pin.expose())));
        let mut request = step(GET_PIN_TOKEN);
        request.push((3, to_cose(&ours.public_key())));
        request.push((6, Value::Bytes(shared.encrypt(&hash[..16])?)));
        match self.request(CLIENT_PIN, request).await {
            Ok(answer) => Ok(shared.decrypt(&bytes(&answer, 2)?)?),
            Err(Failure::Refused(PIN_INVALID)) => {
                let answer = self.request(CLIENT_PIN, step(GET_RETRIES)).await?;
                let left = get(&answer, 3).and_then(Value::as_integer);
                let left = left.and_then(|left| u8::try_from(left).ok()).ok_or_else(broken)?;
                Err(SecurityKeyError::WrongPin(left))
            }
            Err(failure) => Err(failure.into()),
        }
    }
}

/// How a PIN is protected on its way to the device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PinProtocol {
    One,
    Two,
}

/// Keys that only the device and this program know.
struct Shared {
    protocol: PinProtocol,
    encryption: Zeroizing<[u8; 32]>,
}

impl PinProtocol {
    fn from_number(number: &Value) -> Option<Self> {
        match number.as_integer()?.try_into() {
            Ok(1) => Some(Self::One),
            Ok(2) => Some(Self::Two),
            _ => None,
        }
    }

    fn number(self) -> Value {
        Value::from(match self {
            Self::One => 1,
            Self::Two => 2,
        })
    }

    fn agree(self, ours: &SecretKey, theirs: &PublicKey) -> Shared {
        let secret = ours.diffie_hellman(theirs);
        let mut encryption = Zeroizing::new([0; 32]);
        match self {
            Self::One => *encryption = Sha256::digest(secret.raw_secret_bytes()).into(),
            Self::Two => secret
                .extract::<Sha256>(Some(&[0; 32]))
                .expand(b"CTAP2 AES key", &mut encryption[..])
                .expect("32 bytes are not too long for SHA-256"),
        }
        Shared { protocol: self, encryption }
    }

    /// Shows that this program has the token.
    fn authenticate(self, token: &[u8], message: &[u8]) -> Vec<u8> {
        let mac = Hmac::<Sha256>::new_from_slice(token).expect("a key of any length works");
        let mut proof = mac.chain_update(message).finalize().into_bytes().to_vec();
        if self == Self::One {
            proof.truncate(16);
        }
        proof
    }
}

impl Shared {
    fn encrypt(&self, text: &[u8]) -> Result<Vec<u8>, Failure> {
        let mut start = [0; 16];
        let mut sent = Vec::new();
        if self.protocol == PinProtocol::Two {
            getrandom::fill(&mut start).map_err(|error| Failure::Broken(error.to_string()))?;
            sent.extend(start);
        }
        let cipher = cbc::Encryptor::<aes::Aes256>::new(&(*self.encryption).into(), &start.into());
        sent.extend(cipher.encrypt_padded_vec::<NoPadding>(text));
        Ok(sent)
    }

    fn decrypt(&self, sent: &[u8]) -> Result<Zeroizing<Vec<u8>>, Failure> {
        let (start, text) = match self.protocol {
            PinProtocol::One => ([0; 16], sent),
            PinProtocol::Two => {
                let (start, text) = sent.split_first_chunk().ok_or_else(broken)?;
                (*start, text)
            }
        };
        let cipher = cbc::Decryptor::<aes::Aes256>::new(&(*self.encryption).into(), &start.into());
        cipher.decrypt_padded_vec::<NoPadding>(text).map(Zeroizing::new).map_err(|_| broken())
    }
}

fn broken() -> Failure {
    Failure::Broken("its answer makes no sense".to_owned())
}

fn text(text: &str) -> Value {
    Value::Text(text.to_owned())
}

fn map(entries: Parameters) -> Value {
    Value::Map(entries.into_iter().map(|(key, value)| (Value::from(key), value)).collect())
}

fn get(answer: &Value, key: i64) -> Option<&Value> {
    let mut entries = answer.as_map()?.iter();
    entries.find(|(it, _)| *it == Value::from(key)).map(|(_, value)| value)
}

fn bytes(answer: &Value, key: i64) -> Result<Vec<u8>, Failure> {
    get(answer, key).and_then(Value::as_bytes).cloned().ok_or_else(broken)
}

/// A point on P-256 the way COSE writes it.
fn to_cose(key: &PublicKey) -> Value {
    let point = key.to_sec1_bytes();
    let (x, y) = point[1..].split_at(32);
    // An elliptic curve key, for ECDH-ES with HKDF-256, on P-256.
    let kind = [(1, Value::from(2)), (3, Value::from(-25)), (-1, Value::from(1))];
    let place = [(-2, Value::Bytes(x.to_vec())), (-3, Value::Bytes(y.to_vec()))];
    map(kind.into_iter().chain(place).collect())
}

fn from_cose(key: &Value) -> Option<PublicKey> {
    let (x, y) = (bytes(key, -2).ok()?, bytes(key, -3).ok()?);
    // This also makes sure that the point is on the curve.
    PublicKey::from_sec1_bytes(&[&[4], &x[..], &y[..]].concat()).ok()
}
