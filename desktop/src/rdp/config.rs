//! What a profile asks of the RDP client.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use ironrdp_client::config::{ClipboardType, Config, ConfigBuilder, Destination};
use ironrdp_pdu::rdp::capability_sets::MajorPlatformType;
use parking_lot::Mutex;

use super::READY_WITHIN;
use super::devices::with_devices;
use crate::model::SessionFields;
use crate::screen::Layout;
use crate::vault::Secret;

/// How long one of several addresses may take. The system asks again after one,
/// three and seven seconds.
const ANSWERS_WITHIN: Duration = Duration::from_secs(8);

/// Who signs in.
#[derive(Debug, PartialEq, Eq)]
pub struct Account {
    pub user: String,
    pub domain: Option<String>,
}

impl Account {
    /// `None` without a name. The domain can be a field of its own or stand in
    /// front of the name, as in `CORP\ana`.
    pub fn of(fields: &SessionFields) -> Option<Self> {
        let filled = |text: &str| Some(text.trim().to_owned()).filter(|text| !text.is_empty());
        let user = filled(fields.username.as_deref()?)?;
        let domain = fields.domain().and_then(filled);
        Some(match (domain, user.split_once('\\')) {
            (None, Some((domain, user))) if !domain.is_empty() && !user.is_empty() => {
                Self { user: user.to_owned(), domain: Some(domain.to_owned()) }
            }
            (domain, _) => Self { user, domain },
        })
    }
}

/// Lets a server through if its certificate is valid or somebody trusts it.
#[derive(Clone, Default)]
pub struct Gate {
    trusted: Vec<Vec<u8>>,
    /// The certificate that was held back last.
    held: Arc<Mutex<Option<Vec<u8>>>>,
}

impl Gate {
    pub fn trust(&mut self, certificate: Vec<u8>) {
        self.trusted.push(certificate);
    }

    /// The certificate that somebody has to decide about.
    pub fn held(&self) -> Option<Vec<u8>> {
        self.held.lock().take()
    }

    /// The client only asks about certificates that are not valid by themselves.
    fn lets_through(&self, certificate: &[u8]) -> bool {
        let trusted = self.trusted.iter().any(|trusted| trusted == certificate);
        if !trusted {
            *self.held.lock() = Some(certificate.to_vec());
        }
        trusted
    }
}

/// Which server this is, and where to reach it.
#[derive(Clone, Copy)]
pub struct Place<'a> {
    /// `host:port`. The certificate has to be for this one, whatever is in between.
    pub address: &'a str,
    /// Where to connect instead, if the way there leads through jump hosts.
    pub relay: Option<SocketAddr>,
}

/// Everything the client has to know before it connects. `keyboard` is a layout as
/// Windows numbers them.
pub fn config(
    place: Place,
    fields: &SessionFields,
    account: &Account,
    password: &Secret,
    layout: Layout,
    keyboard: u32,
    gate: &Gate,
) -> Result<Config, String> {
    let failed = |error| format!("This session cannot be opened: {error:#}");
    // The client has 16 and 32 bits only. Servers draw the same with 24 and 32.
    let depth = fields.rdp.as_ref().and_then(|rdp| rdp.color_depth);
    let platform = if cfg!(windows) { MajorPlatformType::WINDOWS } else { MajorPlatformType::UNIX };
    let clipboard =
        if fields.shares_clipboard() { ClipboardType::Enable } else { ClipboardType::Disable };
    let destination = Destination::new(place.address).map_err(failed)?;
    let (gate, here) = (gate.clone(), destination.to_string());
    let mut builder = ConfigBuilder::new()
        .with_destination(destination)
        .with_username(&account.user)
        .with_password(password.expose())
        // Without network level authentication the server still gets it, but would
        // ask again.
        .with_autologon(true)
        .with_certificate_validation_callback(Arc::new(move |certificate, address, _| {
            // The server can name another one, which nobody has agreed to.
            address == here && gate.lets_through(certificate)
        }))
        .with_tcp_connect_attempt_timeout(ANSWERS_WITHIN)
        // The attempt has a time limit of its own, which ends sooner.
        .with_connection_timeout(READY_WITHIN)
        // The name of this computer is nobody's business.
        .with_client_name("RuneDesk")
        .with_client_build(1)
        .with_client_dir("C:\\Windows\\System32\\mstscax.dll")
        .with_platform(platform)
        .with_color_depth(if depth == Some(16) { 16 } else { 32 })
        .with_desktop_width(layout.size.width)
        .with_desktop_height(layout.size.height)
        .with_desktop_scale_factor(layout.scale)
        // Servers ignore the scale above without this one.
        .with_device_scale_factor(100)
        .with_keyboard_layout(keyboard)
        .with_clipboard(clipboard)
        // It would open a channel for devices without a limit, also if there are none.
        .with_rdpdr(false);
    if let Some(domain) = &account.domain {
        builder = builder.with_domain(domain);
    }
    if let Some(relay) = place.relay {
        let relay = Destination::from_parts(relay.ip().to_string(), relay.port());
        builder = builder.with_initial_tcp_destination(relay);
    }
    // The desktop then comes the way it does on Linux.
    #[cfg(windows)]
    if !crate::platform::video::has_media_foundation() {
        builder = builder.with_h264_decoder(None);
    }
    let builder = with_devices(builder, fields.plays_sound(), fields.shared_folder())?;
    builder.build().map_err(failed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Protocol, RdpOptions, SessionDraft};

    const DESK: Place<'static> = Place { address: "desk:3389", relay: None };

    fn fields(username: &str, domain: Option<&str>) -> SessionFields {
        let mut draft = SessionDraft::new();
        draft.set_protocol(Protocol::Rdp);
        let domain = domain.map(str::to_owned);
        let rdp = Some(RdpOptions { domain, ..RdpOptions::default() });
        SessionFields { username: Some(username.to_owned()), rdp, ..draft.fields }
    }

    #[test]
    fn a_domain_is_a_field_or_stands_before_the_name() {
        for (username, domain, user, expected) in [
            ("ana", None, "ana", None),
            (" ana ", Some(" CORP "), "ana", Some("CORP")),
            ("CORP\\ana", None, "ana", Some("CORP")),
            (".\\ana", None, "ana", Some(".")),
            // The server finds the domain of these itself.
            ("ana@corp.example", None, "ana@corp.example", None),
            // The field was filled in for a reason.
            ("CORP\\ana", Some("LAB"), "CORP\\ana", Some("LAB")),
            ("\\ana", None, "\\ana", None),
        ] {
            let account = Account::of(&fields(username, domain)).unwrap();
            let expected = Account { user: user.to_owned(), domain: expected.map(str::to_owned) };
            assert_eq!(account, expected, "{username} {domain:?}");
        }
        assert_eq!(Account::of(&fields("  ", None)), None);
    }

    #[test]
    fn the_server_hears_of_the_domain() {
        for (domain, expected) in [(None, None), (Some("CORP"), Some("CORP"))] {
            let fields = fields("ana", domain);
            let account = Account::of(&fields).unwrap();
            let password = Secret::new("synthetic".to_owned());
            let (layout, gate) = (Layout::default(), Gate::default());
            let config = config(DESK, &fields, &account, &password, layout, 0, &gate).unwrap();
            assert_eq!(config.connector().domain.as_deref(), expected);
        }
    }

    #[test]
    fn an_old_choice_to_ignore_certificates_changes_nothing() {
        let mut fields = fields("ana", None);
        fields.rdp.as_mut().unwrap().ignore_cert = Some(true);
        let account = Account::of(&fields).unwrap();
        let password = Secret::new("synthetic".to_owned());
        let gate = Gate::default();
        let layout = Layout::default();
        let config = config(DESK, &fields, &account, &password, layout, 0, &gate).unwrap();
        let lets_through = config.certificate_validation_callback().unwrap();
        assert!(!lets_through(b"a certificate", "desk:3389", "nobody vouches for it"));
        assert_eq!(gate.held(), Some(b"a certificate".to_vec()));
    }

    #[test]
    fn trust_is_for_one_address() {
        let fields = fields("ana", None);
        let account = Account::of(&fields).unwrap();
        let password = Secret::new("synthetic".to_owned());
        let layout = Layout::default();
        let relay = Some(([127, 0, 0, 1], 50_000).into());
        for (place, others) in [
            (DESK, ["desk:3390", "desk.example:3389"]),
            (Place { address: "[::1]:3389", ..DESK }, ["[::2]:3389", "desk:3389"]),
            (Place { relay, ..DESK }, ["127.0.0.1:50000", "desk:50000"]),
        ] {
            let mut gate = Gate::default();
            gate.trust(b"trusted".to_vec());
            let config = config(place, &fields, &account, &password, layout, 0, &gate).unwrap();
            let lets_through = config.certificate_validation_callback().unwrap();
            assert!(lets_through(b"trusted", &config.destination().to_string(), ""));
            for other in others {
                assert!(!lets_through(b"trusted", other, ""), "{other}");
                assert!(!lets_through(b"unknown", other, ""), "{other}");
            }
            assert_eq!(gate.held(), None, "nobody is asked about another computer");
        }
    }
}
