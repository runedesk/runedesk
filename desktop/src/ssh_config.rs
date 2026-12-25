//! A read-only preview of the hosts in an OpenSSH client configuration.
//!
//! Only plain `Host` aliases and the four settings RuneDesk can use are read.
//! Nothing is executed, and anything skipped is reported instead of guessed.

use std::path::Path;

use crate::model::{AuthMethod, Protocol, SessionFields, SshOptions, parse_port};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigHost {
    pub alias: String,
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub key_path: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConfigPreview {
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
                "hostname" | "port" | "user" | "identityfile" if in_host => {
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
        preview.hosts = found.0.into_iter().map(ConfigHost::new).collect();
        preview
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
            _ => match parse_port(value) {
                Some(port) => _ = self.port.get_or_insert(port),
                None => return Err(format!("port {value} is not from 1 to 65535")),
            },
        }
        Ok(())
    }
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
    fn new((alias, settings): (String, Settings)) -> Self {
        let Settings { host, port, username, key_path } = settings;
        Self {
            host: host.unwrap_or_else(|| alias.clone()),
            port: port.unwrap_or(Protocol::Ssh.default_port()),
            username,
            key_path,
            alias,
        }
    }

    pub fn into_fields(self) -> SessionFields {
        let auth_method =
            if self.key_path.is_some() { AuthMethod::Key } else { AuthMethod::Password };
        SessionFields {
            name: self.alias,
            protocol: Protocol::Ssh,
            host: self.host,
            port: self.port,
            username: self.username,
            auth_method,
            credential_id: None,
            folder: Some("Imported".to_owned()),
            tags: vec!["ssh-config".to_owned()],
            notes: None,
            favorite: false,
            ssh: self
                .key_path
                .map(|path| SshOptions { key_path: Some(path), ..SshOptions::default() }),
            rdp: None,
            program: None,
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
        let host = parse("Host a\n").hosts.remove(0);
        let fields = host.into_fields();
        assert_eq!((fields.username, fields.auth_method), (None, AuthMethod::Password));
    }
}
