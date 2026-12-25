//! Why a remote desktop did not come up, in words that say what to do about it.

use std::error::Error;
use std::io;

use ironrdp_connector::{ConnectorError, ConnectorErrorKind};
use ironrdp_pdu::nego::FailureCode;
use ironrdp_pdu::rdp::server_error_info::{ErrorInfo, ProtocolIndependentCode};

use crate::screen::ScreenSize;

#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    /// Another password can help.
    Password(&'static str),
    /// What arrived made no sense. Another try can help.
    Garbled(String),
    Other(String),
}

impl Failure {
    /// `address` is `host:port`.
    pub fn of(error: &ConnectorError, address: &str) -> Self {
        let other = |reason: &str| Self::Other(reason.to_owned());
        match error.kind() {
            ConnectorErrorKind::Credssp(error) => match error.nstatus {
                Some(status) => sign_in(status.0),
                None => Self::Other(format!("Signing in failed: {}", error.description)),
            },
            ConnectorErrorKind::AccessDenied => {
                other("The server does not let this account use its desktop remotely.")
            }
            ConnectorErrorKind::Negotiation(failure) => match failure.code() {
                FailureCode::SSL_NOT_ALLOWED_BY_SERVER | FailureCode::SSL_CERT_NOT_ON_SERVER => {
                    other(
                        "The server only offers connections without proper encryption. RuneDesk \
                         does not use those.",
                    )
                }
                _ => Self::Other(format!("The server refused the connection: {failure}.")),
            },
            _ => match io_cause(error) {
                Some(cause) => {
                    let reason = crate::dial::reason(cause);
                    let reason = format!("Could not reach {address}: {reason}");
                    let is_garbled = cause.kind() == io::ErrorKind::InvalidData;
                    if is_garbled { Self::Garbled(reason) } else { Self::Other(reason) }
                }
                None => Self::Other(format!("The remote desktop failed: {}", error.report())),
            },
        }
    }
}

/// What a status of Windows means for someone who signs in.
fn sign_in(status: u32) -> Failure {
    Failure::Other(match status {
        // An unknown name, a wrong password, or either.
        0xC000_0064 | 0xC000_006A | 0xC000_006D => {
            return Failure::Password("The server did not accept that name and password.");
        }
        0xC000_006E => "The server does not let this account sign in like this. An account \
                        without a password cannot be used remotely."
            .to_owned(),
        0xC000_006F => "This account may not sign in at this time of day.".to_owned(),
        0xC000_0070 => "This account may not sign in from this computer.".to_owned(),
        0xC000_0071 | 0xC000_0224 => {
            "The password has expired. Change it on the server first.".to_owned()
        }
        0xC000_0072 => "This account is disabled.".to_owned(),
        0xC000_0234 => "This account is locked, often after too many wrong passwords. Wait or \
                        ask whoever runs the server."
            .to_owned(),
        0xC000_015B => "The server does not let this account use its desktop remotely.".to_owned(),
        0xC000_005E => "The server cannot reach the computer that checks its accounts.".to_owned(),
        0xC000_0133 => "The clocks of the server and its domain differ too much.".to_owned(),
        status => format!("The server refused the sign-in (status 0x{status:08X})."),
    })
}

/// Farms do this. `target` is `host:port`.
pub fn redirected(target: &str) -> String {
    format!(
        "This server sends people on to another computer, {target}. RuneDesk cannot follow. If \
         you can reach that computer yourself, add a session for it."
    )
}

pub fn too_large(size: ScreenSize) -> String {
    let ScreenSize { width, height } = size;
    format!("The desktop has {width} × {height} pixels, which is more than RuneDesk can show.")
}

/// Why the server ended a session, or would not start one.
pub fn farewell(info: ErrorInfo) -> String {
    use ProtocolIndependentCode::*;
    let ErrorInfo::ProtocolIndependentCode(code) = info else {
        return format!("The server ended the session: {}.", info.description());
    };
    match code {
        LogoffByUser | RpcInitiatedLogoff => "The account was signed out.",
        RpcInitiatedDisconnect | RpcInitiatedDisconnectByuser => {
            "Someone disconnected the session on the server."
        }
        IdleTimeout => "Nobody used the session for too long, so the server ended it.",
        LogonTimeout => "The session reached the time limit of the server.",
        DisconnectedByOtherconnection => "Someone connected to this session from elsewhere.",
        OutOfMemory => "The server has no memory left.",
        ServerDeniedConnection => "The server refused the connection.",
        ServerInsufficientPrivileges => {
            "The server does not let this account use its desktop remotely."
        }
        ServerFreshCredentialsRequired => "The server accepts no saved passwords.",
        ServerShutdown => "The server is shutting down.",
        ServerReboot => "The server is restarting.",
        SessionLocked => "The session was locked, so the server ended the connection.",
        other => return format!("The server ended the session: {}.", other.description()),
    }
    .to_owned()
}

/// What the network said, if that is where it went wrong.
pub fn io_reason(error: &(dyn Error + 'static)) -> Option<String> {
    io_cause(error).map(crate::dial::reason)
}

fn io_cause<'a>(error: &'a (dyn Error + 'static)) -> Option<&'a io::Error> {
    let mut cause = Some(error);
    while let Some(error) = cause {
        if let Some(error) = error.downcast_ref::<io::Error>() {
            return Some(error);
        }
        cause = error.source();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_wrong_name_or_password_asks_for_another() {
        for status in [0xC000_0064, 0xC000_006A, 0xC000_006D] {
            assert!(matches!(sign_in(status), Failure::Password(_)), "{status:x}");
        }
        for (status, word) in [
            (0xC000_0234, "locked"),
            (0xC000_0072, "disabled"),
            (0xC000_0071, "expired"),
            (0xC000_0224, "expired"),
            (0xC000_015B, "remotely"),
            (0xC00A_0037, "0xC00A0037"),
        ] {
            let Failure::Other(reason) = sign_in(status) else { panic!("{status:x}") };
            assert!(reason.contains(word), "{reason}");
        }
    }
}
