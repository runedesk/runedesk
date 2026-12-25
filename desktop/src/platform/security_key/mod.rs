//! FIDO2 security keys such as a YubiKey, and other passkeys. They sign with a key
//! that never leaves the device, and only after someone touched it.

#[cfg(any(target_os = "linux", test))]
mod ctap;
#[cfg(target_os = "linux")]
mod hidraw;
#[cfg(windows)]
mod webauthn;

use std::pin::Pin;
use std::sync::Arc;

use super::window::ParentWindow;
use crate::vault::Secret;

/// Whether this system has a way to talk to them.
pub const ARE_SUPPORTED: bool = cfg!(any(windows, target_os = "linux"));

/// What a security key is asked to sign.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Challenge {
    /// Who the key was made for. For SSH keys that is usually `ssh:`.
    pub application: String,
    /// What a device needs to find its key again. Any one of these keys will do.
    pub handles: Vec<Vec<u8>>,
    /// The device signs a hash of this.
    pub message: Vec<u8>,
    /// Whether the device has to know who touches it, by a PIN or a fingerprint.
    pub verify: bool,
}

/// Proof that the device with the key was there and somebody touched it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Assertion {
    /// Which key signed.
    pub handle: Vec<u8>,
    pub data: AuthenticatorData,
    /// Raw for Ed25519, DER for ECDSA.
    pub signature: Vec<u8>,
}

/// A key that a device is asked to make. It always wants to know who touches it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewKey {
    pub application: String,
    /// What the device calls the key where it lists them.
    pub name: String,
    /// Has to differ from key to key. A device replaces one with the same account.
    pub account: Vec<u8>,
    pub message: Vec<u8>,
    /// Keys that exist already. A device that has one of them makes no other.
    pub known: Vec<Vec<u8>>,
}

/// What a device says about how it was used, which it also signs: a hash of the
/// application, flags, a counter, and a key that was just made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthenticatorData(Vec<u8>);

impl AuthenticatorData {
    const FLAGS: usize = 32;
    const COUNTER: std::ops::Range<usize> = 33..37;
    /// Behind the counter: the model of the device, and how long the handle is.
    const NEW_KEY: usize = 53;

    pub fn new(data: Vec<u8>) -> Result<Self, SecurityKeyError> {
        if data.len() < Self::COUNTER.end {
            return Err(SecurityKeyError::Failed("its answer is incomplete".to_owned()));
        }
        Ok(Self(data))
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// The SHA-256 of the application that was asked for.
    pub fn application_hash(&self) -> &[u8] {
        &self.0[..Self::FLAGS]
    }

    pub fn flags(&self) -> u8 {
        self.0[Self::FLAGS]
    }

    /// The flags and the counter, as SSH wants them behind a signature.
    pub fn flags_and_counter(&self) -> &[u8] {
        &self.0[Self::FLAGS..Self::COUNTER.end]
    }

    /// The handle of a key that was just made, and what follows it: the public
    /// key as COSE writes it, and maybe more.
    pub fn new_key(&self) -> Option<(&[u8], &[u8])> {
        const HAS_KEY: u8 = 0x40;
        if self.flags() & HAS_KEY == 0 {
            return None;
        }
        let (length, rest) = self.0.get(Self::NEW_KEY..)?.split_first_chunk()?;
        rest.split_at_checked(u16::from_be_bytes(*length).into())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SecurityKeyError {
    #[error("The security key was not used, because someone canceled.")]
    Canceled,
    #[error("Nobody touched the security key in time.")]
    TimedOut,
    #[error("No security key is plugged in.")]
    NotFound,
    #[error("No security key that is plugged in has this key.")]
    WrongKey,
    #[error("This one was added before.")]
    AlreadyAdded,
    /// The system does not ask for it, so RuneDesk has to.
    #[error("The security key needs its PIN.")]
    PinNeeded,
    /// Says how many tries are left before the device locks itself.
    #[error("That PIN is wrong. {}", tries(*.0))]
    WrongPin(u8),
    #[error("The security key could not be used: {0}.")]
    Failed(String),
}

fn tries(left: u8) -> String {
    match left {
        1 => "One try is left before the security key locks itself.".to_owned(),
        left => format!("{left} tries are left before the security key locks itself."),
    }
}

/// Waits for the touch. Dropping it gives up.
pub type Answering<T> = Pin<Box<dyn Future<Output = Result<T, SecurityKeyError>> + Send>>;

/// Has a security key sign something. The PIN is only for
/// [`SecurityKeyError::PinNeeded`].
pub type Sign = Arc<dyn Fn(Challenge, Option<Secret>) -> Answering<Assertion> + Send + Sync>;

/// Has a security key make a key, and tell what it made.
pub type Create = Arc<dyn Fn(NewKey, Option<Secret>) -> Answering<AuthenticatorData> + Send + Sync>;

/// Everything security keys are used for.
#[derive(Clone)]
pub struct SecurityKeys {
    pub sign: Sign,
    pub create: Create,
}

/// Uses the keys that are plugged into this computer. Windows shows a dialog of
/// its own, in front of `window`, and can also ask Windows Hello or a phone.
#[cfg(windows)]
pub fn system(window: ParentWindow) -> SecurityKeys {
    SecurityKeys {
        sign: Arc::new(move |challenge, _| Box::pin(webauthn::sign(window, challenge))),
        create: Arc::new(move |key, _| Box::pin(webauthn::create(window, key))),
    }
}

#[cfg(target_os = "linux")]
pub fn system(_window: ParentWindow) -> SecurityKeys {
    SecurityKeys {
        sign: Arc::new(|challenge, pin| {
            Box::pin(
                async move { ctap::sign(hidraw::plugged_in()?, &challenge, pin.as_ref()).await },
            )
        }),
        create: Arc::new(|key, pin| {
            Box::pin(async move { ctap::create(hidraw::plugged_in()?, &key, pin.as_ref()).await })
        }),
    }
}

/// See [`ARE_SUPPORTED`].
#[cfg(not(any(windows, target_os = "linux")))]
pub fn system(_window: ParentWindow) -> SecurityKeys {
    fn unsupported<T: 'static>() -> Answering<T> {
        let reason = "RuneDesk only knows how to on Windows and Linux".to_owned();
        Box::pin(async { Err(SecurityKeyError::Failed(reason)) })
    }
    SecurityKeys { sign: Arc::new(|_, _| unsupported()), create: Arc::new(|_, _| unsupported()) }
}
