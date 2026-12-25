//! Passkeys, on a security key or elsewhere, that prove who is at the keyboard.
//!
//! They unlock RuneDesk as Windows Hello or polkit do. They do not encrypt what is
//! saved, which stays the job of the operating system's protected storage.

use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;
use ciborium::Value;
use ring::signature::{
    ECDSA_P256_SHA256_ASN1, RSA_PKCS1_2048_8192_SHA256, RsaPublicKeyComponents, UnparsedPublicKey,
};
use sha2::{Digest, Sha256};

use super::Verified;
use crate::model::{Millis, Passkey};
use crate::platform::security_key::{
    Assertion, AuthenticatorData, Challenge, NewKey, SecurityKeyError,
};

/// Who the passkeys are for. Changing it would make all of them useless.
const APPLICATION: &str = "runedesk.app";

/// What to ask a device for when someone adds a passkey. `known` are those that
/// were added before.
pub fn new_key(known: &[Passkey]) -> Result<NewKey, SecurityKeyError> {
    Ok(NewKey {
        application: APPLICATION.to_owned(),
        name: "RuneDesk".to_owned(),
        account: random()?.into(),
        message: client_data("webauthn.create")?,
        known: handles(known),
    })
}

/// The passkey a device just made for [`new_key`].
pub fn made(
    name: String,
    data: &AuthenticatorData,
    now: Millis,
) -> Result<Passkey, SecurityKeyError> {
    check_use(data)?;
    let (handle, rest) = data.new_key().ok_or_else(|| failed("it made no key"))?;
    // More may follow the key, so this reads just one value.
    let public_key: Value =
        ciborium::from_reader(rest).map_err(|_| failed("its answer makes no sense"))?;
    if PublicKey::read(&public_key).is_none() {
        return Err(failed("it made a kind of key that RuneDesk does not know"));
    }
    let mut written = Vec::new();
    ciborium::into_writer(&public_key, &mut written).map_err(|error| failed(&error.to_string()))?;
    Ok(Passkey { name, handle: handle.to_vec(), public_key: written, created_at: now })
}

/// A question that only someone with one of the passkeys can answer, once.
pub struct Check {
    passkeys: Vec<Passkey>,
    client_data: Vec<u8>,
}

impl Check {
    pub fn new(passkeys: Vec<Passkey>) -> Result<Self, SecurityKeyError> {
        Ok(Self { passkeys, client_data: client_data("webauthn.get")? })
    }

    pub fn challenge(&self) -> Challenge {
        Challenge {
            application: APPLICATION.to_owned(),
            handles: handles(&self.passkeys),
            message: self.client_data.clone(),
            verify: true,
        }
    }

    pub fn judge(self, answer: &Assertion) -> Result<Verified, SecurityKeyError> {
        check_use(&answer.data)?;
        let passkey = self.passkeys.iter().find(|passkey| passkey.handle == answer.handle);
        let passkey = passkey.ok_or(SecurityKeyError::WrongKey)?;
        let public_key = ciborium::from_reader(&passkey.public_key[..]).ok();
        let public_key = public_key.as_ref().and_then(PublicKey::read);
        let signed = [answer.data.as_bytes(), &Sha256::digest(&self.client_data)].concat();
        if public_key.is_some_and(|key| key.has_signed(&signed, &answer.signature)) {
            Ok(Verified::by_passkey())
        } else {
            Err(failed("its signature is wrong"))
        }
    }
}

fn handles(passkeys: &[Passkey]) -> Vec<Vec<u8>> {
    passkeys.iter().map(|passkey| passkey.handle.clone()).collect()
}

/// Makes sure that the device was asked for RuneDesk, and knows who touched it.
fn check_use(data: &AuthenticatorData) -> Result<(), SecurityKeyError> {
    const TOUCHED: u8 = 0x01;
    const KNOWN_PERSON: u8 = 0x04;
    if data.application_hash() != &Sha256::digest(APPLICATION)[..] {
        return Err(failed("it answered for something else"));
    }
    if data.flags() & TOUCHED == 0 || data.flags() & KNOWN_PERSON == 0 {
        return Err(failed("it did not check who is using it"));
    }
    Ok(())
}

/// What the device signs, in the form that Windows and passkey apps expect from a
/// website. It is different every time, so no answer can be used again.
fn client_data(kind: &str) -> Result<Vec<u8>, SecurityKeyError> {
    let challenge = BASE64_URL_SAFE_NO_PAD.encode(random()?);
    let origin = format!("https://{APPLICATION}");
    let text = format!(
        r#"{{"type":"{kind}","challenge":"{challenge}","origin":"{origin}","crossOrigin":false}}"#
    );
    Ok(text.into_bytes())
}

fn random() -> Result<[u8; 32], SecurityKeyError> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|error| failed(&error.to_string()))?;
    Ok(bytes)
}

fn failed(reason: &str) -> SecurityKeyError {
    SecurityKeyError::Failed(reason.to_owned())
}

/// The two kinds of keys RuneDesk asks for.
enum PublicKey<'a> {
    /// A point on P-256: 4, x and y.
    Ecdsa(Vec<u8>),
    Rsa(RsaPublicKeyComponents<&'a [u8]>),
}

impl<'a> PublicKey<'a> {
    /// From what COSE writes: a map with numbers for names.
    fn read(key: &'a Value) -> Option<Self> {
        let map = key.as_map()?;
        let get = |name: i64| {
            let mut entries = map.iter();
            entries.find(|(it, _)| *it == Value::from(name)).map(|(_, value)| value)
        };
        let number = |name| i64::try_from(get(name)?.as_integer()?).ok();
        let bytes = |name| get(name)?.as_bytes().map(Vec::as_slice);
        // The kind of key, then the algorithm. For ECDSA also the curve.
        match (number(1)?, number(3)?) {
            (2, -7) if number(-1)? == 1 => {
                Some(Self::Ecdsa([&[4], bytes(-2)?, bytes(-3)?].concat()))
            }
            (3, -257) => Some(Self::Rsa(RsaPublicKeyComponents { n: bytes(-1)?, e: bytes(-2)? })),
            _ => None,
        }
    }

    fn has_signed(&self, message: &[u8], signature: &[u8]) -> bool {
        match self {
            Self::Ecdsa(point) => {
                let key = UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, point);
                key.verify(message, signature).is_ok()
            }
            Self::Rsa(key) => key.verify(&RSA_PKCS1_2048_8192_SHA256, message, signature).is_ok(),
        }
    }
}

#[cfg(test)]
mod tests {
    use p256::ecdsa::signature::Signer;
    use p256::ecdsa::{Signature, SigningKey};

    use super::*;

    /// Made with python-fido2 2.3.0 and OpenSSL, so this cannot agree with its own
    /// mistakes: a new ECDSA key with something behind it, and an RSA key that
    /// signed.
    const MADE: &str = "\
        b3990ba1eaccc581ba12fea176b3321af59e12226088149a50551ae10d03097fc500000007000102\
        030405060708090a0b0c0d0e0f000405050505a5010203262001215820591ab771ebbcfd6d9cb909\
        4d106528add1a69d44c2c1f627f089ec58b9c61adf2258209f4e6abf0d045c0c693a3c68ad7c97ca\
        72be64def4a26fecd263dd98a92780f0a16b6372656450726f7465637402";
    const RSA_KEY: &str = "\
        a401030339010020590100b5150afcbddc4d181e0d358374db33bddd7123c2bd15fec8d3818ba1eb\
        a4504569fa7bd3ba77899dd8f5232c6f495ac37978acde05132196fbc15ca8e25dc6547fa296096e\
        747a1627d68c52fb6adc3fc8b0966dc745abba5b26e2257688b32aa002b9144ab28251bb5a8168df\
        ae790a3d6d0c97af25105847b1561f8e49c1e2758363b5e26decc2eb801476d81e5719081efde3f3\
        7ee7f8fb685ea0e7781bc512517a3c9b9186cb13ce27a0c393c53f84bc16ac1febb8673638c1e7b4\
        a2c7a59980fa4bb8d60cf261c63d302e0db4af940d409709ea807d61e36c9082462b21958019f4ca\
        22018d87d5597d9dd8c5c5e54fbe1ede6fc62178fd6091645897bb2143010001";
    const RSA_DATA: &str = "\
        b3990ba1eaccc581ba12fea176b3321af59e12226088149a50551ae10d03097f0500000009";
    const RSA_SIGNATURE: &str = "\
        17aaf06f1c07c71f529267c0a7abcf3a1ee6296b7e454e6288dd80056fe47314ee13a77855c6abcb\
        879fa7004b383337f440a1987a22f6e44eda23b7f61427f0c94b1a5cb27add45cff770c2a66ebf57\
        6658c90eeba332d9355e0f4c866be5c609b8dd7ec55b7fa4c8897e62a95632891b97094b5ac91313\
        a38b571bedcc5b096d46aa80a5f0c1aa817520ee959457496947e87687390b507c5858e809ae7dba\
        59f62cf6e33813b4600a9b96c0bb16361bec24602e3a1f84eb136e7ef1fac5e103f972c4d413ba1d\
        d8eac5cb60297456b36584d5f828f9c46970e211180c18ac3cccba38ff36c83e1fb029f138532794\
        a3f2e6cb3751731ac331d6a2e5fe8225";

    fn unhex(text: &str) -> Vec<u8> {
        let digits = |at| u8::from_str_radix(&text[at..at + 2], 16).unwrap();
        (0..text.len()).step_by(2).map(digits).collect()
    }

    fn data(bytes: Vec<u8>) -> AuthenticatorData {
        AuthenticatorData::new(bytes).unwrap()
    }

    fn passkey() -> Passkey {
        made("YubiKey".to_owned(), &data(unhex(MADE)), 1).unwrap()
    }

    /// What the device with [`passkey`] says, with these flags.
    fn sign(check: &Check, application: &str, flags: u8) -> Assertion {
        let mut bytes = Sha256::digest(application).to_vec();
        bytes.extend([flags, 0, 0, 0, 8]);
        let signed = [&bytes[..], &Sha256::digest(&check.client_data)].concat();
        let signature: Signature = SigningKey::from_slice(&[3; 32]).unwrap().sign(&signed);
        let signature = signature.to_der().as_bytes().to_vec();
        Assertion { handle: vec![5; 4], data: data(bytes), signature }
    }

    #[test]
    fn a_new_passkey_is_read_and_can_unlock() {
        let passkey = passkey();
        assert_eq!((passkey.name.as_str(), &passkey.handle[..]), ("YubiKey", &[5; 4][..]));
        assert_eq!(passkey.public_key.len(), 77, "without what came behind it");
        assert_eq!(passkey.created_at, 1);
        let other = Passkey { handle: vec![6; 4], ..passkey.clone() };
        let check = Check::new(vec![other, passkey]).unwrap();
        let challenge = check.challenge();
        let text: serde_json::Value = serde_json::from_slice(&challenge.message).unwrap();
        assert_eq!(text["type"], "webauthn.get");
        assert!(challenge.verify);
        assert_eq!(challenge.application, "runedesk.app");
        assert_eq!(challenge.handles, [vec![6; 4], vec![5; 4]]);
        let answer = sign(&check, APPLICATION, 5);
        check.judge(&answer).unwrap();
    }

    #[test]
    fn an_answer_counts_once_and_only_for_runedesk() {
        let check = || Check::new(vec![passkey()]).unwrap();
        let refused = |check: Check, answer: &Assertion| check.judge(answer).unwrap_err();
        let wrong_signature = SecurityKeyError::Failed("its signature is wrong".to_owned());

        let earlier = sign(&check(), APPLICATION, 5);
        assert_eq!(refused(check(), &earlier), wrong_signature);

        let now = check();
        let answer = sign(&now, "evil.example", 5);
        assert!(refused(now, &answer).to_string().contains("something else"));

        for flags in [0, 1, 4] {
            let now = check();
            let answer = sign(&now, APPLICATION, flags);
            let problem = refused(now, &answer).to_string();
            assert!(problem.contains("did not check who"), "{flags}: {problem}");
        }

        let now = check();
        let mut answer = sign(&now, APPLICATION, 5);
        answer.data = sign(&now, APPLICATION, 0x15).data;
        assert_eq!(refused(now, &answer), wrong_signature, "the flags are signed too");

        let now = check();
        let mut answer = sign(&now, APPLICATION, 5);
        answer.handle = vec![7; 4];
        assert_eq!(refused(now, &answer), SecurityKeyError::WrongKey);

        let mut broken = passkey();
        broken.public_key.truncate(20);
        let now = Check::new(vec![broken]).unwrap();
        let answer = sign(&now, APPLICATION, 5);
        assert_eq!(refused(now, &answer), wrong_signature);
    }

    /// Windows Hello makes such keys on some computers.
    #[test]
    fn an_rsa_passkey_can_unlock() {
        let passkey = Passkey { public_key: unhex(RSA_KEY), ..passkey() };
        let check = |client_data: &[u8]| Check {
            passkeys: vec![passkey.clone()],
            client_data: client_data.to_vec(),
        };
        let answer = Assertion {
            handle: vec![5; 4],
            data: data(unhex(RSA_DATA)),
            signature: unhex(RSA_SIGNATURE),
        };
        check(b"synthetic client data").judge(&answer).unwrap();
        check(b"other client data").judge(&answer).unwrap_err();
    }

    #[test]
    fn only_a_key_that_can_be_checked_later_is_accepted() {
        let made = |change: fn(&mut Vec<u8>)| {
            let mut bytes = unhex(MADE);
            change(&mut bytes);
            made(String::new(), &data(bytes), 1)
        };
        assert!(made(|_| {}).is_ok());
        assert!(made(|bytes| bytes[0] ^= 1).is_err(), "for something else");
        assert!(made(|bytes| bytes[32] = 0xc1).is_err(), "it did not check who uses it");
        assert!(made(|bytes| bytes[32] = 0x05).is_err(), "it has no key");
        assert!(made(|bytes| bytes[54] = 0xff).is_err(), "the handle is longer than the answer");
        assert!(made(|bytes| bytes.truncate(100)).is_err());
        // Ed25519, which was not asked for: the algorithm is -8 instead of -7.
        assert!(made(|bytes| bytes[63] = 0x27).is_err());
        // Another curve: 2 instead of 1.
        assert!(made(|bytes| bytes[65] = 0x02).is_err());
        AuthenticatorData::new(vec![0; 36]).unwrap_err();
    }

    #[test]
    fn what_is_signed_looks_like_that_of_a_website() {
        let new = new_key(&[passkey()]).unwrap();
        assert_eq!((new.application.as_str(), new.account.len()), (APPLICATION, 32));
        assert_eq!(new.known, [vec![5; 4]]);
        let other = new_key(&[]).unwrap();
        assert_ne!(new.account, other.account, "a device would replace the older key");
        assert_ne!(new.message, other.message);
        let text: serde_json::Value = serde_json::from_slice(&new.message).unwrap();
        assert_eq!(text["type"], "webauthn.create");
        assert_eq!(text["origin"], "https://runedesk.app");
        assert_eq!(text["crossOrigin"], false);
        assert_eq!(text["challenge"].as_str().unwrap().len(), 43);
    }
}
