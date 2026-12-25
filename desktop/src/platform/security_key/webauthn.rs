//! Security keys on Windows. Only administrators may talk to the device, so
//! everyone else goes through a dialog of the system, which also asks for the
//! PIN.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use windows::Win32::Foundation::{
    ERROR_CANCELLED, ERROR_TIMEOUT, HWND, NTE_DEVICE_NOT_FOUND, NTE_EXISTS, NTE_NOT_FOUND,
    NTE_USER_CANCELLED,
};
use windows::Win32::Networking::WindowsWebServices::{
    WEBAUTHN_ASSERTION, WEBAUTHN_ATTESTATION_CONVEYANCE_PREFERENCE_NONE,
    WEBAUTHN_AUTHENTICATOR_GET_ASSERTION_OPTIONS,
    WEBAUTHN_AUTHENTICATOR_GET_ASSERTION_OPTIONS_VERSION_3,
    WEBAUTHN_AUTHENTICATOR_MAKE_CREDENTIAL_OPTIONS,
    WEBAUTHN_AUTHENTICATOR_MAKE_CREDENTIAL_OPTIONS_VERSION_3, WEBAUTHN_CLIENT_DATA,
    WEBAUTHN_CLIENT_DATA_CURRENT_VERSION, WEBAUTHN_COSE_ALGORITHM_ECDSA_P256_WITH_SHA256,
    WEBAUTHN_COSE_ALGORITHM_RSASSA_PKCS1_V1_5_WITH_SHA256, WEBAUTHN_COSE_CREDENTIAL_PARAMETER,
    WEBAUTHN_COSE_CREDENTIAL_PARAMETER_CURRENT_VERSION, WEBAUTHN_COSE_CREDENTIAL_PARAMETERS,
    WEBAUTHN_CREDENTIAL, WEBAUTHN_CREDENTIAL_ATTESTATION, WEBAUTHN_CREDENTIAL_CURRENT_VERSION,
    WEBAUTHN_CREDENTIAL_EX, WEBAUTHN_CREDENTIAL_EX_CURRENT_VERSION, WEBAUTHN_CREDENTIAL_LIST,
    WEBAUTHN_CREDENTIAL_TYPE_PUBLIC_KEY, WEBAUTHN_CREDENTIALS, WEBAUTHN_HASH_ALGORITHM_SHA_256,
    WEBAUTHN_RP_ENTITY_INFORMATION, WEBAUTHN_RP_ENTITY_INFORMATION_CURRENT_VERSION,
    WEBAUTHN_USER_ENTITY_INFORMATION, WEBAUTHN_USER_ENTITY_INFORMATION_CURRENT_VERSION,
    WEBAUTHN_USER_VERIFICATION_REQUIREMENT_DISCOURAGED,
    WEBAUTHN_USER_VERIFICATION_REQUIREMENT_REQUIRED,
};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::core::{Error, GUID, HRESULT, HSTRING, PCSTR, PCWSTR, s, w};

use super::{Assertion, AuthenticatorData, Challenge, NewKey, SecurityKeyError};
use crate::platform::window::ParentWindow;

/// How long the dialog waits for someone.
const PATIENCE_MS: u32 = 60_000;

/// What Windows says about a function it found: that it is one.
type Found = unsafe extern "system" fn() -> isize;
type GetAssertion = unsafe extern "system" fn(
    HWND,
    PCWSTR,
    *const WEBAUTHN_CLIENT_DATA,
    *const WEBAUTHN_AUTHENTICATOR_GET_ASSERTION_OPTIONS,
    *mut *mut WEBAUTHN_ASSERTION,
) -> HRESULT;
type FreeAssertion = unsafe extern "system" fn(*const WEBAUTHN_ASSERTION);
type MakeCredential = unsafe extern "system" fn(
    HWND,
    *const WEBAUTHN_RP_ENTITY_INFORMATION,
    *const WEBAUTHN_USER_ENTITY_INFORMATION,
    *const WEBAUTHN_COSE_CREDENTIAL_PARAMETERS,
    *const WEBAUTHN_CLIENT_DATA,
    *const WEBAUTHN_AUTHENTICATOR_MAKE_CREDENTIAL_OPTIONS,
    *mut *mut WEBAUTHN_CREDENTIAL_ATTESTATION,
) -> HRESULT;
type FreeAttestation = unsafe extern "system" fn(*const WEBAUTHN_CREDENTIAL_ATTESTATION);
type GetCancellationId = unsafe extern "system" fn(*mut GUID) -> HRESULT;
type CancelCurrentOperation = unsafe extern "system" fn(*const GUID) -> HRESULT;

/// The functions of `webauthn.dll` that are used here.
struct WebAuthn {
    get_assertion: GetAssertion,
    free_assertion: FreeAssertion,
    make_credential: MakeCredential,
    free_attestation: FreeAttestation,
    get_cancellation_id: GetCancellationId,
    cancel_current_operation: CancelCurrentOperation,
}

impl WebAuthn {
    /// Loaded on demand, because RuneDesk also runs where it does not exist, such
    /// as Windows Server 2019.
    fn get() -> Result<&'static Self, SecurityKeyError> {
        static LOADED: OnceLock<Option<WebAuthn>> = OnceLock::new();
        let loaded = LOADED.get_or_init(|| Self::load().ok());
        loaded.as_ref().ok_or_else(|| {
            SecurityKeyError::Failed("this version of Windows does not support them".to_owned())
        })
    }

    fn load() -> Result<Self, Error> {
        // SAFETY: the types above are those in webauthn.h, and the library stays
        // loaded for as long as the program runs.
        unsafe {
            let name = w!("webauthn.dll");
            let library = LoadLibraryExW(name, None, LOAD_LIBRARY_SEARCH_SYSTEM32)?;
            let find = |name: PCSTR| GetProcAddress(library, name).ok_or_else(Error::from_thread);
            use std::mem::transmute;
            Ok(Self {
                get_assertion: transmute::<Found, GetAssertion>(find(s!(
                    "WebAuthNAuthenticatorGetAssertion"
                ))?),
                free_assertion: transmute::<Found, FreeAssertion>(find(s!(
                    "WebAuthNFreeAssertion"
                ))?),
                make_credential: transmute::<Found, MakeCredential>(find(s!(
                    "WebAuthNAuthenticatorMakeCredential"
                ))?),
                free_attestation: transmute::<Found, FreeAttestation>(find(s!(
                    "WebAuthNFreeCredentialAttestation"
                ))?),
                get_cancellation_id: transmute::<Found, GetCancellationId>(find(s!(
                    "WebAuthNGetCancellationId"
                ))?),
                cancel_current_operation: transmute::<Found, CancelCurrentOperation>(find(s!(
                    "WebAuthNCancelCurrentOperation"
                ))?),
            })
        }
    }

    fn sign(
        &self,
        window: ParentWindow,
        challenge: &Challenge,
        mut cancellation: GUID,
    ) -> Result<Assertion, SecurityKeyError> {
        let application = HSTRING::from(&challenge.application);
        let client_data = client_data(&challenge.message);
        let mut keys: Vec<_> = challenge.handles.iter().map(|handle| known_key(handle)).collect();
        let options = WEBAUTHN_AUTHENTICATOR_GET_ASSERTION_OPTIONS {
            dwVersion: WEBAUTHN_AUTHENTICATOR_GET_ASSERTION_OPTIONS_VERSION_3,
            dwTimeoutMilliseconds: PATIENCE_MS,
            CredentialList: WEBAUTHN_CREDENTIALS {
                cCredentials: keys.len() as u32,
                pCredentials: keys.as_mut_ptr(),
            },
            dwUserVerificationRequirement: if challenge.verify {
                WEBAUTHN_USER_VERIFICATION_REQUIREMENT_REQUIRED
            } else {
                WEBAUTHN_USER_VERIFICATION_REQUIREMENT_DISCOURAGED
            },
            pCancellationId: &mut cancellation,
            ..Default::default()
        };
        let mut answer = std::ptr::null_mut();
        // SAFETY: everything the structures point to outlives the call. After it
        // `answer` is null or points to an assertion that is ours until it is freed.
        unsafe {
            (self.get_assertion)(
                HWND(window.0 as *mut _),
                PCWSTR(application.as_ptr()),
                &client_data,
                &options,
                &mut answer,
            )
            .ok()
            .map_err(|error| describe(&error))?;
            if answer.is_null() {
                return Err(no_answer());
            }
            let handle = bytes((*answer).Credential.pbId, (*answer).Credential.cbId);
            let data = bytes((*answer).pbAuthenticatorData, (*answer).cbAuthenticatorData);
            let signature = bytes((*answer).pbSignature, (*answer).cbSignature);
            (self.free_assertion)(answer);
            Ok(Assertion { handle, data: AuthenticatorData::new(data)?, signature })
        }
    }

    fn create(
        &self,
        window: ParentWindow,
        key: &NewKey,
        mut cancellation: GUID,
    ) -> Result<AuthenticatorData, SecurityKeyError> {
        let (application, name) = (HSTRING::from(&key.application), HSTRING::from(&key.name));
        let (application, name) = (PCWSTR(application.as_ptr()), PCWSTR(name.as_ptr()));
        let client_data = client_data(&key.message);
        let relying_party = WEBAUTHN_RP_ENTITY_INFORMATION {
            dwVersion: WEBAUTHN_RP_ENTITY_INFORMATION_CURRENT_VERSION,
            pwszId: application,
            pwszName: name,
            pwszIcon: PCWSTR::null(),
        };
        let account = WEBAUTHN_USER_ENTITY_INFORMATION {
            dwVersion: WEBAUTHN_USER_ENTITY_INFORMATION_CURRENT_VERSION,
            cbId: key.account.len() as u32,
            pbId: key.account.as_ptr().cast_mut(),
            pwszName: name,
            pwszIcon: PCWSTR::null(),
            pwszDisplayName: name,
        };
        // Windows Hello can only use the second one on some computers.
        let mut kinds = [
            WEBAUTHN_COSE_ALGORITHM_ECDSA_P256_WITH_SHA256,
            WEBAUTHN_COSE_ALGORITHM_RSASSA_PKCS1_V1_5_WITH_SHA256,
        ]
        .map(|algorithm| WEBAUTHN_COSE_CREDENTIAL_PARAMETER {
            dwVersion: WEBAUTHN_COSE_CREDENTIAL_PARAMETER_CURRENT_VERSION,
            pwszCredentialType: WEBAUTHN_CREDENTIAL_TYPE_PUBLIC_KEY,
            lAlg: algorithm,
        });
        let kinds = WEBAUTHN_COSE_CREDENTIAL_PARAMETERS {
            cCredentialParameters: kinds.len() as u32,
            pCredentialParameters: kinds.as_mut_ptr(),
        };
        let mut known: Vec<_> = key.known.iter().map(|handle| known_key_on_any(handle)).collect();
        let mut known: Vec<_> = known.iter_mut().map(std::ptr::from_mut).collect();
        let mut known = WEBAUTHN_CREDENTIAL_LIST {
            cCredentials: known.len() as u32,
            ppCredentials: known.as_mut_ptr(),
        };
        let options = WEBAUTHN_AUTHENTICATOR_MAKE_CREDENTIAL_OPTIONS {
            dwVersion: WEBAUTHN_AUTHENTICATOR_MAKE_CREDENTIAL_OPTIONS_VERSION_3,
            dwTimeoutMilliseconds: PATIENCE_MS,
            dwUserVerificationRequirement: WEBAUTHN_USER_VERIFICATION_REQUIREMENT_REQUIRED,
            dwAttestationConveyancePreference: WEBAUTHN_ATTESTATION_CONVEYANCE_PREFERENCE_NONE,
            pCancellationId: &mut cancellation,
            pExcludeCredentialList: &mut known,
            ..Default::default()
        };
        let mut answer = std::ptr::null_mut();
        // SAFETY: as above. Windows only reads what it gets as `*mut`.
        unsafe {
            (self.make_credential)(
                HWND(window.0 as *mut _),
                &relying_party,
                &account,
                &kinds,
                &client_data,
                &options,
                &mut answer,
            )
            .ok()
            .map_err(|error| describe(&error))?;
            if answer.is_null() {
                return Err(no_answer());
            }
            let data = bytes((*answer).pbAuthenticatorData, (*answer).cbAuthenticatorData);
            (self.free_attestation)(answer);
            AuthenticatorData::new(data)
        }
    }
}

/// Windows hashes the message itself. It must outlive the result, as must the
/// handles below. Windows only reads them.
fn client_data(message: &[u8]) -> WEBAUTHN_CLIENT_DATA {
    WEBAUTHN_CLIENT_DATA {
        dwVersion: WEBAUTHN_CLIENT_DATA_CURRENT_VERSION,
        cbClientDataJSON: message.len() as u32,
        pbClientDataJSON: message.as_ptr().cast_mut(),
        pwszHashAlgId: WEBAUTHN_HASH_ALGORITHM_SHA_256,
    }
}

fn known_key(handle: &[u8]) -> WEBAUTHN_CREDENTIAL {
    WEBAUTHN_CREDENTIAL {
        dwVersion: WEBAUTHN_CREDENTIAL_CURRENT_VERSION,
        cbId: handle.len() as u32,
        pbId: handle.as_ptr().cast_mut(),
        pwszCredentialType: WEBAUTHN_CREDENTIAL_TYPE_PUBLIC_KEY,
    }
}

fn known_key_on_any(handle: &[u8]) -> WEBAUTHN_CREDENTIAL_EX {
    WEBAUTHN_CREDENTIAL_EX {
        dwVersion: WEBAUTHN_CREDENTIAL_EX_CURRENT_VERSION,
        cbId: handle.len() as u32,
        pbId: handle.as_ptr().cast_mut(),
        pwszCredentialType: WEBAUTHN_CREDENTIAL_TYPE_PUBLIC_KEY,
        // However the device is connected.
        dwTransports: 0,
    }
}

fn no_answer() -> SecurityKeyError {
    SecurityKeyError::Failed("Windows gave no answer".to_owned())
}

/// # Safety
/// `start` must point to `length` bytes, unless one of them is zero.
unsafe fn bytes(start: *const u8, length: u32) -> Vec<u8> {
    if start.is_null() || length == 0 {
        return Vec::new();
    }
    // SAFETY: promised by the caller.
    unsafe { std::slice::from_raw_parts(start, length as usize) }.to_vec()
}

/// Closes the dialog once nobody waits for it any more.
struct Dialog {
    api: &'static WebAuthn,
    cancellation: GUID,
    abandoned: Arc<AtomicBool>,
    /// Held by whoever shows the dialog. Gone once that is over.
    shown: Weak<()>,
}

/// How often an abandoned dialog is told to close.
const CLOSE_AGAIN: Duration = Duration::from_millis(100);

impl Dialog {
    fn new(api: &'static WebAuthn) -> Result<Self, SecurityKeyError> {
        let mut cancellation = GUID::zeroed();
        // SAFETY: the function only writes the identifier.
        unsafe { (api.get_cancellation_id)(&mut cancellation) }
            .ok()
            .map_err(|error| describe(&error))?;
        Ok(Self { api, cancellation, abandoned: Arc::default(), shown: Weak::new() })
    }
}

impl Drop for Dialog {
    fn drop(&mut self) {
        self.abandoned.store(true, Ordering::SeqCst);
        let (cancel, cancellation) = (self.api.cancel_current_operation, self.cancellation);
        let shown = self.shown.clone();
        // A dialog that is just about to open does not hear the first call.
        let close = move || {
            while shown.strong_count() > 0 {
                // SAFETY: the function only reads the identifier. It does nothing
                // for a dialog that is not open.
                let _ = unsafe { cancel(&cancellation) };
                std::thread::sleep(CLOSE_AGAIN);
            }
        };
        if self.shown.strong_count() > 0 {
            // Without a thread, the dialog closes when its time is up.
            let _ = std::thread::Builder::new().name("close-dialog".to_owned()).spawn(close);
        }
    }
}

pub async fn sign(
    window: ParentWindow,
    challenge: Challenge,
) -> Result<Assertion, SecurityKeyError> {
    show(move |api, cancellation| api.sign(window, &challenge, cancellation)).await
}

pub async fn create(
    window: ParentWindow,
    key: NewKey,
) -> Result<AuthenticatorData, SecurityKeyError> {
    show(move |api, cancellation| api.create(window, &key, cancellation)).await
}

/// Runs something that shows a dialog, which closes when nobody waits any more.
async fn show<T: Send + 'static>(
    ask: impl FnOnce(&WebAuthn, GUID) -> Result<T, SecurityKeyError> + Send + 'static,
) -> Result<T, SecurityKeyError> {
    let api = WebAuthn::get()?;
    let mut dialog = Dialog::new(api)?;
    let (cancellation, abandoned) = (dialog.cancellation, dialog.abandoned.clone());
    let shown = Arc::new(());
    dialog.shown = Arc::downgrade(&shown);
    // The system function returns when the dialog is closed.
    let work = tokio::task::spawn_blocking(move || {
        let _shown = shown;
        if abandoned.load(Ordering::SeqCst) {
            return Err(SecurityKeyError::Canceled);
        }
        ask(api, cancellation)
    });
    work.await.map_err(|error| SecurityKeyError::Failed(error.to_string()))?
}

fn describe(error: &Error) -> SecurityKeyError {
    let code = error.code();
    if code == NTE_USER_CANCELLED || code == ERROR_CANCELLED.to_hresult() {
        SecurityKeyError::Canceled
    } else if code == ERROR_TIMEOUT.to_hresult() {
        SecurityKeyError::TimedOut
    } else if code == NTE_NOT_FOUND {
        SecurityKeyError::WrongKey
    } else if code == NTE_EXISTS {
        SecurityKeyError::AlreadyAdded
    } else if code == NTE_DEVICE_NOT_FOUND {
        SecurityKeyError::NotFound
    } else {
        SecurityKeyError::Failed(format!("{} ({:#010x})", error.message(), code.0))
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::sync::atomic::AtomicU32;
    use std::time::Instant;

    use super::*;

    static CLOSED: AtomicU32 = AtomicU32::new(0);

    /// Shows nothing, says that all went well and gives no answer.
    const SPEECHLESS: WebAuthn = {
        unsafe extern "system" fn get_assertion(
            _: HWND,
            _: PCWSTR,
            _: *const WEBAUTHN_CLIENT_DATA,
            _: *const WEBAUTHN_AUTHENTICATOR_GET_ASSERTION_OPTIONS,
            _: *mut *mut WEBAUTHN_ASSERTION,
        ) -> HRESULT {
            HRESULT(0)
        }
        unsafe extern "system" fn free_assertion(_: *const WEBAUTHN_ASSERTION) {}
        unsafe extern "system" fn make_credential(
            _: HWND,
            _: *const WEBAUTHN_RP_ENTITY_INFORMATION,
            _: *const WEBAUTHN_USER_ENTITY_INFORMATION,
            _: *const WEBAUTHN_COSE_CREDENTIAL_PARAMETERS,
            _: *const WEBAUTHN_CLIENT_DATA,
            _: *const WEBAUTHN_AUTHENTICATOR_MAKE_CREDENTIAL_OPTIONS,
            _: *mut *mut WEBAUTHN_CREDENTIAL_ATTESTATION,
        ) -> HRESULT {
            HRESULT(0)
        }
        unsafe extern "system" fn free_attestation(_: *const WEBAUTHN_CREDENTIAL_ATTESTATION) {}
        unsafe extern "system" fn get_cancellation_id(_: *mut GUID) -> HRESULT {
            HRESULT(0)
        }
        unsafe extern "system" fn cancel_current_operation(_: *const GUID) -> HRESULT {
            CLOSED.fetch_add(1, Ordering::SeqCst);
            HRESULT(0)
        }
        WebAuthn {
            get_assertion,
            free_assertion,
            make_credential,
            free_attestation,
            get_cancellation_id,
            cancel_current_operation,
        }
    };

    /// What Windows was asked for the last time.
    #[derive(Clone, Debug, Default, PartialEq)]
    struct Asked {
        window: isize,
        application: String,
        message: Vec<u8>,
        hash: String,
        handles: Vec<Vec<u8>>,
        verification: u32,
        /// The version of the options, which says how many of them count.
        version: u32,
        cancellation: u128,
        /// The names and the account of a new key, and what kinds would do.
        new: Option<([String; 3], Vec<u8>, Vec<i32>)>,
    }

    thread_local! {
        static ASKED: RefCell<Asked> = RefCell::default();
        /// How many answers were not given back.
        static KEPT: Cell<i32> = const { Cell::new(0) };
    }

    const ANSWER: [u8; 40] = [7; 40];

    /// Shows nothing, remembers what it was asked, and signs with the last key
    /// of the list.
    const OBEDIENT: WebAuthn = {
        unsafe fn client_data(data: *const WEBAUTHN_CLIENT_DATA) -> (Vec<u8>, String) {
            // SAFETY: the caller passes on what the code above it filled in.
            unsafe {
                let message = bytes((*data).pbClientDataJSON, (*data).cbClientDataJSON);
                (message, (*data).pwszHashAlgId.to_string().unwrap())
            }
        }
        unsafe extern "system" fn get_assertion(
            window: HWND,
            application: PCWSTR,
            data: *const WEBAUTHN_CLIENT_DATA,
            options: *const WEBAUTHN_AUTHENTICATOR_GET_ASSERTION_OPTIONS,
            answer: *mut *mut WEBAUTHN_ASSERTION,
        ) -> HRESULT {
            // SAFETY: as above, for everything the structures point to.
            unsafe {
                let options = &*options;
                let list = options.CredentialList;
                let list = std::slice::from_raw_parts(list.pCredentials, list.cCredentials as _);
                let (message, hash) = client_data(data);
                ASKED.set(Asked {
                    window: window.0 as isize,
                    application: application.to_string().unwrap(),
                    message,
                    hash,
                    handles: list.iter().map(|key| bytes(key.pbId, key.cbId)).collect(),
                    verification: options.dwUserVerificationRequirement,
                    version: options.dwVersion,
                    cancellation: (*options.pCancellationId).to_u128(),
                    new: None,
                });
                *answer = Box::into_raw(Box::new(WEBAUTHN_ASSERTION {
                    Credential: *list.last().unwrap(),
                    pbAuthenticatorData: ANSWER.as_ptr().cast_mut(),
                    cbAuthenticatorData: 37,
                    pbSignature: ANSWER.as_ptr().cast_mut(),
                    cbSignature: 3,
                    ..Default::default()
                }));
            }
            KEPT.set(KEPT.get() + 1);
            HRESULT(0)
        }
        unsafe extern "system" fn free_assertion(answer: *const WEBAUTHN_ASSERTION) {
            // SAFETY: it was made right above.
            drop(unsafe { Box::from_raw(answer.cast_mut()) });
            KEPT.set(KEPT.get() - 1);
        }
        unsafe extern "system" fn make_credential(
            window: HWND,
            application: *const WEBAUTHN_RP_ENTITY_INFORMATION,
            account: *const WEBAUTHN_USER_ENTITY_INFORMATION,
            kinds: *const WEBAUTHN_COSE_CREDENTIAL_PARAMETERS,
            data: *const WEBAUTHN_CLIENT_DATA,
            options: *const WEBAUTHN_AUTHENTICATOR_MAKE_CREDENTIAL_OPTIONS,
            answer: *mut *mut WEBAUTHN_CREDENTIAL_ATTESTATION,
        ) -> HRESULT {
            // SAFETY: as above.
            unsafe {
                let (application, account, options) = (&*application, &*account, &*options);
                let list = &*options.pExcludeCredentialList;
                let list = std::slice::from_raw_parts(list.ppCredentials, list.cCredentials as _);
                let (kinds, count) =
                    ((*kinds).pCredentialParameters, (*kinds).cCredentialParameters);
                let kinds = std::slice::from_raw_parts(kinds, count as usize);
                let names = [application.pwszName, account.pwszName, account.pwszDisplayName];
                let (message, hash) = client_data(data);
                ASKED.set(Asked {
                    window: window.0 as isize,
                    application: application.pwszId.to_string().unwrap(),
                    message,
                    hash,
                    handles: list.iter().map(|key| bytes((**key).pbId, (**key).cbId)).collect(),
                    verification: options.dwUserVerificationRequirement,
                    version: options.dwVersion,
                    cancellation: (*options.pCancellationId).to_u128(),
                    new: Some((
                        names.map(|name| name.to_string().unwrap()),
                        bytes(account.pbId, account.cbId),
                        kinds.iter().map(|kind| kind.lAlg).collect(),
                    )),
                });
                *answer = Box::into_raw(Box::new(WEBAUTHN_CREDENTIAL_ATTESTATION {
                    pbAuthenticatorData: ANSWER.as_ptr().cast_mut(),
                    cbAuthenticatorData: 38,
                    ..Default::default()
                }));
            }
            KEPT.set(KEPT.get() + 1);
            HRESULT(0)
        }
        unsafe extern "system" fn free_attestation(answer: *const WEBAUTHN_CREDENTIAL_ATTESTATION) {
            // SAFETY: it was made right above.
            drop(unsafe { Box::from_raw(answer.cast_mut()) });
            KEPT.set(KEPT.get() - 1);
        }
        WebAuthn { get_assertion, free_assertion, make_credential, free_attestation, ..SPEECHLESS }
    };

    #[test]
    fn windows_learns_what_to_ask_for_and_its_answer_is_read() {
        for (verify, verification) in [(true, 1), (false, 3)] {
            let challenge = Challenge {
                application: "ssh:".to_owned(),
                handles: vec![vec![5; 4], vec![6; 3]],
                message: vec![1, 2],
                verify,
            };
            let answer = OBEDIENT.sign(ParentWindow(9), &challenge, GUID::from_u128(8)).unwrap();
            assert_eq!((answer.handle, answer.signature), (vec![6; 3], vec![7; 3]));
            assert_eq!(answer.data.as_bytes(), [7; 37]);
            let expected = Asked {
                window: 9,
                application: "ssh:".to_owned(),
                message: vec![1, 2],
                hash: "SHA-256".to_owned(),
                handles: vec![vec![5; 4], vec![6; 3]],
                verification,
                version: 3,
                cancellation: 8,
                new: None,
            };
            assert_eq!(ASKED.take(), expected);
        }
        for known in [vec![vec![5; 4], vec![6; 3]], Vec::new()] {
            let key = NewKey {
                application: "runedesk.app".to_owned(),
                name: "RuneDesk".to_owned(),
                account: vec![4; 2],
                message: vec![1, 2],
                known: known.clone(),
            };
            let made = OBEDIENT.create(ParentWindow(9), &key, GUID::from_u128(8)).unwrap();
            assert_eq!(made.as_bytes(), [7; 38]);
            let names = std::array::from_fn(|_| "RuneDesk".to_owned());
            let expected = Asked {
                window: 9,
                application: "runedesk.app".to_owned(),
                message: vec![1, 2],
                hash: "SHA-256".to_owned(),
                handles: known,
                verification: 1,
                version: 3,
                cancellation: 8,
                new: Some((names, vec![4; 2], vec![-7, -257])),
            };
            assert_eq!(ASKED.take(), expected);
        }
        assert_eq!(KEPT.get(), 0);
    }

    #[test]
    fn an_abandoned_dialog_is_closed_until_it_is_gone() {
        let shown = Arc::new(());
        let mut dialog = Dialog::new(&SPEECHLESS).unwrap();
        dialog.shown = Arc::downgrade(&shown);
        drop(dialog);
        let started = Instant::now();
        // It may open only after the first call.
        while CLOSED.load(Ordering::SeqCst) < 3 {
            assert!(started.elapsed() < Duration::from_secs(5));
            std::thread::sleep(CLOSE_AGAIN / 10);
        }
        drop(shown);
        std::thread::sleep(2 * CLOSE_AGAIN);
        let closed = CLOSED.load(Ordering::SeqCst);
        std::thread::sleep(3 * CLOSE_AGAIN);
        assert_eq!(CLOSED.load(Ordering::SeqCst), closed, "nobody goes on for ever");
    }

    #[test]
    fn success_without_an_answer_is_an_error() {
        let challenge = Challenge {
            application: "ssh:".to_owned(),
            handles: vec![vec![1]],
            message: vec![2],
            verify: false,
        };
        let answer = SPEECHLESS.sign(ParentWindow(0), &challenge, GUID::zeroed());
        assert_eq!(answer, Err(no_answer()));
        let key = NewKey {
            application: "runedesk.app".to_owned(),
            name: "a".to_owned(),
            account: vec![1],
            message: vec![2],
            known: Vec::new(),
        };
        let made = SPEECHLESS.create(ParentWindow(0), &key, GUID::zeroed());
        assert_eq!(made, Err(no_answer()));
    }

    /// Shows nothing. It only proves that the functions are where this expects
    /// them on a Windows that has them.
    #[test]
    fn a_dialog_that_never_opened_can_be_abandoned() {
        let Ok(api) = WebAuthn::get() else { return };
        let first = Dialog::new(api).unwrap();
        let second = Dialog::new(api).unwrap();
        assert_ne!(first.cancellation, second.cancellation);
    }

    #[test]
    fn known_failures_have_words_of_their_own() {
        let describe = |code: HRESULT| describe(&Error::from_hresult(code));
        assert_eq!(describe(NTE_USER_CANCELLED), SecurityKeyError::Canceled);
        assert_eq!(describe(ERROR_TIMEOUT.to_hresult()), SecurityKeyError::TimedOut);
        assert_eq!(describe(NTE_NOT_FOUND), SecurityKeyError::WrongKey);
        assert_eq!(describe(NTE_EXISTS), SecurityKeyError::AlreadyAdded);
        assert!(matches!(describe(HRESULT(-1)), SecurityKeyError::Failed(_)));
    }
}
