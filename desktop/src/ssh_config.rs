//! A read-only preview of the hosts in an OpenSSH client configuration.
//!
//! Only plain `Host` aliases and the settings RuneDesk can use are read.
//! Nothing is executed, and anything skipped is reported instead of guessed.

use std::collections::HashMap;
use std::path::Path;

use crate::model::{
    AuthMethod, Protocol, SessionFields, SessionId, SshOptions, host_port, parse_host, parse_port,
    split_port,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigHost {
    pub alias: String,
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub key_path: Option<String>,
    /// The alias of its jump host, which is among the hosts as well.
    pub through: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConfigPreview {
    /// The aliases, and behind them the jump hosts that have none.
    pub hosts: Vec<ConfigHost>,
    pub skipped: Vec<Skipped>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skipped {
    pub line: usize,
    pub reason: String,
}

/// One `Host` line and what is under it.
#[derive(Default)]
struct Block {
    aliases: Vec<String>,
    settings: Settings,
}

#[derive(Clone, Default)]
struct Settings {
    host: Option<String>,
    port: Option<u16>,
    username: Option<String>,
    key_path: Option<String>,
    /// `Some(None)` if the first line about it names none that RuneDesk can use. As in
    /// OpenSSH, no later line can add one then.
    jump_host: Option<Option<JumpHost>>,
}

/// What `ProxyJump` names: `[user@]host[:port]`. The host can be an alias.
#[derive(Clone)]
struct JumpHost {
    host: String,
    port: Option<u16>,
    username: Option<String>,
}

/// The aliases found so far, in the order they first appear.
#[derive(Default)]
struct Found(Vec<(String, Settings)>);

impl ConfigPreview {
    pub fn parse(text: &str, home: &Path) -> Self {
        let mut preview = Self::default();
        let mut found = Found::default();
        let mut block = Block::default();
        // Settings inside `Match`, or before the first `Host`, belong to no alias.
        let mut in_host = false;
        for (index, raw) in text.lines().enumerate() {
            let line = index + 1;
            let Some((keyword, arguments)) = directive(raw) else { continue };
            match keyword.as_str() {
                "host" => {
                    found.add(std::mem::take(&mut block));
                    in_host = true;
                    for alias in arguments {
                        if alias.contains(['*', '?', '!']) {
                            preview.skip(line, format!("pattern {alias}"));
                        } else {
                            block.aliases.push(alias);
                        }
                    }
                }
                "match" => {
                    found.add(std::mem::take(&mut block));
                    in_host = false;
                    preview.skip(line, "Match blocks are not evaluated".to_owned());
                }
                "hostname" | "port" | "user" | "identityfile" | "proxyjump" | "proxycommand"
                    if in_host =>
                {
                    let Some(value) = arguments.into_iter().next() else {
                        preview.skip(line, format!("{keyword} has no value"));
                        continue;
                    };
                    if let Err(reason) = block.settings.set(&keyword, &value, home) {
                        preview.skip(line, reason);
                    }
                }
                _ => preview.skip(line, format!("{keyword} is not imported")),
            }
        }
        found.add(block);
        preview.hosts = found.into_hosts();
        preview
    }

    /// The hosts as sessions that are not saved yet.
    pub fn sessions(&self) -> Vec<(SessionId, SessionFields)> {
        let hosts = self.hosts.iter();
        let ids: HashMap<_, _> =
            hosts.map(|host| (host.alias.as_str(), SessionId::generate())).collect();
        let session = |host: &ConfigHost| {
            let through = host.through.as_ref().map(|alias| ids[alias.as_str()].clone());
            (ids[host.alias.as_str()].clone(), SessionFields { through, ..host.fields() })
        };
        self.hosts.iter().map(session).collect()
    }

    fn skip(&mut self, line: usize, reason: String) {
        self.skipped.push(Skipped { line, reason });
    }
}

impl Found {
    /// Like OpenSSH, every block with an alias counts, and an earlier one wins
    /// setting by setting.
    fn add(&mut self, block: Block) {
        for alias in block.aliases {
            match self.0.iter_mut().find(|(known, _)| *known == alias) {
                Some((_, settings)) => settings.fill(&block.settings),
                None => self.0.push((alias, block.settings.clone())),
            }
        }
    }

    fn settings_of(&self, alias: &str) -> Option<&Settings> {
        self.0.iter().find(|(known, _)| known == alias).map(|(_, settings)| settings)
    }

    /// Also makes hosts of the jump hosts that are no alias.
    fn into_hosts(mut self) -> Vec<ConfigHost> {
        let mut hosts = Vec::new();
        while let Some((alias, settings)) = self.0.get(hosts.len()).cloned() {
            let jump_host = settings.jump_host.clone().flatten();
            if let Some(jump_host) = &jump_host
                && self.settings_of(&jump_host.name()).is_none()
            {
                // As in OpenSSH, what is said about an alias still counts, except for what
                // is said here.
                let known = self.settings_of(&jump_host.host).cloned().unwrap_or_default();
                let settings = Settings {
                    host: known.host.or(Some(jump_host.host.clone())),
                    port: jump_host.port.or(known.port),
                    username: jump_host.username.clone().or(known.username),
                    ..known
                };
                self.0.push((jump_host.name(), settings));
            }
            hosts.push(ConfigHost::new(alias, settings, jump_host.map(|it| it.name())));
        }
        hosts
    }
}

impl JumpHost {
    /// `None` is no jump host.
    fn parse(text: &str) -> Result<Option<Self>, String> {
        if is_none(text) {
            return Ok(None);
        }
        if text.contains(',') {
            return Err(format!("ProxyJump with several hosts in {text}"));
        }
        if text.contains('%') {
            return Err(format!("ProxyJump token in {text}"));
        }
        let address = text.strip_prefix("ssh://").unwrap_or(text);
        let (username, address) = match address.rsplit_once('@') {
            Some((username, address)) => (Some(username.to_owned()), address),
            None => (None, address),
        };
        let (host, port) = split_port(address);
        let bad = || format!("ProxyJump {text} is not a host");
        let host = parse_host(host).map_err(|_| bad())?;
        let port = port.map(|port| parse_port(port).ok_or_else(bad)).transpose()?;
        Ok(Some(Self { host, port, username }))
    }

    /// The alias it is, or what to call it if it says more than that.
    fn name(&self) -> String {
        let Self { host, port, username } = self;
        let user = username.as_ref().map(|username| format!("{username}@")).unwrap_or_default();
        let address = port.map_or_else(|| host.clone(), |port| host_port(host, port));
        user + &address
    }
}

impl Settings {
    fn fill(&mut self, later: &Self) {
        fn first<T: Clone>(value: &mut Option<T>, later: &Option<T>) {
            if value.is_none() {
                value.clone_from(later);
            }
        }
        first(&mut self.host, &later.host);
        first(&mut self.port, &later.port);
        first(&mut self.username, &later.username);
        first(&mut self.key_path, &later.key_path);
        first(&mut self.jump_host, &later.jump_host);
    }

    /// Like OpenSSH, keeps the first value given for each setting.
    fn set(&mut self, keyword: &str, value: &str, home: &Path) -> Result<(), String> {
        match keyword {
            "hostname" if value.contains('%') => return Err(format!("HostName token in {value}")),
            "hostname" => _ = self.host.get_or_insert_with(|| value.to_owned()),
            "user" => _ = self.username.get_or_insert_with(|| value.to_owned()),
            "identityfile" if value.contains('%') => {
                return Err(format!("IdentityFile token in {value}"));
            }
            "identityfile" => _ = self.key_path.get_or_insert_with(|| expand_home(value, home)),
            // These two are about the same thing, so the first of them counts.
            "proxyjump" | "proxycommand" if self.jump_host.is_some() => {}
            "proxyjump" => {
                self.jump_host = Some(None);
                self.jump_host = Some(JumpHost::parse(value)?);
            }
            "proxycommand" => {
                self.jump_host = Some(None);
                if !is_none(value) {
                    return Err("proxycommand is not imported".to_owned());
                }
            }
            _ => match parse_port(value) {
                Some(port) => _ = self.port.get_or_insert(port),
                None => return Err(format!("port {value} is not from 1 to 65535")),
            },
        }
        Ok(())
    }
}

/// How the settings about a way through something else say that there is none.
fn is_none(value: &str) -> bool {
    value.eq_ignore_ascii_case("none")
}

/// Splits `Keyword value`, `Keyword=value` and quoted values, dropping comments.
fn directive(raw: &str) -> Option<(String, Vec<String>)> {
    let line = raw.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let end = line.find(|c: char| c.is_whitespace() || c == '=').unwrap_or(line.len());
    let (keyword, rest) = line.split_at(end);
    let rest = rest.trim_start();
    let rest = rest.strip_prefix('=').unwrap_or(rest);

    let mut arguments = Vec::new();
    let mut current = String::new();
    let (mut quoted, mut started) = (false, false);
    for character in rest.chars() {
        match character {
            '"' => (quoted, started) = (!quoted, true),
            '#' if !quoted && !started => break,
            c if c.is_whitespace() && !quoted => {
                if started {
                    arguments.push(std::mem::take(&mut current));
                }
                started = false;
            }
            c => {
                current.push(c);
                started = true;
            }
        }
    }
    if started {
        arguments.push(current);
    }
    Some((keyword.to_ascii_lowercase(), arguments))
}

/// Expands a leading `~` the way a shell would. Other users' homes stay as written.
pub fn expand_home(path: &str, home: &Path) -> String {
    match path.strip_prefix('~') {
        Some("") => home.display().to_string(),
        Some(rest) if rest.starts_with(['/', '\\']) => home.join(&rest[1..]).display().to_string(),
        _ => path.to_owned(),
    }
}

impl ConfigHost {
    fn new(alias: String, settings: Settings, through: Option<String>) -> Self {
        let Settings { host, port, username, key_path, .. } = settings;
        Self {
            host: host.unwrap_or_else(|| alias.clone()),
            port: port.unwrap_or(Protocol::Ssh.default_port()),
            username,
            key_path,
            through,
            alias,
        }
    }

    /// Everything but the jump host, which needs an ID.
    fn fields(&self) -> SessionFields {
        let auth_method =
            if self.key_path.is_some() { AuthMethod::Key } else { AuthMethod::Password };
        let ssh = SshOptions { key_path: self.key_path.clone(), ..SshOptions::default() };
        SessionFields {
            name: self.alias.clone(),
            protocol: Protocol::Ssh,
            host: self.host.clone(),
            port: self.port,
            username: self.username.clone(),
            auth_method,
            credential_id: None,
            folder: Some("Imported".to_owned()),
            tags: vec!["ssh-config".to_owned()],
            notes: None,
            favorite: false,
            ssh: Some(ssh).filter(|ssh| *ssh != SshOptions::default()),
            rdp: None,
            program: None,
            working_directory: None,
            through: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> ConfigPreview {
        ConfigPreview::parse(text, Path::new("/home/dev"))
    }

    #[test]
    fn reads_aliases_comments_crlf_quotes_and_equals() {
        let preview = parse(
            "# comment\r\nHost build b2 # trailing\r\n  HostName=build.example\r\n  Port 2222\r\n\
             \tUser \"dev user\"\r\n  IdentityFile ~/.ssh/id_fixture\r\n\r\nHOST nas\r\n",
        );
        assert_eq!(preview.skipped, []);
        let aliases: Vec<_> = preview.hosts.iter().map(|host| host.alias.as_str()).collect();
        assert_eq!(aliases, ["build", "b2", "nas"]);
        let build = &preview.hosts[0];
        assert_eq!((build.host.as_str(), build.port), ("build.example", 2222));
        assert_eq!(build.username.as_deref(), Some("dev user"));
        let expected = Path::new("/home/dev").join(".ssh/id_fixture").display().to_string();
        assert_eq!(build.key_path.as_ref(), Some(&expected));
        assert_eq!((preview.hosts[2].host.as_str(), preview.hosts[2].port), ("nas", 22));
    }

    #[test]
    fn reports_what_it_skips_with_line_numbers() {
        let preview = parse(
            "User early\nHost *\n  User everyone\nHost ok !bad\n  Port 99999\n  ProxyCommand rm -rf /\n\
             Match exec \"touch /tmp/x\"\n  User nobody\nInclude ~/.ssh/work\n",
        );
        let lines: Vec<_> = preview.skipped.iter().map(|skipped| skipped.line).collect();
        assert_eq!(lines, [1, 2, 4, 5, 6, 7, 8, 9]);
        assert_eq!(preview.hosts.len(), 1);
        assert_eq!((preview.hosts[0].alias.as_str(), preview.hosts[0].port), ("ok", 22));
        assert_eq!(preview.hosts[0].username, None, "a wildcard's user must not leak");
    }

    /// The expected values are what `ssh -G` of OpenSSH 10.3 prints.
    #[test]
    fn later_blocks_add_only_what_is_missing() {
        let preview = parse(
            "Host web1 web2\n User deploy\n User again\n IdentityFile /keys/deploy\n\
             Host web1\n HostName 192.0.2.1\n Port 2222\n User other\n\
             Host web3 web1\n Port 2200\n",
        );
        assert_eq!(preview.skipped, []);
        let hosts: Vec<_> = preview
            .hosts
            .iter()
            .map(|it| (it.alias.as_str(), it.host.as_str(), it.port, it.username.as_deref()))
            .collect();
        let expected = [
            ("web1", "192.0.2.1", 2222, Some("deploy")),
            ("web2", "web2", 22, Some("deploy")),
            ("web3", "web3", 2200, None),
        ];
        assert_eq!(hosts, expected);
        assert_eq!(preview.hosts[0].key_path.as_deref(), Some("/keys/deploy"));
    }

    #[test]
    fn a_pattern_between_two_blocks_is_reported_and_changes_neither() {
        let preview = parse("Host a\n Port 2222\nHost a*\n User all\nHost a\n User one\n");
        assert_eq!(preview.skipped, [Skipped { line: 3, reason: "pattern a*".to_owned() }]);
        assert_eq!(preview.hosts.len(), 1);
        assert_eq!(
            (preview.hosts[0].port, preview.hosts[0].username.as_deref()),
            (2222, Some("one"))
        );
    }

    #[test]
    fn imported_hosts_without_a_user_need_completing() {
        let (_, fields) = parse("Host a\n").sessions().remove(0);
        assert_eq!((fields.username, fields.auth_method), (None, AuthMethod::Password));
    }

    /// Whether a line counts is what `ssh -G` of OpenSSH 10.3 says.
    #[test]
    fn the_first_line_about_a_jump_host_counts() {
        for (settings, through, skipped) in [
            (" ProxyJump gate\n ProxyJump other\n", Some("gate"), None),
            (" ProxyJump gate\n ProxyJump one,two\n", Some("gate"), None),
            (" ProxyJump gate\n ProxyCommand nc x 1\n", Some("gate"), None),
            (" Port 2200\nHost a\n ProxyJump gate\n", Some("gate"), None),
            (" ProxyJump NONE\n ProxyJump gate\n", None, None),
            (" ProxyCommand none\n ProxyJump gate\n", None, None),
            (" ProxyCommand nc x 1\nHost a\n ProxyJump gate\n", None, Some(2)),
            (" ProxyJump one,two\n ProxyJump gate\n", None, Some(2)),
        ] {
            let preview = parse(&format!("Host a\n{settings}"));
            assert_eq!(preview.hosts[0].through.as_deref(), through, "{settings}");
            let lines: Vec<_> = preview.skipped.iter().map(|skipped| skipped.line).collect();
            assert_eq!(lines, Vec::from_iter(skipped), "{settings}");
        }
    }

    #[test]
    fn a_jump_host_that_is_no_alias_becomes_a_host() {
        let preview = parse(
            "Host db\n ProxyJump root@gate:2222\nHost web\n ProxyJump ssh://root@gate:2222\n\
             Host nas\n ProxyJump dev@[2001:db8::1]:2200\nHost mail\n ProxyJump relay.example\n\
             Host gate\n HostName 192.0.2.1\n Port 22\n User dev\n IdentityFile /keys/gate\n\
             \u{20}ProxyJump outer\nHost outer\n",
        );
        assert_eq!(preview.skipped, []);
        let hosts: Vec<_> = preview
            .hosts
            .iter()
            .map(|it| (it.alias.as_str(), it.host.as_str(), it.port, it.through.as_deref()))
            .collect();
        let expected = [
            ("db", "db", 22, Some("root@gate:2222")),
            ("web", "web", 22, Some("root@gate:2222")),
            ("nas", "nas", 22, Some("dev@[2001:db8::1]:2200")),
            ("mail", "mail", 22, Some("relay.example")),
            ("gate", "192.0.2.1", 22, Some("outer")),
            ("outer", "outer", 22, None),
            ("root@gate:2222", "192.0.2.1", 2222, Some("outer")),
            ("dev@[2001:db8::1]:2200", "2001:db8::1", 2200, None),
            ("relay.example", "relay.example", 22, None),
        ];
        assert_eq!(hosts, expected);
        let gate = &preview.hosts[6];
        assert_eq!(gate.username.as_deref(), Some("root"));
        assert_eq!(gate.key_path.as_deref(), Some("/keys/gate"), "the alias still counts");
    }

    #[test]
    fn a_jump_host_that_cannot_be_imported_is_reported() {
        let preview = parse(
            "Host a\n ProxyJump one,two\nHost b\n ProxyJump %r@gate\nHost c\n ProxyJump gate:0\n",
        );
        let lines: Vec<_> = preview.skipped.iter().map(|skipped| skipped.line).collect();
        assert_eq!(lines, [2, 4, 6]);
        assert!(preview.skipped[0].reason.contains("several hosts"), "{:?}", preview.skipped);
        assert_eq!(preview.hosts.len(), 3);
        assert!(preview.hosts.iter().all(|host| host.through.is_none()));
    }

    #[test]
    fn sessions_from_a_file_name_their_jump_hosts() {
        let sessions = parse("Host db\n ProxyJump bastion\nHost bastion\n").sessions();
        let [(_, db), (bastion, _)] = sessions.as_slice() else { panic!("{sessions:?}") };
        assert_eq!(db.through.as_ref(), Some(bastion));
        assert_eq!(sessions[1].1.through, None);
    }
}
