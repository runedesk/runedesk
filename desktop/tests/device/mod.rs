//! A security key made of software, for tests on computers without a real one. It
//! signs as FIDO2 describes, so a server can check the result.

// Every test file uses a part of this.
#![allow(dead_code)]

use std::future::poll_fn;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use ciborium::Value;
use p256::ecdsa::SigningKey;
use p256::ecdsa::signature::Signer;
use runedesk::platform::security_key::{
    Answering, Assertion, AuthenticatorData, Challenge, NewKey, SecurityKeyError, SecurityKeys,
    Sign,
};
use runedesk::vault::Secret;
use russh::keys::ssh_key::private::{Ed25519Keypair, KeypairData, SkEcdsaSha2NistP256, SkEd25519};
use russh::keys::ssh_key::public;
use russh::keys::{Algorithm, PrivateKey};
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;

pub const PIN: &str = "synthetic-1234";
const APPLICATION: &str = "ssh:";
const PRESENT: u8 = 0x01;
const VERIFIED: u8 = 0x04;
const HAS_KEY: u8 = 0x40;

fn ed25519() -> Ed25519Keypair {
    Ed25519Keypair::from_seed(&[5; 32])
}

fn p256() -> SigningKey {
    SigningKey::from_slice(&[6; 32]).unwrap()
}

/// What `ssh-keygen` would leave in the key file, with the algorithm as the
/// name of the key on the device.
pub fn key_file(algorithm: Algorithm, verify: bool) -> PrivateKey {
    let flags = if verify { PRESENT | VERIFIED } else { PRESENT };
    let handle = algorithm.to_string().into_bytes();
    let key = match algorithm {
        Algorithm::SkEd25519 => {
            let public = public::SkEd25519::new(ed25519().public, APPLICATION);
            KeypairData::from(SkEd25519::new(public, flags, handle).unwrap())
        }
        Algorithm::SkEcdsaSha2NistP256 => {
            let point = p256().verifying_key().to_sec1_point(false);
            let public = public::SkEcdsaSha2NistP256::new(point, APPLICATION);
            KeypairData::from(SkEcdsaSha2NistP256::new(public, flags, handle).unwrap())
        }
        other => panic!("{other} is not a kind of key a device holds"),
    };
    PrivateKey::new(key, "made for a test").unwrap()
}

/// One that was made on the device. Its handle is the number.
fn key_number(number: u8) -> SigningKey {
    SigningKey::from_slice(&[100 + number; 32]).unwrap()
}

pub struct Device {
    /// Each request, with the PIN that came along.
    asked: Mutex<Vec<(Challenge, Option<String>)>>,
    /// How often someone has touched it without a request using that up.
    touches: Semaphore,
    /// Whether it waits for somebody to do so. It may still say that when it was told to
    /// stop.
    waits: AtomicBool,
    /// What it says instead of signing.
    refuses: Mutex<Option<SecurityKeyError>>,
    /// The keys it was asked to make, each under its number.
    made: Mutex<Vec<NewKey>>,
}

impl Device {
    pub fn plugged_in() -> Arc<Self> {
        Arc::new(Self {
            asked: Mutex::default(),
            touches: Semaphore::new(0),
            waits: AtomicBool::new(false),
            refuses: Mutex::default(),
            made: Mutex::default(),
        })
    }

    pub fn touch(&self) {
        self.touches.add_permits(1);
    }

    pub fn refuse(&self, problem: SecurityKeyError) {
        *self.refuses.lock().unwrap() = Some(problem);
    }

    pub fn waits(&self) -> bool {
        self.waits.load(Ordering::SeqCst)
    }

    pub fn asked(&self) -> Vec<(Challenge, Option<String>)> {
        self.asked.lock().unwrap().clone()
    }

    pub fn made(&self) -> Vec<NewKey> {
        self.made.lock().unwrap().clone()
    }

    /// For unlocking RuneDesk, which has it make a key first.
    pub fn keys(self: &Arc<Self>) -> SecurityKeys {
        let device = self.clone();
        let create = move |key: NewKey, pin: Option<Secret>| -> Answering<AuthenticatorData> {
            let device = device.clone();
            Box::pin(async move { device.make(key, pin.map(|pin| pin.expose().to_owned())).await })
        };
        SecurityKeys { sign: self.sign(), create: Arc::new(create) }
    }

    pub fn sign(self: &Arc<Self>) -> Sign {
        let device = self.clone();
        Arc::new(move |challenge, pin| {
            let device = device.clone();
            let pin = pin.map(|pin| pin.expose().to_owned());
            Box::pin(async move { device.answer(challenge, pin).await })
        })
    }

    /// Until somebody touches it, or it finds a reason not to go on.
    async fn wait(&self, verify: bool, pin: Option<&str>) -> Result<(), SecurityKeyError> {
        if let Some(problem) = self.refuses.lock().unwrap().take() {
            return Err(problem);
        }
        match pin {
            None if verify => return Err(SecurityKeyError::PinNeeded),
            Some(pin) if pin != PIN => return Err(SecurityKeyError::WrongPin(7)),
            _ => {}
        }
        let mut touch = pin!(self.touches.acquire());
        let touch = poll_fn(|context| {
            let touch = touch.as_mut().poll(context);
            self.waits.store(touch.is_pending(), Ordering::SeqCst);
            touch
        });
        touch.await.unwrap().forget();
        Ok(())
    }

    async fn make(
        &self,
        key: NewKey,
        pin: Option<String>,
    ) -> Result<AuthenticatorData, SecurityKeyError> {
        self.wait(true, pin.as_deref()).await?;
        let number = self.made.lock().unwrap().len() as u8;
        let mut data = Sha256::digest(&key.application).to_vec();
        self.made.lock().unwrap().push(key);
        data.extend([PRESENT | VERIFIED | HAS_KEY, 0, 0, 1, 2]);
        data.extend([0; 16]);
        data.extend([0, 1, number]);
        let point = key_number(number).verifying_key().to_sec1_point(false);
        let (x, y) = (point.x().unwrap().to_vec(), point.y().unwrap().to_vec());
        let numbers = [(1, 2), (3, -7), (-1, 1)].map(|(key, value)| (key.into(), value.into()));
        let place = [(Value::from(-2), Value::Bytes(x)), (Value::from(-3), Value::Bytes(y))];
        let public_key = Value::Map(numbers.into_iter().chain(place).collect());
        ciborium::into_writer(&public_key, &mut data).unwrap();
        AuthenticatorData::new(data)
    }

    async fn answer(
        &self,
        challenge: Challenge,
        pin: Option<String>,
    ) -> Result<Assertion, SecurityKeyError> {
        self.asked.lock().unwrap().push((challenge.clone(), pin.clone()));
        self.wait(challenge.verify, pin.as_deref()).await?;
        let flags = if challenge.verify { PRESENT | VERIFIED } else { PRESENT };
        let mut data = Sha256::digest(&challenge.application).to_vec();
        data.extend([flags, 0, 0, 1, 2]);
        let signed = [&data[..], &Sha256::digest(&challenge.message)].concat();
        let handle = challenge.handles[0].clone();
        let signature = if handle == Algorithm::SkEd25519.to_string().into_bytes() {
            ed25519().sign(&signed).as_bytes().to_vec()
        } else {
            let key = match handle.as_slice() {
                [number] => key_number(*number),
                _ => p256(),
            };
            let signature: p256::ecdsa::Signature = key.sign(&signed);
            signature.to_der().as_bytes().to_vec()
        };
        Ok(Assertion { handle, data: AuthenticatorData::new(data)?, signature })
    }
}
