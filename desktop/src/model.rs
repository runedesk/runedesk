//! Saved profiles, credentials and settings, with their validation rules.
//!
//! Nothing here knows about the screen, the database or the network.

use std::fmt;
use std::net::{IpAddr, Ipv6Addr};

use serde::{Deserialize, Serialize};

use crate::working_directory;

/// Milliseconds since the Unix epoch, the unit v1 profiles already use.
pub type Millis = i64;

macro_rules! string_id {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            /// A fresh, time-ordered identifier.
            pub fn generate() -> Self {
                Self(ulid::Ulid::new().to_string())
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl From<String> for $name {
            fn from(id: String) -> Self {
                Self(id)
            }
        }

        impl From<&str> for $name {
            fn from(id: &str) -> Self {
                Self(id.to_owned())
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

string_id!(
    /// A saved profile. Imported v1 identifiers are kept as they are.
    SessionId
);
string_id!(
    /// A saved credential's metadata. Never the secret itself.
    CredentialId
);
string_id!(
    /// A port forward that is saved with a session.
    ForwardId
);

/// Something that unlocks RuneDesk: a security key, or a passkey kept elsewhere.
/// Nothing in it is secret.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Passkey {
    /// What the person calls it.
    pub name: String,
    /// What the device needs to find its key again.
    pub handle: Vec<u8>,
    /// As COSE writes it.
    pub public_key: Vec<u8>,
    pub created_at: Millis,
}

/// Declares an enum stored as a fixed string, with one table for both directions.
macro_rules! stored_enum {
    ($(#[$doc:meta])* $name:ident { $($variant:ident = $text:literal),+ $(,)? }) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub enum $name {
            $(#[serde(rename = $text)] $variant),+
        }

        impl $name {
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];

            pub fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $text),+
                }
            }

            pub fn parse(text: &str) -> Option<Self> {
                Self::ALL.iter().copied().find(|value| value.as_str() == text)
            }
        }
    };
}

stored_enum!(
    /// How a session gets to what it shows. `Local` is a terminal on this computer.
    Protocol { Ssh = "SSH", Rdp = "RDP", Sftp = "SFTP", Local = "Local" }
);
stored_enum!(AuthMethod { Password = "password", Key = "key", Credential = "credential" });
stored_enum!(CredentialKind {
    Password = "password",
    Key = "key",
    Windows = "windows",
    Token = "token",
});
stored_enum!(Accent { Purple = "purple", Violet = "violet", Cyan = "cyan", Ember = "ember" });
stored_enum!(Theme { Dark = "dark", Light = "light", System = "system" });
stored_enum!(ForwardDirection { Local = "local", Remote = "remote" });

impl Protocol {
    pub fn default_port(self) -> u16 {
        match self {
            Self::Ssh | Self::Sftp => 22,
            Self::Rdp => 3389,
            Self::Local => 0,
        }
    }

    /// Whether an open session is a terminal.
    pub fn has_terminal(self) -> bool {
        matches!(self, Self::Ssh | Self::Local)
    }

    pub fn auth_methods(self) -> &'static [AuthMethod] {
        match self {
            Self::Ssh | Self::Sftp => {
                &[AuthMethod::Password, AuthMethod::Key, AuthMethod::Credential]
            }
            Self::Rdp => &[AuthMethod::Password, AuthMethod::Credential],
            // Nobody signs in there, and this is what asks for nothing else.
            Self::Local => &[AuthMethod::Password],
        }
    }

    /// Whether a saved credential of this kind can sign in over this protocol.
    pub fn accepts(self, kind: CredentialKind) -> bool {
        match self {
            Self::Ssh | Self::Sftp => true,
            Self::Rdp => matches!(kind, CredentialKind::Password | CredentialKind::Windows),
            Self::Local => false,
        }
    }
}

/// A port forward that is saved with a session. Saving it opens nothing: it
/// runs on one connection, from when someone starts it there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForwardRule {
    pub id: ForwardId,
    pub name: Option<String>,
    pub direction: ForwardDirection,
    /// Where it listens: on this computer, or on the server for a remote one.
    pub bind_address: String,
    pub bind_port: u16,
    /// Where it leads. The other side looks this name up.
    pub dest_host: String,
    pub dest_port: u16,
}

impl ForwardRule {
    pub fn listens_at(&self) -> String {
        host_port(&self.bind_address, self.bind_port)
    }

    pub fn leads_to(&self) -> String {
        host_port(&self.dest_host, self.dest_port)
    }

    /// Whether other computers can use it too.
    pub fn is_exposed(&self) -> bool {
        is_exposed(&self.bind_address)
    }
}

/// Whether other computers can reach something that listens here.
fn is_exposed(bind_address: &str) -> bool {
    bind_address.parse().is_ok_and(|address: IpAddr| !address.is_loopback())
}

/// Forwards listen on the loopback address unless someone says otherwise.
pub const LOOPBACK: &str = "127.0.0.1";

/// Where a forward listens, or what is wrong with that.
pub fn parse_bind_address(text: &str) -> Result<String, &'static str> {
    let address = text.trim();
    let address = address.strip_prefix('[').and_then(|it| it.strip_suffix(']')).unwrap_or(address);
    if address.is_empty() || address.eq_ignore_ascii_case("localhost") {
        return Ok(LOOPBACK.to_owned());
    }
    match address.parse::<IpAddr>() {
        Ok(address) => Ok(address.to_string()),
        Err(_) => Err("Enter an IP address, such as 127.0.0.1."),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ForwardField {
    BindAddress,
    BindPort,
    DestHost,
    DestPort,
}

/// What the form for a forward holds while someone types.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForwardDraft {
    pub name: String,
    pub direction: ForwardDirection,
    pub bind_address: String,
    pub bind_port: String,
    pub dest_host: String,
    pub dest_port: String,
}

impl Default for ForwardDraft {
    fn default() -> Self {
        Self {
            name: String::new(),
            direction: ForwardDirection::Local,
            bind_address: LOOPBACK.to_owned(),
            bind_port: String::new(),
            dest_host: "localhost".to_owned(),
            dest_port: String::new(),
        }
    }
}

impl From<&ForwardRule> for ForwardDraft {
    fn from(rule: &ForwardRule) -> Self {
        Self {
            name: rule.name.clone().unwrap_or_default(),
            direction: rule.direction,
            bind_address: rule.bind_address.clone(),
            bind_port: rule.bind_port.to_string(),
            dest_host: rule.dest_host.clone(),
            dest_port: rule.dest_port.to_string(),
        }
    }
}

impl ForwardDraft {
    /// The rule this describes, or what has to be fixed first, in the order of
    /// the form.
    pub fn finish(&self, id: ForwardId) -> Result<ForwardRule, Vec<(ForwardField, &'static str)>> {
        let bind_address = parse_bind_address(&self.bind_address);
        let bind_port = parse_port(&self.bind_port).ok_or(BAD_PORT);
        let dest_host = parse_host(&self.dest_host);
        let dest_port = parse_port(&self.dest_port).ok_or(BAD_PORT);
        match (bind_address, bind_port, dest_host, dest_port) {
            (Ok(bind_address), Ok(bind_port), Ok(dest_host), Ok(dest_port)) => Ok(ForwardRule {
                id,
                name: non_blank(Some(self.name.clone())),
                direction: self.direction,
                bind_address,
                bind_port,
                dest_host,
                dest_port,
            }),
            (bind_address, bind_port, dest_host, dest_port) => {
                let problems = [
                    (ForwardField::BindAddress, bind_address.err()),
                    (ForwardField::BindPort, bind_port.err()),
                    (ForwardField::DestHost, dest_host.err()),
                    (ForwardField::DestPort, dest_port.err()),
                ];
                let found = |(field, problem): (_, Option<_>)| Some((field, problem?));
                Err(problems.into_iter().filter_map(found).collect())
            }
        }
    }

    /// Whether other computers could use it too.
    pub fn is_exposed(&self) -> bool {
        parse_bind_address(&self.bind_address).is_ok_and(|address| is_exposed(&address))
    }
}

/// Every option v1 stored, including the ones no native feature reads yet, so
/// importing and saving a profile never loses a setting.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SshOptions {
    pub key_path: Option<String>,
    pub startup_command: Option<String>,
    pub sftp_enabled: Option<bool>,
    pub agent_forward: Option<bool>,
    pub x11_forward: Option<bool>,
    pub terminal_profile: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RdpOptions {
    pub screen: Option<String>,
    pub fullscreen: Option<bool>,
    pub multimon: Option<bool>,
    pub color_depth: Option<u8>,
    pub clipboard: Option<bool>,
    pub audio: Option<bool>,
    /// The one on this computer that the server may use. RuneDesk 0.1 had no such
    /// thing. It shared every drive together with the clipboard.
    pub shared_folder: Option<String>,
    pub ignore_cert: Option<bool>,
    pub domain: Option<String>,
    pub reconnect: Option<bool>,
}

/// The fields a person can edit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionFields {
    pub name: String,
    pub protocol: Protocol,
    pub host: String,
    pub port: u16,
    /// Absent only on imported profiles that still need completing.
    pub username: Option<String>,
    pub auth_method: AuthMethod,
    pub credential_id: Option<CredentialId>,
    pub folder: Option<String>,
    pub tags: Vec<String>,
    pub notes: Option<String>,
    pub favorite: bool,
    pub ssh: Option<SshOptions>,
    pub rdp: Option<RdpOptions>,
    /// The command line that a terminal on this computer runs in place of the usual
    /// shell.
    pub program: Option<String>,
    /// Where the shell or program starts, on the server or on this computer.
    pub working_directory: Option<String>,
    /// The saved SSH session whose server is the jump host for this one. That one can
    /// have a jump host as well.
    pub through: Option<SessionId>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session {
    pub id: SessionId,
    pub fields: SessionFields,
    /// Not among the fields, because the form of a session does not have them.
    pub forwards: Vec<ForwardRule>,
    pub last_used_at: Option<Millis>,
    pub created_at: Millis,
    pub updated_at: Millis,
    /// Set when an import found a reference to a credential that no longer exists.
    pub missing_credential: Option<CredentialId>,
}

pub(crate) const THIS_COMPUTER: &str = "this-computer";

/// What a terminal on this computer is called that nobody saved as a session.
pub const LOCAL_TERMINAL: &str = "Local terminal";

impl Session {
    /// The usual shell of this computer, to open without saving anything.
    pub fn local_terminal() -> Self {
        let mut fields = SessionDraft::new().fields;
        fields.name = LOCAL_TERMINAL.to_owned();
        fields.protocol = Protocol::Local;
        Self {
            id: THIS_COMPUTER.into(),
            fields,
            forwards: Vec::new(),
            last_used_at: None,
            created_at: 0,
            updated_at: 0,
            missing_credential: None,
        }
    }
}

impl SessionFields {
    /// The Windows domain that a remote desktop signs in to.
    pub fn domain(&self) -> Option<&str> {
        self.rdp.as_ref()?.domain.as_deref()
    }

    /// Whether what is copied here can be pasted on the remote desktop, and the
    /// other way round. Profiles that do not say so do, as in RuneDesk 0.1.
    pub fn shares_clipboard(&self) -> bool {
        self.rdp.as_ref().and_then(|rdp| rdp.clipboard) != Some(false)
    }

    /// Whether the sound of the remote desktop comes out here.
    pub fn plays_sound(&self) -> bool {
        self.rdp.as_ref().and_then(|rdp| rdp.audio) == Some(true)
    }

    pub fn shared_folder(&self) -> Option<&str> {
        self.rdp.as_ref()?.shared_folder.as_deref()
    }

    pub fn key_path(&self) -> Option<&str> {
        self.ssh.as_ref()?.key_path.as_deref()
    }

    /// Whether an open session shows the files on the server.
    pub fn offers_files(&self) -> bool {
        match self.protocol {
            Protocol::Ssh => self.ssh.as_ref().is_none_or(|ssh| ssh.sftp_enabled != Some(false)),
            Protocol::Sftp => true,
            Protocol::Rdp | Protocol::Local => false,
        }
    }

    /// Whether another program on this computer can open the desktop too. It would not
    /// go through the jump host.
    pub fn opens_in_viewer(&self) -> bool {
        self.protocol == Protocol::Rdp && self.through.is_none()
    }

    /// Whether both sign in at the same place in the same way. Only then may a
    /// secret that was saved for one be sent by the other.
    pub fn signs_in_like(&self, other: &Self) -> bool {
        fn sign_in(fields: &SessionFields) -> impl PartialEq + '_ {
            // Behind another jump host, the same address is another computer.
            let place = (fields.protocol, &fields.host, fields.port, &fields.through);
            let who = (&fields.username, fields.domain());
            (place, who, fields.auth_method, &fields.credential_id, fields.key_path())
        }
        sign_in(self) == sign_in(other)
    }

    /// Reads `user@host` or `user@host:port`, so an unknown address can be
    /// turned into a new session. Anything else is just a search.
    pub fn from_address(text: &str) -> Option<Self> {
        let (user, address) = text.trim().rsplit_once('@')?;
        let (host, port) = split_port(address);
        let port = port.map_or(Some(Protocol::Ssh.default_port()), parse_port)?;
        let host = parse_host(host).ok()?;
        if user.is_empty() || user.contains(char::is_whitespace) {
            return None;
        }
        let mut fields = SessionDraft::new().fields;
        fields.name = host.clone();
        fields.host = host;
        fields.port = port;
        fields.username = Some(user.to_owned());
        Some(fields)
    }

    /// What has to be fixed before these fields can be connected with, in the
    /// order of the form. `kind_of` looks up the chosen credential.
    pub fn problems(
        &self,
        kind_of: impl Fn(&CredentialId) -> Option<CredentialKind>,
    ) -> Vec<FieldError> {
        let mut problems = Vec::new();
        let mut fail = |field, message| problems.push(FieldError { field, message });
        if self.protocol == Protocol::Local {
            if let Some(folder) = &self.working_directory
                && let Err(message) = working_directory::local(folder)
            {
                fail(Field::WorkingDirectory, message);
            }
            return problems;
        }
        if let Err(message) = parse_host(&self.host) {
            fail(Field::Host, message);
        }
        if self.port == 0 {
            fail(Field::Port, BAD_PORT);
        }
        if self.username.is_none() {
            fail(Field::Username, "Enter a username.");
        }
        if !self.protocol.auth_methods().contains(&self.auth_method) {
            fail(Field::AuthMethod, "This protocol does not support that sign-in method.");
        }
        match self.auth_method {
            AuthMethod::Password => {}
            AuthMethod::Key if self.key_path().is_none() => {
                fail(Field::KeyPath, "Choose a private key file.");
            }
            AuthMethod::Key => {}
            AuthMethod::Credential => match self.credential_id.as_ref().map(kind_of) {
                None => fail(Field::Credential, "Choose a shared login."),
                Some(None) => fail(Field::Credential, "That shared login no longer exists."),
                Some(Some(kind)) if !self.protocol.accepts(kind) => {
                    fail(Field::Credential, "That shared login does not work with this protocol.");
                }
                Some(Some(_)) => {}
            },
        }
        if self.protocol == Protocol::Ssh
            && let Some(folder) = &self.working_directory
            && let Err(message) = working_directory::go_to(folder)
        {
            fail(Field::WorkingDirectory, message);
        }
        problems
    }

    /// `user@host:port`, with IPv6 addresses in brackets, or what runs on this computer.
    pub fn target(&self) -> String {
        if self.protocol == Protocol::Local {
            return self.program.clone().unwrap_or_else(|| "This computer".to_owned());
        }
        let address = host_port(&self.host, self.port);
        match &self.username {
            Some(user) => format!("{user}@{address}"),
            None => address,
        }
    }
}

const BAD_PORT: &str = "Use a port from 1 to 65535.";

pub fn parse_port(text: &str) -> Option<u16> {
    text.trim().parse().ok().filter(|port| *port > 0)
}

/// Takes the port off an address that may have one.
pub fn split_port(address: &str) -> (&str, Option<&str>) {
    match address.rsplit_once(':') {
        // More colons mean a bare IPv6 address, unless brackets mark its end.
        Some((host, port)) if !host.contains(':') || host.ends_with(']') => (host, Some(port)),
        _ => (address, None),
    }
}

/// A host name or address as it is stored, or what is wrong with it. `[::1]` is
/// how people paste IPv6 addresses; the stored host has no brackets.
pub fn parse_host(text: &str) -> Result<String, &'static str> {
    let host = text.trim();
    let host = host.strip_prefix('[').and_then(|it| it.strip_suffix(']')).unwrap_or(host);
    if host.is_empty() {
        Err("Enter a host name or address.")
    } else if host.contains(char::is_whitespace) {
        Err("A host cannot contain spaces.")
    } else if host.contains(['[', ']', '/', '@']) {
        Err("Enter only the host name or address.")
    } else if host.contains(':') && !is_ipv6(host) {
        Err("Enter the port in its own field.")
    } else {
        Ok(host.to_owned())
    }
}

/// Also with the network it is in, such as `fe80::1%eth0`.
fn is_ipv6(host: &str) -> bool {
    let address = host.split_once('%').map_or(host, |(address, _)| address);
    address.parse::<Ipv6Addr>().is_ok()
}

pub fn host_port(host: &str, port: u16) -> String {
    if host.contains(':') { format!("[{host}]:{port}") } else { format!("{host}:{port}") }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CredentialFields {
    pub name: String,
    pub kind: CredentialKind,
    /// A public hint such as a username or fingerprint. Never the secret.
    pub identifier: Option<String>,
    pub notes: Option<String>,
    pub favorite: bool,
}

impl CredentialFields {
    pub fn new(kind: CredentialKind) -> Self {
        Self { name: String::new(), kind, identifier: None, notes: None, favorite: false }
    }

    /// Trims the fields and drops blank ones, or says what is missing.
    pub fn validated(mut self) -> Result<Self, &'static str> {
        self.name = self.name.trim().to_owned();
        self.identifier = non_blank(self.identifier);
        self.notes = non_blank(self.notes);
        if self.name.is_empty() { Err("Enter a name.") } else { Ok(self) }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Credential {
    pub id: CredentialId,
    pub fields: CredentialFields,
    pub last_used_at: Option<Millis>,
    pub created_at: Millis,
    pub updated_at: Millis,
}

/// A host key someone decided to trust.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrustedKey {
    pub host: String,
    pub port: u16,
    pub algorithm: String,
    /// Base64, as OpenSSH writes it.
    pub public_key: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    pub accent: Accent,
    pub theme: Theme,
    /// Zero turns the inactivity lock off.
    pub auto_lock_minutes: u32,
    pub require_os_auth: bool,
    pub terminal_font: String,
    pub terminal_font_size: f32,
    pub copy_on_select: bool,
    pub paste_newline_confirm: bool,
    /// Whether to measure how busy a computer is while someone looks at them.
    #[serde(default = "yes")]
    pub show_statistics: bool,
    #[serde(default)]
    pub show_usage: bool,
    /// Sessions or this computer where nobody wants the offer to set up Claude Code again.
    #[serde(default)]
    pub declined_claude: std::collections::BTreeSet<SessionId>,
    /// Whether RuneDesk asks GitHub for new versions by itself, and downloads them.
    #[serde(default = "yes")]
    pub look_for_updates: bool,
    /// Whether the list of sessions has folders. Otherwise it shows all sessions at once.
    #[serde(default = "yes")]
    pub show_folders: bool,
    /// Whether the saved sessions are beside an open one too.
    #[serde(default)]
    pub show_sidebar: bool,
}

/// The font that comes with RuneDesk. A terminal has it unless someone chose another.
pub const BUILT_IN_FONT: &str = "Geist Mono";

/// For what older versions did not save.
fn yes() -> bool {
    true
}

impl Default for Settings {
    /// The defaults of RuneDesk 0.1.
    fn default() -> Self {
        Self {
            accent: Accent::Purple,
            theme: Theme::Dark,
            auto_lock_minutes: 15,
            require_os_auth: true,
            terminal_font: BUILT_IN_FONT.to_owned(),
            terminal_font_size: 13.0,
            copy_on_select: true,
            paste_newline_confirm: true,
            show_statistics: true,
            show_usage: false,
            declined_claude: Default::default(),
            look_for_updates: true,
            show_folders: true,
            show_sidebar: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Field {
    Name,
    Host,
    Port,
    Username,
    AuthMethod,
    KeyPath,
    Credential,
    WorkingDirectory,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldError {
    pub field: Field,
    pub message: &'static str,
}

/// What the editor holds while someone types. The port stays text so an
/// unfinished number is never silently replaced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionDraft {
    pub fields: SessionFields,
    pub port: String,
}

impl SessionDraft {
    pub fn new() -> Self {
        Self::from_fields(SessionFields {
            name: String::new(),
            protocol: Protocol::Ssh,
            host: String::new(),
            port: Protocol::Ssh.default_port(),
            username: None,
            auth_method: AuthMethod::Password,
            credential_id: None,
            folder: None,
            tags: Vec::new(),
            notes: None,
            favorite: false,
            ssh: None,
            rdp: None,
            program: None,
            working_directory: None,
            through: None,
        })
    }

    pub fn from_fields(fields: SessionFields) -> Self {
        let port = fields.port.to_string();
        Self { fields, port }
    }

    /// Switches protocol. A default port follows the protocol, a custom one stays.
    pub fn set_protocol(&mut self, protocol: Protocol) {
        if protocol != self.fields.protocol {
            // A folder on this computer means something else on a server.
            self.fields.working_directory = None;
        }
        if self.port.trim() == self.fields.protocol.default_port().to_string() {
            self.port = protocol.default_port().to_string();
        }
        self.fields.protocol = protocol;
        if !protocol.auth_methods().contains(&self.fields.auth_method) {
            self.fields.auth_method = AuthMethod::Password;
        }
    }

    /// Whether saving either would store the same thing.
    pub fn is_same_as(&self, other: &Self) -> bool {
        self.port.trim() == other.port.trim()
            && normalized(self.fields.clone()) == normalized(other.fields.clone())
    }

    /// Trims and checks the draft. `kind_of` looks up the chosen credential.
    pub fn validate(
        &self,
        kind_of: impl Fn(&CredentialId) -> Option<CredentialKind>,
    ) -> Result<SessionFields, Vec<FieldError>> {
        let mut fields = normalized(self.fields.clone());
        // Zero is no port, so an unreadable one is reported below.
        fields.port = parse_port(&self.port).unwrap_or(0);
        let mut errors = Vec::new();
        if fields.name.is_empty() {
            errors.push(FieldError { field: Field::Name, message: "Enter a name." });
        }
        errors.extend(fields.problems(kind_of));
        if errors.is_empty() { Ok(fields) } else { Err(errors) }
    }

    /// The address on its own, which is all a reachability test needs.
    pub fn address(&self) -> Result<(String, u16), Vec<FieldError>> {
        let port =
            parse_port(&self.port).ok_or(FieldError { field: Field::Port, message: BAD_PORT });
        let host = parse_host(&self.fields.host)
            .map_err(|message| FieldError { field: Field::Host, message });
        match (host, port) {
            (Ok(host), Ok(port)) => Ok((host, port)),
            (host, port) => Err(host.err().into_iter().chain(port.err()).collect()),
        }
    }
}

impl Default for SessionDraft {
    fn default() -> Self {
        Self::new()
    }
}

/// Trims metadata, drops blank optional values and repeated or blank tags.
fn normalized(mut fields: SessionFields) -> SessionFields {
    fields.name = fields.name.trim().to_owned();
    // One that makes no sense stays as typed, to be corrected.
    fields.host = parse_host(&fields.host).unwrap_or(fields.host);
    fields.username = non_blank(fields.username);
    fields.program = non_blank(fields.program);
    // Even a trailing control character is unsafe to type into a shell.
    fields.working_directory = fields
        .working_directory
        .filter(|_| fields.protocol.has_terminal())
        .map(|folder| folder.trim_matches(' ').to_owned())
        .filter(|folder| !folder.is_empty());
    if fields.protocol == Protocol::Local {
        // Nothing would show them any more.
        fields.host.clear();
        fields.username = None;
        fields.through = None;
    }
    fields.folder = non_blank(fields.folder);
    fields.notes = non_blank(fields.notes);
    let mut tags: Vec<String> = Vec::new();
    for tag in fields.tags {
        let tag = tag.trim();
        if !tag.is_empty() && !tags.iter().any(|seen| seen == tag) {
            tags.push(tag.to_owned());
        }
    }
    fields.tags = tags;
    if let Some(ssh) = &mut fields.ssh {
        ssh.key_path = non_blank(ssh.key_path.take());
        ssh.startup_command = non_blank(ssh.startup_command.take());
    }
    fields.ssh = fields.ssh.filter(|ssh| *ssh != SshOptions::default());
    if let Some(rdp) = &mut fields.rdp {
        rdp.domain = non_blank(rdp.domain.take());
    }
    fields.rdp = fields.rdp.filter(|rdp| *rdp != RdpOptions::default());
    fields
}

/// Trims text and treats a blank one as absent.
pub fn non_blank(text: Option<String>) -> Option<String> {
    text.map(|text| text.trim().to_owned()).filter(|text| !text.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft() -> SessionDraft {
        let mut draft = SessionDraft::new();
        draft.fields.name = " build ".into();
        draft.fields.host = " build.example ".into();
        draft.fields.username = Some(" dev ".into());
        draft
    }

    fn failing_fields(draft: &SessionDraft) -> Vec<Field> {
        let errors = draft.validate(|_| None).expect_err("draft should be invalid");
        errors.into_iter().map(|error| error.field).collect()
    }

    #[test]
    fn an_older_library_does_not_start_asking_for_usage() {
        let mut old = serde_json::to_value(Settings::default()).unwrap();
        let object = old.as_object_mut().unwrap();
        object.remove("show_usage");
        object.remove("declined_claude");
        let settings: Settings = serde_json::from_value(old).unwrap();
        assert!(settings.show_statistics && !settings.show_usage);
        assert!(settings.declined_claude.is_empty());
    }

    #[test]
    fn an_older_library_opens_without_a_sidebar() {
        let mut old = serde_json::to_value(Settings::default()).unwrap();
        old.as_object_mut().unwrap().remove("show_sidebar").unwrap();
        let settings: Settings = serde_json::from_value(old).unwrap();
        assert_eq!(settings, Settings::default());
        assert!(!settings.show_sidebar);
    }

    #[test]
    fn trims_metadata_and_drops_blank_values() {
        let mut draft = draft();
        draft.fields.folder = Some("  ".into());
        draft.fields.tags = vec![" ci ".into(), "".into(), "ci".into(), "linux".into()];
        let fields = draft.validate(|_| None).unwrap();
        assert_eq!(fields.name, "build");
        assert_eq!(fields.target(), "dev@build.example:22");
        assert_eq!(fields.folder, None);
        assert_eq!(fields.tags, ["ci", "linux"]);
    }

    #[test]
    fn a_shell_starts_in_a_folder_it_can_reach_from_anywhere() {
        let mut draft = draft();
        for folder in ["/", "/srv/app", "~", "~/Joe's $work", "/a \"quote\""] {
            draft.fields.working_directory = Some(format!(" {folder} "));
            let saved = draft.validate(|_| None).unwrap();
            assert_eq!(saved.working_directory.as_deref(), Some(folder));
        }
        for folder in ["work", "~dev", "~other/work", r"~/a\b", "/a\nb", "/a\t", "/a\x1b", "/a\0"] {
            draft.fields.working_directory = Some(folder.into());
            assert_eq!(failing_fields(&draft), [Field::WorkingDirectory], "{folder:?}");
        }
    }

    #[test]
    fn a_local_folder_needs_a_full_path_but_can_come_later() {
        let mut draft = draft();
        draft.set_protocol(Protocol::Local);
        let home = crate::platform::paths::home().unwrap();
        for (folder, path) in [("~", home.clone()), ("~/not here", home.join("not here"))] {
            draft.fields.working_directory = Some(folder.into());
            let saved = draft.validate(|_| None).unwrap();
            assert_eq!(
                working_directory::local(saved.working_directory.as_ref().unwrap()).unwrap(),
                path
            );
        }
        if cfg!(windows) {
            assert_eq!(working_directory::local(r"~\work").unwrap(), home.join("work"));
            assert!(working_directory::local(r"Z:\not here").is_ok());
            assert!(working_directory::local(r"Z:work").is_err());
        } else {
            assert!(working_directory::local("/not here").is_ok());
            assert!(working_directory::local(r"~\work").is_err());
        }
        for folder in ["work", "./work", "~other", "~/a\0b"] {
            draft.fields.working_directory = Some(folder.into());
            assert_eq!(failing_fields(&draft), [Field::WorkingDirectory], "{folder:?}");
        }
    }

    #[test]
    fn a_starting_folder_is_only_for_the_terminal_it_was_chosen_for() {
        let mut draft = draft();
        draft.fields.folder = Some("Work".into());
        draft.fields.working_directory = Some("  ".into());
        assert_eq!(draft.validate(|_| None).unwrap().working_directory, None);
        for protocol in [Protocol::Local, Protocol::Ssh, Protocol::Sftp, Protocol::Rdp] {
            draft.fields.working_directory = Some("~/app".into());
            draft.set_protocol(protocol);
            assert_eq!(draft.fields.working_directory, None);
            if !protocol.has_terminal() {
                draft.fields.working_directory = Some("hidden".into());
            }
            let saved = draft.validate(|_| None).unwrap();
            assert_eq!(saved.working_directory, None);
            assert_eq!(saved.folder.as_deref(), Some("Work"));
        }
    }

    #[test]
    fn requires_name_host_user_and_port() {
        let mut draft = SessionDraft::new();
        draft.port = "0".into();
        let expected = [Field::Name, Field::Host, Field::Port, Field::Username];
        assert_eq!(failing_fields(&draft), expected);
    }

    #[test]
    fn a_secret_is_only_for_the_same_way_to_sign_in() {
        let fields = draft().fields;
        let differs = |change: fn(&mut SessionFields)| {
            let mut other = fields.clone();
            change(&mut other);
            !other.signs_in_like(&fields)
        };
        assert!(differs(|it| it.host = "other.example".into()));
        assert!(differs(|it| it.port = 2222));
        assert!(differs(|it| it.protocol = Protocol::Sftp));
        assert!(differs(|it| it.username = Some("root".into())));
        assert!(differs(|it| it.auth_method = AuthMethod::Key));
        assert!(differs(|it| it.credential_id = Some("other".into())));
        assert!(differs(|it| it.through = Some("bastion".into())));
        assert!(differs(|it| {
            let domain = Some("CORP".to_owned());
            it.rdp = Some(RdpOptions { domain, ..RdpOptions::default() });
        }));
        assert!(differs(|it| {
            let key_path = Some("id_other".to_owned());
            it.ssh = Some(SshOptions { key_path, ..SshOptions::default() });
        }));
        // None of this says who signs in where.
        assert!(!differs(|it| {
            (it.name, it.folder) = ("renamed".into(), Some("team".into()));
            let startup_command = Some("uptime".to_owned());
            it.ssh = Some(SshOptions { startup_command, ..SshOptions::default() });
        }));
    }

    #[test]
    fn rejects_ports_outside_the_range() {
        for port in ["", "0", "65536", "-1", "22.5", "ssh"] {
            let mut draft = draft();
            draft.port = port.into();
            assert_eq!(failing_fields(&draft), [Field::Port], "port {port:?}");
        }
    }

    #[test]
    fn default_port_follows_the_protocol_and_a_custom_port_stays() {
        let mut draft = draft();
        draft.set_protocol(Protocol::Rdp);
        assert_eq!(draft.port, "3389");
        draft.port = "3390".into();
        draft.set_protocol(Protocol::Sftp);
        assert_eq!(draft.port, "3390");
    }

    #[test]
    fn rdp_drops_key_authentication() {
        let mut draft = draft();
        draft.fields.auth_method = AuthMethod::Key;
        draft.set_protocol(Protocol::Rdp);
        assert_eq!(draft.fields.auth_method, AuthMethod::Password);
    }

    #[test]
    fn credential_must_exist_and_match_the_protocol() {
        let mut draft = draft();
        draft.fields.auth_method = AuthMethod::Credential;
        assert_eq!(failing_fields(&draft), [Field::Credential]);
        draft.fields.credential_id = Some("key".into());
        assert_eq!(failing_fields(&draft), [Field::Credential]);
        assert!(draft.validate(|_| Some(CredentialKind::Key)).is_ok());
        draft.set_protocol(Protocol::Rdp);
        assert!(draft.validate(|_| Some(CredentialKind::Key)).is_err());
        assert!(draft.validate(|_| Some(CredentialKind::Windows)).is_ok());
    }

    #[test]
    fn a_terminal_on_this_computer_has_no_jump_host() {
        let mut draft = draft();
        draft.fields.through = Some("bastion".into());
        assert_eq!(draft.validate(|_| None).unwrap().through, Some("bastion".into()));
        draft.set_protocol(Protocol::Local);
        assert_eq!(draft.validate(|_| None).unwrap().through, None);
    }

    #[test]
    fn ipv6_hosts_are_stored_bare_and_shown_in_brackets() {
        let mut draft = draft();
        draft.fields.host = "[2001:db8::25]".into();
        let fields = draft.validate(|_| None).unwrap();
        assert_eq!(fields.host, "2001:db8::25");
        assert_eq!(fields.target(), "dev@[2001:db8::25]:22");
    }
    #[test]
    fn a_host_is_a_name_or_an_address_and_nothing_else() {
        assert_eq!(parse_host(" [::1] ").as_deref(), Ok("::1"));
        assert_eq!(parse_host("fe80::1%eth0").as_deref(), Ok("fe80::1%eth0"));
        for bad in ["", "  ", "my host", "[::1", "::1]", "https://a.example", "dev@a.example"] {
            assert!(parse_host(bad).is_err(), "{bad:?}");
        }
        for with_port in ["a.example:22", "192.0.2.7:22", "[::1]:22"] {
            assert!(parse_host(with_port).is_err(), "{with_port:?}");
        }
    }

    #[test]
    fn the_address_can_be_checked_before_the_rest_is_filled_in() {
        let mut draft = SessionDraft::new();
        draft.fields.host = "[2001:db8::1]".into();
        assert_eq!(draft.address(), Ok(("2001:db8::1".to_owned(), 22)));
        (draft.fields.host, draft.port) = ("my host".into(), "ssh".into());
        let fields: Vec<_> = draft.address().unwrap_err().iter().map(|it| it.field).collect();
        assert_eq!(fields, [Field::Host, Field::Port]);
    }

    #[test]
    fn addresses_become_new_sessions_and_words_do_not() {
        let target = |text| SessionFields::from_address(text).map(|fields| fields.target());
        assert_eq!(target("dev@build.example").as_deref(), Some("dev@build.example:22"));
        assert_eq!(target("root@203.0.113.9:2222").as_deref(), Some("root@203.0.113.9:2222"));
        assert_eq!(target("dev@[2001:db8::1]:2222").as_deref(), Some("dev@[2001:db8::1]:2222"));
        assert_eq!(target("dev@2001:db8::1").as_deref(), Some("dev@[2001:db8::1]:22"));
        for text in ["build", "@host", "dev@", "dev@host:", "dev@host:0", "dev@host:99999", "a b@c"]
        {
            assert_eq!(target(text), None, "{text}");
        }
    }

    #[test]
    fn a_credential_needs_a_name_and_drops_blank_details() {
        let fields = CredentialFields {
            name: " deploy ".into(),
            kind: CredentialKind::Key,
            identifier: Some("  ".into()),
            notes: Some(" shared ".into()),
            favorite: false,
        };
        let valid = fields.clone().validated().unwrap();
        assert_eq!((valid.name.as_str(), valid.identifier), ("deploy", None));
        assert_eq!(valid.notes.as_deref(), Some("shared"));
        assert!(CredentialFields { name: " ".into(), ..fields }.validated().is_err());
    }

    #[test]
    fn forwards_listen_on_the_loopback_address_unless_told_otherwise() {
        for (typed, address) in [
            ("", "127.0.0.1"),
            ("  ", "127.0.0.1"),
            ("LocalHost", "127.0.0.1"),
            (" 127.0.0.2 ", "127.0.0.2"),
            ("[::1]", "::1"),
            ("0:0::0", "::"),
        ] {
            assert_eq!(parse_bind_address(typed).as_deref(), Ok(address), "{typed}");
        }
        for typed in ["*", "example", "127.0.0.1:80", "300.0.0.1"] {
            assert!(parse_bind_address(typed).is_err(), "{typed}");
        }
        for (typed, is_exposed) in [
            ("", false),
            ("127.8.8.8", false),
            ("::1", false),
            ("0.0.0.0", true),
            ("::", true),
            ("192.0.2.1", true),
            ("nonsense", false),
        ] {
            let draft = ForwardDraft { bind_address: typed.into(), ..ForwardDraft::default() };
            assert_eq!(draft.is_exposed(), is_exposed, "{typed}");
        }
    }

    #[test]
    fn a_forward_says_everything_that_is_wrong_with_it() {
        let id = ForwardId::generate();
        let draft = ForwardDraft {
            bind_address: "somewhere".into(),
            bind_port: "0".into(),
            dest_host: " ".into(),
            dest_port: "65536".into(),
            ..ForwardDraft::default()
        };
        let problems = draft.finish(id.clone()).unwrap_err();
        let fields: Vec<_> = problems.into_iter().map(|(field, _)| field).collect();
        let all = [
            ForwardField::BindAddress,
            ForwardField::BindPort,
            ForwardField::DestHost,
            ForwardField::DestPort,
        ];
        assert_eq!(fields, all);

        let draft = ForwardDraft {
            name: " Database ".into(),
            bind_address: String::new(),
            bind_port: " 15432 ".into(),
            dest_host: "[2001:db8::1]".into(),
            dest_port: "5432".into(),
            ..ForwardDraft::default()
        };
        let rule = draft.finish(id.clone()).unwrap();
        assert_eq!((rule.id.clone(), rule.name.as_deref()), (id.clone(), Some("Database")));
        assert_eq!(rule.listens_at(), "127.0.0.1:15432");
        assert_eq!(rule.leads_to(), "[2001:db8::1]:5432");
        assert_eq!(ForwardDraft::from(&rule).finish(id), Ok(rule), "editing changes nothing");
    }
}
