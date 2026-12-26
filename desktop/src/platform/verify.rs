//! Asking the operating system to confirm who is at the keyboard.
//!
//! This is separate from storage: it decides whether RuneDesk may show or use a
//! saved secret, not how that secret is protected on disk.

#[cfg(target_os = "android")]
pub use super::phone::{can_verify, verify};
use super::window::ParentWindow;

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum VerifyError {
    #[error("Verification was canceled.")]
    Canceled,
    #[error("Verification failed.")]
    Refused,
    /// It did not work this time, which says nothing about the next.
    #[error("{0}")]
    NotNow(String),
    /// Nobody can be verified until something on this computer changes.
    #[error("{0}")]
    Unavailable(String),
}

/// Shows the system prompt and waits for an answer. Never call this from the
/// thread that draws the window.
pub type Verify = fn(ParentWindow, &str) -> Result<(), VerifyError>;

/// Finds out without a prompt whether [`Verify`] could succeed here. It may
/// take a moment, so it does not belong on the drawing thread either.
pub type CanVerify = fn() -> Result<(), VerifyError>;

#[cfg(windows)]
fn unavailable(error: windows::core::Error) -> VerifyError {
    VerifyError::Unavailable(error.message())
}

#[cfg(windows)]
pub fn can_verify() -> Result<(), VerifyError> {
    use windows::Security::Credentials::UI::{
        UserConsentVerifier, UserConsentVerifierAvailability as Availability,
    };
    let availability = UserConsentVerifier::CheckAvailabilityAsync()
        .and_then(|operation| operation.join())
        .map_err(unavailable)?;
    let reason = match availability {
        Availability::Available | Availability::DeviceBusy => return Ok(()),
        Availability::DisabledByPolicy => "Windows Hello is turned off by a policy.",
        _ => "Set up a Windows Hello PIN in Windows Settings to verify it is you.",
    };
    Err(VerifyError::Unavailable(reason.to_owned()))
}

#[cfg(windows)]
pub fn verify(window: ParentWindow, reason: &str) -> Result<(), VerifyError> {
    use windows::Security::Credentials::UI::{
        UserConsentVerificationResult as Outcome, UserConsentVerifier,
    };
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::WinRT::IUserConsentVerifierInterop;
    use windows::core::{HSTRING, factory};
    use windows_future::IAsyncOperation;

    can_verify()?;
    let not_now = |reason: String| {
        VerifyError::NotNow(format!("Windows Hello is not available right now. {reason}"))
    };
    let failed = |error: windows::core::Error| not_now(error.message());
    let interop: IUserConsentVerifierInterop =
        factory::<UserConsentVerifier, _>().map_err(failed)?;
    let window = HWND(window.0 as *mut _);
    // SAFETY: the handle is only used to place the prompt. Windows rejects one
    // that no longer names a window.
    let operation: IAsyncOperation<Outcome> =
        unsafe { interop.RequestVerificationForWindowAsync(window, &HSTRING::from(reason)) }
            .map_err(failed)?;
    match operation.join().map_err(failed)? {
        Outcome::Verified => Ok(()),
        Outcome::Canceled => Err(VerifyError::Canceled),
        Outcome::RetriesExhausted => Err(VerifyError::Refused),
        // It said a moment ago that it could.
        _ => Err(not_now("Try again.".to_owned())),
    }
}

/// polkit asks with the desktop's own dialog. The action ships with the
/// packages, so a portable copy reports that it is missing.
#[cfg(target_os = "linux")]
pub fn verify(_window: ParentWindow, _reason: &str) -> Result<(), VerifyError> {
    can_verify()?;
    let (code, message) = pkcheck(&["--allow-user-interaction"])?;
    interpret_answer(code, &message)
}

#[cfg(target_os = "linux")]
pub fn can_verify() -> Result<(), VerifyError> {
    let (code, message) = pkcheck(&[])?;
    interpret_probe(code, &message)
}

#[cfg(target_os = "linux")]
fn pkcheck(options: &[&str]) -> Result<(Option<i32>, String), VerifyError> {
    const ACTION: &str = "app.runedesk.desktop.unlock";
    let output = std::process::Command::new("pkcheck")
        .args(["--action-id", ACTION])
        .args(options)
        .args(["--process", &std::process::id().to_string()])
        .output()
        .map_err(|error| VerifyError::Unavailable(format!("polkit is not available: {error}")))?;
    Ok((output.status.code(), String::from_utf8_lossy(&output.stderr).into_owned()))
}

/// What pkcheck says when it may not ask anyone. Exit codes are documented in
/// pkcheck(1).
#[cfg(any(target_os = "linux", test))]
fn interpret_probe(code: Option<i32>, message: &str) -> Result<(), VerifyError> {
    let reason = match code {
        // It would have to ask.
        Some(0 | 2) => return Ok(()),
        _ if message.contains("is not registered") => {
            "This portable copy cannot verify you, because its polkit action is not installed. \
             Install a RuneDesk package to unlock saved secrets."
                .to_owned()
        }
        Some(1) => "polkit does not let anyone verify themselves in this session.".to_owned(),
        _ => polkit_failed(message),
    };
    Err(VerifyError::Unavailable(reason))
}

/// What pkcheck says when it may ask, after [`interpret_probe`] found that it
/// could.
#[cfg(any(target_os = "linux", test))]
fn interpret_answer(code: Option<i32>, message: &str) -> Result<(), VerifyError> {
    match code {
        Some(0) => Ok(()),
        Some(1) => Err(VerifyError::Refused),
        Some(2) => Err(VerifyError::Unavailable(
            "No polkit authentication agent is running in this session.".to_owned(),
        )),
        Some(3) => Err(VerifyError::Canceled),
        _ => Err(VerifyError::NotNow(polkit_failed(message))),
    }
}

#[cfg(any(target_os = "linux", test))]
fn polkit_failed(message: &str) -> String {
    format!("polkit failed: {}", message.trim())
}

/// macOS asks for a finger where there is a reader, and for the password of the account
/// otherwise. iOS does the same with a face and the passcode. The dialog belongs to no
/// window.
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub fn verify(_window: ParentWindow, reason: &str) -> Result<(), VerifyError> {
    use block2::RcBlock;
    use objc2::runtime::Bool;
    use objc2_foundation::{NSError, NSString};
    use objc2_local_authentication::{LAContext, LAPolicy};

    can_verify()?;
    // On a Mac it ends the sentence "RuneDesk is trying to …".
    let mut letters = reason.chars();
    let reason: String = if cfg!(target_os = "macos") {
        letters.next().into_iter().flat_map(char::to_lowercase).chain(letters).collect()
    } else {
        letters.collect()
    };
    let (answer, answered) = std::sync::mpsc::channel();
    let reply = RcBlock::new(move |is_verified: Bool, error: *mut NSError| {
        let result = if is_verified.as_bool() {
            Ok(())
        } else {
            // SAFETY: macOS passes an error that is valid for this call, or none.
            Err(unsafe { error.as_ref() }.map_or(VerifyError::Refused, refusal))
        };
        // Nobody waits for it any more if the thread is gone.
        let _ = answer.send(result);
    });
    // SAFETY: the context lives until the answer is here, and the block holds nothing that
    // belongs to this thread.
    let context = unsafe { LAContext::new() };
    unsafe {
        context.evaluatePolicy_localizedReason_reply(
            LAPolicy::DeviceOwnerAuthentication,
            &NSString::from_str(&reason),
            &reply,
        );
    }
    answered.recv().unwrap_or(Err(VerifyError::Refused))
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub fn can_verify() -> Result<(), VerifyError> {
    use objc2_local_authentication::{LAContext, LAPolicy};

    // SAFETY: it only asks, and shows nothing.
    let answer =
        unsafe { LAContext::new().canEvaluatePolicy_error(LAPolicy::DeviceOwnerAuthentication) };
    answer.map_err(|error| refusal(&error))
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn refusal(error: &objc2_foundation::NSError) -> VerifyError {
    interpret_refusal(error.code(), &error.localizedDescription().to_string())
}

/// What macOS and iOS say when they did not verify anyone. The codes are those of `LAError`.
#[cfg(any(target_os = "macos", target_os = "ios", test))]
fn interpret_refusal(code: isize, message: &str) -> VerifyError {
    match code {
        -1 => VerifyError::Refused,
        // By the person, by the system because another window came to the front, or by us.
        -2 | -4 | -9 => VerifyError::Canceled,
        -5 if cfg!(target_os = "ios") => VerifyError::Unavailable(
            "Set a passcode in the settings of this device to verify it is you.".to_owned(),
        ),
        -5 => VerifyError::Unavailable(
            "Give your account on this Mac a password to verify it is you.".to_owned(),
        ),
        _ => {
            let system = if cfg!(target_os = "ios") { "iOS" } else { "macOS" };
            VerifyError::NotNow(format!("{system} could not verify you: {message}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_clean_polkit_success_counts() {
        assert_eq!(interpret_answer(Some(0), ""), Ok(()));
        assert_eq!(interpret_answer(Some(1), "Not authorized."), Err(VerifyError::Refused));
        assert_eq!(interpret_answer(Some(3), "dismissed"), Err(VerifyError::Canceled));
        let no_agent = interpret_answer(Some(2), "");
        assert!(matches!(no_agent, Err(VerifyError::Unavailable(_))), "{no_agent:?}");
        // These may work the next time, so they are no reason to do without.
        for code in [Some(127), None] {
            let result = interpret_answer(code, "Timeout was reached");
            assert!(matches!(result, Err(VerifyError::NotNow(_))), "{code:?}: {result:?}");
        }
    }

    #[test]
    fn polkit_can_verify_people_unless_it_says_otherwise() {
        for code in [0, 2] {
            assert_eq!(interpret_probe(Some(code), ""), Ok(()));
        }
        let reason = |code, message| interpret_probe(code, message).unwrap_err().to_string();
        let missing = "Error checking for authorization: Action app.x is not registered";
        for code in [Some(1), Some(127), None] {
            assert!(reason(code, missing).contains("portable copy"), "{code:?}");
        }
        assert!(reason(Some(1), "Not authorized.").contains("in this session"));
        assert_eq!(reason(Some(127), "no bus\n"), "polkit failed: no bus");
    }

    #[test]
    fn only_a_mac_without_a_password_can_never_verify_anyone() {
        assert_eq!(interpret_refusal(-1, ""), VerifyError::Refused);
        for canceled in [-2, -4, -9] {
            assert_eq!(interpret_refusal(canceled, ""), VerifyError::Canceled);
        }
        assert!(matches!(interpret_refusal(-5, ""), VerifyError::Unavailable(_)));
        let busy = interpret_refusal(-1004, "No windows.");
        assert_eq!(busy, VerifyError::NotNow("macOS could not verify you: No windows.".to_owned()));
    }
}
