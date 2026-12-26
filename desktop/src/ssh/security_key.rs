//! Signing in with a key that lives on a security key. The key file says only
//! where to find it, and the device signs once somebody has touched it.

use p256::ecdsa;
use russh::keys::ssh_key::encoding::Encode;
use russh::keys::ssh_key::private::KeypairData;
use russh::keys::ssh_key::{self, Algorithm, Signature};
use russh::keys::{HashAlg, PrivateKey, agent::AgentIdentity};
use russh::{SendError, Signer};
use tokio::sync::{mpsc, oneshot};
use tokio::time::{Instant, timeout};

use super::sign_in::Answer;
use super::{GOODBYE, Link};
use crate::attempt::{Attempt, Outcome, Stop, canceled};
use crate::platform::security_key::{Assertion, Challenge, SecurityKeyError, Sign};
use crate::runtime::{Progress, SecretAnswer};
use crate::vault::Secret;
use crate::workspace::{Question, SecretKind, SecretRequest};

/// In the flags of a key file: the device must check a PIN or a finger.
const VERIFY: u8 = 0x04;

/// What a key file says about a key that is somewhere else.
pub(super) struct DeviceKey {
    algorithm: Algorithm,
    application: String,
    handle: Vec<u8>,
    verify: bool,
}

impl DeviceKey {
    /// `None` for a key that is in the file itself.
    pub(super) fn of(key: &PrivateKey) -> Option<Self> {
        let (application, handle, flags) = match key.key_data() {
            KeypairData::SkEd25519(key) => {
                (key.public().application(), key.key_handle(), key.flags())
            }
            KeypairData::SkEcdsaSha2NistP256(key) => {
                (key.public().application(), key.key_handle(), key.flags())
            }
            _ => return None,
        };
        Some(Self {
            algorithm: key.algorithm(),
            application: application.to_owned(),
            handle: handle.to_vec(),
            verify: flags & VERIFY != 0,
        })
    }

    fn challenge(&self, message: Vec<u8>) -> Challenge {
        let (application, handles) = (self.application.clone(), vec![self.handle.clone()]);
        Challenge { application, handles, message, verify: self.verify }
    }

    /// The signature as SSH writes it: with the flags and the counter of the
    /// device, which it has signed as well.
    fn signature(&self, assertion: &Assertion) -> Result<Signature, ssh_key::Error> {
        let mut data = if self.algorithm == Algorithm::SkEd25519 {
            assertion.signature.clone()
        } else {
            let signature = ecdsa::Signature::from_der(&assertion.signature)?;
            Signature::try_from(signature)?.as_bytes().to_vec()
        };
        data.extend(assertion.data.flags_and_counter());
        Signature::new(self.algorithm.clone(), data)
    }
}

/// Something to sign, and where the signature goes.
type ToSign = (Vec<u8>, oneshot::Sender<Vec<u8>>);

/// Hands what has to be signed to the attempt, which can talk to the person.
struct Relay(mpsc::Sender<ToSign>);

impl Signer for Relay {
    type Error = SendError;

    async fn auth_sign(
        &mut self,
        _: &AgentIdentity,
        _: Option<HashAlg>,
        message: Vec<u8>,
    ) -> Result<Vec<u8>, SendError> {
        let (reply, signed) = oneshot::channel();
        self.0.send((message, reply)).await.map_err(|_| SendError {})?;
        signed.await.map_err(|_| SendError {})
    }
}

impl Attempt {
    /// Nobody has to touch anything for a key that the server does not know.
    pub(super) async fn with_security_key(
        &mut self,
        link: &mut Link,
        user: &str,
        key: &PrivateKey,
        device_key: &DeviceKey,
        name: &str,
    ) -> Outcome<Answer> {
        let (relay, mut to_sign) = mpsc::channel(1);
        let mut relay = Relay(relay);
        let sign = link.sign.clone();
        let public = key.public_key().clone();
        let signing_in = async {
            let handle = &mut link.handle;
            let answer = handle.authenticate_publickey_with(user, public, None, &mut relay).await;
            answer.map_err(|SendError {}| russh::Error::SendError)
        };
        let result = {
            tokio::pin!(signing_in);
            loop {
                let judging = Instant::now();
                tokio::select! {
                    result = self.judged(&mut signing_in) => break result?,
                    Some((message, reply)) = to_sign.recv() => {
                        // It took this long to find out that it knows the key.
                        self.deadline += judging.elapsed();
                        match self.signed(&sign, message, device_key, name).await {
                            // If the connection broke in the meantime, the answer says so.
                            Ok(signed) => drop(reply.send(signed)),
                            Err(stop) => {
                                // The session waits for this, and could not say goodbye.
                                drop(reply);
                                let _ = timeout(GOODBYE, &mut signing_in).await;
                                return Err(stop);
                            }
                        }
                    }
                }
            }
        };
        link.verdict(result).await
    }

    /// Has the device sign, and puts the signature behind `message` as SSH
    /// wants it.
    async fn signed(
        &mut self,
        sign: &Sign,
        mut message: Vec<u8>,
        device_key: &DeviceKey,
        name: &str,
    ) -> Outcome<Vec<u8>> {
        let assertion = self.touch(sign, device_key.challenge(message.clone()), name).await?;
        let signature = device_key.signature(&assertion);
        signature.and_then(|signature| Ok(signature.encode_prefixed(&mut message)?)).map_err(
            |error| Stop::Failed(format!("The security key's answer is broken: {error}")),
        )?;
        Ok(message)
    }

    /// Waits until somebody has touched the security key.
    async fn touch(&mut self, sign: &Sign, challenge: Challenge, name: &str) -> Outcome<Assertion> {
        let mut pin = None;
        loop {
            let jump_host = self.jump_host().map(|jump_host| jump_host.fields.name.clone());
            let question = Question::Touch { key: name.to_owned(), jump_host };
            (self.report)(Progress::Asked(question));
            let signing = sign(challenge.clone(), pin.take());
            let problem = match self.person(signing).await? {
                Ok(assertion) => {
                    (self.report)(Progress::Answered);
                    return Ok(assertion);
                }
                Err(SecurityKeyError::PinNeeded) => None,
                Err(wrong @ SecurityKeyError::WrongPin(_)) => Some(wrong.to_string()),
                Err(SecurityKeyError::Canceled) => return Err(canceled()),
                Err(error) => return Err(Stop::Failed(error.to_string())),
            };
            pin = Some(self.ask_pin(name, problem).await?);
        }
    }

    /// A PIN is never saved. It is what a stolen security key still needs.
    async fn ask_pin(&mut self, name: &str, problem: Option<String>) -> Outcome<Secret> {
        let kind = SecretKind::Pin { key: name.to_owned() };
        let request = SecretRequest { problem, ..SecretRequest::new(kind) };
        loop {
            match self.ask_secret(request.clone()).await? {
                SecretAnswer::Given { mut values, .. } => {
                    if let Some(pin) = values.pop() {
                        return Ok(pin);
                    }
                }
                SecretAnswer::UseSaved => {}
                SecretAnswer::Cancel => return Err(canceled()),
            }
        }
    }
}
