//! Importing a RuneDesk 0.1.x profile, end to end through a real database file.

use std::fs;
use std::path::{Path, PathBuf};

use runedesk::model::{
    Accent, AuthMethod, Credential, CredentialFields, CredentialKind, ForwardDirection,
    ForwardRule, Protocol, RdpOptions, Session, SessionFields, Settings, SshOptions, Theme,
    TrustedKey,
};
use runedesk::store::{
    Folder, HostTrust, ImportOutcome, ImportPlan, KnownHost, LegacyError, Library, SecretLink,
    SecretOwner, Store, StoreError, backups, restore,
};

const NOW: i64 = 1_800_000_000_000;

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/v1").join(name)
}

fn plan(name: &str) -> ImportPlan {
    ImportPlan::read(&fixture(name)).unwrap()
}

fn plan_error(json: &str) -> String {
    ImportPlan::parse(json.as_bytes()).unwrap_err().to_string()
}

struct TestStore {
    _directory: tempfile::TempDir,
    path: PathBuf,
}

impl TestStore {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("runedesk.sqlite3");
        Self { _directory: directory, path }
    }

    fn open(&self) -> Store {
        Store::open(&self.path, NOW).unwrap()
    }
}

/// What the library holds after importing a fixture and starting again.
fn imported(name: &str) -> Library {
    let test = TestStore::new();
    test.open().import(&plan(name), NOW).unwrap();
    test.open().load().unwrap()
}

fn some(text: &str) -> Option<String> {
    Some(text.to_owned())
}

/// A session with only what every v1 record has. The tests fill in the rest.
fn session(id: &str, name: &str, protocol: Protocol, address: (&str, u16), at: i64) -> Session {
    Session {
        id: id.into(),
        fields: SessionFields {
            name: name.to_owned(),
            protocol,
            host: address.0.to_owned(),
            port: address.1,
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
        },
        forwards: Vec::new(),
        last_used_at: None,
        created_at: at,
        updated_at: at,
        missing_credential: None,
    }
}

fn credential(id: &str, name: &str, kind: CredentialKind, at: i64) -> Credential {
    let name = name.to_owned();
    Credential {
        id: id.into(),
        fields: CredentialFields { name, kind, identifier: None, notes: None, favorite: false },
        last_used_at: None,
        created_at: at,
        updated_at: at,
    }
}

fn needs_input(owners: impl IntoIterator<Item = SecretOwner>) -> Vec<(SecretOwner, SecretLink)> {
    owners.into_iter().map(|owner| (owner, SecretLink::NeedsInput)).collect()
}

fn open_folder(name: &str) -> Folder {
    Folder { name: name.to_owned(), is_open: true }
}

#[test]
fn sessions_of_every_protocol_survive_import_and_restart() {
    let mut lab = session(
        "01J0000000000000000MXDRDP1",
        "lab",
        Protocol::Rdp,
        ("lab.example", 3389),
        1_717_203_600_000,
    );
    lab.updated_at = 1_717_290_000_123;
    lab.last_used_at = Some(1_717_290_000_123);
    lab.fields.username = some("dev");
    lab.fields.folder = some("Lab");
    lab.fields.tags = vec!["windows".into(), "gpu".into()];
    lab.fields.notes = some("Synthetic RDP profile.\nSecond line.");
    // Options of the other protocol are kept, in case someone switches back.
    lab.fields.ssh = Some(SshOptions {
        agent_forward: Some(true),
        sftp_enabled: Some(true),
        ..SshOptions::default()
    });
    lab.fields.rdp = Some(RdpOptions {
        shared_folder: None,
        screen: some("1920x1080"),
        fullscreen: Some(true),
        multimon: Some(true),
        color_depth: Some(24),
        clipboard: Some(true),
        audio: Some(false),
        ignore_cert: Some(true),
        domain: some("EXAMPLE"),
        reconnect: Some(true),
    });

    let mut build = session(
        "01J0000000000000000MXDSSH1",
        "build",
        Protocol::Ssh,
        ("build.example", 2222),
        1_717_200_000_000,
    );
    build.updated_at = 1_717_376_400_000;
    build.last_used_at = Some(1_717_376_400_000);
    build.fields.username = some("dev");
    build.fields.auth_method = AuthMethod::Key;
    build.fields.folder = some("Servers");
    build.fields.tags = vec!["ci".into(), "linux".into()];
    build.fields.favorite = true;
    build.fields.ssh = Some(SshOptions {
        key_path: some("~/.ssh/id_ed25519_fixture"),
        startup_command: some("tmux new -As main"),
        sftp_enabled: Some(true),
        agent_forward: Some(true),
        x11_forward: Some(true),
        terminal_profile: some("default"),
    });
    build.fields.rdp = Some(RdpOptions {
        screen: some("fit"),
        fullscreen: Some(true),
        multimon: Some(true),
        clipboard: Some(true),
        reconnect: Some(true),
        ..RdpOptions::default()
    });

    let mut nas = session(
        "01J0000000000000000MXDSFT1",
        "nas",
        Protocol::Sftp,
        ("192.0.2.25", 22),
        1_717_207_200_000,
    );
    nas.fields.username = some("dev");
    nas.fields.folder = some("Servers");
    nas.fields.ssh = Some(SshOptions {
        agent_forward: Some(false),
        sftp_enabled: Some(true),
        ..SshOptions::default()
    });

    let mut bunker = session(
        "01J0000000000000000MXDSSH2",
        "búnker 東京",
        Protocol::Ssh,
        ("2001:db8::25", 22),
        1_717_210_800_000,
    );
    bunker.fields.username = some("运维");
    bunker.fields.tags = vec!["ünïcode".into()];

    let secrets = needs_input([
        SecretOwner::SessionPassword(lab.id.clone()),
        SecretOwner::SessionPassphrase(build.id.clone()),
    ]);
    let library = imported("mixed-protocols.json");
    // Only the ID is new.
    build.forwards = vec![ForwardRule {
        id: library.sessions[1].forwards[0].id.clone(),
        name: None,
        direction: ForwardDirection::Local,
        bind_address: "127.0.0.1".into(),
        bind_port: 15432,
        dest_host: "db.example".into(),
        dest_port: 5432,
    }];
    let expected = Library {
        folders: ["Lab", "Servers"].map(open_folder).to_vec(),
        // In the order they were saved in.
        sessions: vec![lab, build, nas, bunker],
        credentials: Vec::new(),
        settings: Settings {
            accent: Accent::Ember,
            theme: Theme::System,
            auto_lock_minutes: 30,
            require_os_auth: false,
            terminal_font: "Cascadia Mono".into(),
            terminal_font_size: 15.0,
            copy_on_select: false,
            paste_newline_confirm: false,
            show_statistics: true,
            show_usage: false,
            declined_claude: Default::default(),
            show_folders: true,
            show_sidebar: false,
            look_for_updates: true,
        },
        known_hosts: Vec::new(),
        passkeys: Vec::new(),
        secrets: secrets.into_iter().collect(),
    };
    assert_eq!(library, expected);

    let summary = plan("mixed-protocols.json").summary();
    assert_eq!((summary.ssh, summary.rdp, summary.sftp), (2, 1, 1));
    assert_eq!((summary.needs_input, summary.orphaned_secrets, summary.needs_repair), (2, 0, 0));
    assert_eq!(summary.reset_preferences, [""; 0]);
}

#[test]
fn an_imported_forward_keeps_its_name_and_listens_on_loopback_unless_told_otherwise() {
    for (written, address) in [
        ("", "127.0.0.1"),
        (r#""bindAddress":"","#, "127.0.0.1"),
        (r#""bindAddress":"localhost","#, "127.0.0.1"),
        (r#""bindAddress":"[::1]","#, "::1"),
        (r#""bindAddress":"0.0.0.0","#, "0.0.0.0"),
    ] {
        let forward = format!(
            r#"{{"type":"remote","label":"Shared",{written}"bindPort":8080,
                "destHost":"localhost","destPort":3000}}"#
        );
        let session = format!(
            r#"{{"id":"a","name":"n","protocol":"SSH","host":"h","port":22,
                "authMethod":"password","createdAt":1,"updatedAt":1,
                "sshOptions":{{"portForwards":[{forward}]}}}}"#
        );
        let profile = format!(r#"{{"schemaVersion":1,"sessions":[{session}]}}"#);
        let plan = ImportPlan::parse(profile.as_bytes()).unwrap();
        let rule = &plan.sessions[0].forwards[0];
        assert_eq!((rule.name.as_deref(), rule.bind_address.as_str()), (Some("Shared"), address));
    }
}

#[test]
fn an_edit_and_a_deletion_leave_the_other_forwards_alone() {
    let test = TestStore::new();
    let mut store = test.open();
    store.import(&plan("mixed-protocols.json"), NOW).unwrap();
    let build = |store: &Store| {
        let library = store.load().unwrap();
        library.sessions.into_iter().find(|session| session.fields.name == "build").unwrap()
    };
    let before = build(&store);
    let first = &before.forwards[0];
    store.update_session(&before.id, &before.fields, NOW).unwrap();
    assert_eq!(build(&store).forwards, before.forwards);

    let second = ForwardRule { id: "another".into(), bind_port: 8080, ..first.clone() };
    store.save_forward(&before.id, &second).unwrap();
    store.delete_forward(&before.id, &first.id).unwrap();
    assert_eq!(build(&store).forwards, [second]);
}

#[test]
fn credentials_and_their_users_survive_import_and_restart() {
    let shared = |id: &str, name: &str, at| {
        let host = format!("{name}.example");
        let mut session = session(id, name, Protocol::Ssh, (&host, 22), at);
        session.fields.username = some("deploy");
        session.fields.auth_method = AuthMethod::Credential;
        session
    };
    let mut web_a = shared("01J0000000000000000SHARED1", "web-a", 1_717_200_000_000);
    let mut web_b = shared("01J0000000000000000SHARED2", "web-b", 1_717_200_001_000);
    for web in [&mut web_a, &mut web_b] {
        web.fields.credential_id = Some("01J0000000000000000CREDKEY".into());
        web.fields.tags = vec!["web".into()];
    }
    let mut desk = shared("01J0000000000000000SHARED3", "desk", 1_717_200_002_000);
    desk.fields.protocol = Protocol::Rdp;
    desk.fields.port = 3390;
    desk.fields.username = some("ops");
    desk.fields.credential_id = Some("01J0000000000000000CREDWN1".into());
    desk.fields.favorite = true;
    desk.fields.rdp =
        Some(RdpOptions { screen: some("fit"), clipboard: Some(true), ..RdpOptions::default() });
    let mut dangling = shared("01J0000000000000000SHARED4", "dangling", 1_717_200_003_000);
    dangling.fields.username = some("dev");
    dangling.missing_credential = Some("01J0000000000000000MSSNG01".into());

    let mut key = credential(
        "01J0000000000000000CREDKEY",
        "deploy key",
        CredentialKind::Key,
        1_717_190_000_000,
    );
    key.fields.identifier = some("SHA256:synthetic-fixture-fingerprint");
    let mut windows = credential(
        "01J0000000000000000CREDWN1",
        "ops desktop",
        CredentialKind::Windows,
        1_717_190_001_000,
    );
    windows.fields.identifier = some("ops@EXAMPLE");
    windows.fields.notes = some("Synthetic Windows credential.");
    windows.fields.favorite = true;
    windows.updated_at = 1_717_195_000_000;
    windows.last_used_at = Some(1_717_195_000_000);
    let token = credential(
        "01J0000000000000000CREDTK1",
        "unused token",
        CredentialKind::Token,
        1_717_190_002_000,
    );
    let mut password = credential(
        "01J0000000000000000CREDPW1",
        "unused password",
        CredentialKind::Password,
        1_717_190_003_000,
    );
    password.fields.identifier = some("dev");

    let secrets = needs_input([
        SecretOwner::Credential(key.id.clone()),
        SecretOwner::Credential(windows.id.clone()),
        SecretOwner::Credential(token.id.clone()),
    ]);
    let expected = Library {
        folders: Vec::new(),
        sessions: vec![web_a, web_b, desk, dangling],
        // By name.
        credentials: vec![key, windows, password, token],
        // This fixture spells out the defaults.
        settings: Settings::default(),
        known_hosts: Vec::new(),
        passkeys: Vec::new(),
        secrets: secrets.into_iter().collect(),
    };
    assert_eq!(imported("shared-credentials.json"), expected);
}

#[test]
fn the_old_keychain_names_are_kept_for_support() {
    let test = TestStore::new();
    test.open().import(&plan("shared-credentials.json"), NOW).unwrap();
    let database = rusqlite::Connection::open(&test.path).unwrap();
    let mut statement = database
        .prepare("SELECT name, legacy_keychain_ref FROM credentials ORDER BY created_at")
        .unwrap();
    let names = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?))).unwrap();
    let names: Vec<(String, String)> = names.map(Result::unwrap).collect();
    let expected = ["deploy key", "ops desktop", "unused token", "unused password"]
        .map(|name| (name.to_owned(), format!("runedesk:{name}")));
    assert_eq!(names, expected);
}

#[test]
fn shared_and_dangling_credentials_are_kept_apart() {
    let plan = plan("shared-credentials.json");
    assert_eq!(plan.orphaned_secrets, 1);
    let repairs: Vec<_> =
        plan.needs_repair().map(|(session, why)| (session.fields.name.as_str(), why)).collect();
    assert_eq!(repairs, [("dangling", "Choose a shared login.")]);

    let test = TestStore::new();
    test.open().import(&plan, NOW).unwrap();
    let mut store = test.open();
    let library = store.load().unwrap();
    let key = "01J0000000000000000CREDKEY".into();
    let sharing = library.sessions.iter().filter(|s| s.fields.credential_id.as_ref() == Some(&key));
    assert_eq!(sharing.count(), 2);
    let kinds: Vec<_> = library.credentials.iter().map(|c| c.fields.kind).collect();
    for kind in CredentialKind::ALL {
        assert!(kinds.contains(kind), "{kind:?} was lost");
    }

    let dangling = library.session(&"01J0000000000000000SHARED4".into()).unwrap();
    assert_eq!(dangling.fields.credential_id, None);
    assert_eq!(dangling.missing_credential, Some("01J0000000000000000MSSNG01".into()));

    let mut repaired = dangling.fields.clone();
    repaired.credential_id = Some("01J0000000000000000CREDPW1".into());
    store.update_session(&dangling.id, &repaired, NOW).unwrap();
    let library = store.load().unwrap();
    let session = library.session(&"01J0000000000000000SHARED4".into()).unwrap();
    assert_eq!((library.problem(session), &session.missing_credential), (None, &None));
}

#[test]
fn incomplete_profiles_import_but_cannot_connect() {
    let mut bastion = session(
        "01J0000000000000000MPRTED1",
        "bastion",
        Protocol::Ssh,
        ("bastion.example", 22),
        1_717_200_000_000,
    );
    let mut jump = session(
        "01J0000000000000000MPRTED2",
        "jump",
        Protocol::Ssh,
        ("198.51.100.7", 2200),
        1_717_200_000_001,
    );
    jump.fields.username = some("dev");
    jump.fields.auth_method = AuthMethod::Key;
    let key_path = some("/home/dev/.ssh/id_fixture");
    jump.fields.ssh = Some(SshOptions { key_path, ..SshOptions::default() });
    for session in [&mut bastion, &mut jump] {
        session.fields.folder = some("Imported");
        session.fields.tags = vec!["ssh-config".into()];
    }
    let folders = vec![open_folder("Imported")];
    let expected = Library { folders, sessions: vec![bastion, jump], ..Library::default() };
    assert_eq!(expected.problem(&expected.sessions[0]).as_deref(), Some("Enter a username."));
    assert_eq!(expected.problem(&expected.sessions[1]), None);
    assert_eq!(imported("incomplete-import.json"), expected);
}

#[test]
fn missing_settings_fall_back_one_by_one() {
    let expected = Settings { accent: Accent::Cyan, auto_lock_minutes: 0, ..Settings::default() };
    assert_eq!(imported("settings-missing.json").settings, expected);
    assert_eq!(plan("settings-missing.json").reset_preferences, [""; 0], "nothing was wrong");
}

#[test]
fn a_preference_that_makes_no_sense_costs_only_itself() {
    let read = |settings: &str| {
        let json = format!(r#"{{"schemaVersion":1,"settings":{settings}}}"#);
        let plan = ImportPlan::parse(json.as_bytes()).unwrap();
        (plan.settings, plan.reset_preferences)
    };
    let light = Settings { theme: Theme::Light, ..Settings::default() };
    for (name, value) in [
        ("accent", r#""blue""#),
        ("terminalFont", "7"),
        ("terminalFontSize", r#""13""#),
        ("terminalFontSize", "0"),
        ("autoLockMinutes", r#""soon""#),
        ("requireOSAuth", "null"),
        ("copyOnSelect", r#""no""#),
        ("pasteNewlineConfirm", "0"),
    ] {
        let (settings, reset) = read(&format!(r#"{{"{name}":{value},"theme":"light"}}"#));
        assert_eq!((settings, reset), (light.clone(), vec![name.to_owned()]), "{name} {value}");
    }

    // The old app had whatever the system uses for these.
    for font in ["monospace", ""] {
        let (settings, reset) = read(&format!(r#"{{"terminalFont":"{font}"}}"#));
        assert_eq!((settings, reset), (Settings::default(), Vec::new()), "“{font}”");
    }

    // The old app never locked by itself with any of these.
    let never = Settings { auto_lock_minutes: 0, ..Settings::default() };
    for minutes in ["0", "-1", "null"] {
        let (settings, reset) = read(&format!(r#"{{"autoLockMinutes":{minutes}}}"#));
        assert_eq!((settings, reset), (never.clone(), Vec::new()), "{minutes}");
    }
}

/// As v1 kept them, which is too little to trust.
fn unverified_hosts() -> Vec<KnownHost> {
    let host = |host: &str, port, algorithm: &str, fingerprint: &str, verified_at| KnownHost {
        host: host.into(),
        port,
        algorithm: algorithm.into(),
        trust: HostTrust::Unverified { legacy_fingerprint: fingerprint.into() },
        verified_at,
    };
    let ecdsa = "AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYFixtureFixtureFixtureFixtureFixtu";
    let ed25519 = "AAAAC3NzaC1lZDI1NTE5AAAAIFixtureFixtureFixtureFixtureFixtureFixt";
    let rsa = "AAAAB3NzaC1yc2EAAAADAQABAAABgQDFixtureFixtureFixtureFixtureFixtu";
    vec![
        host("2001:db8::25", 22, "ecdsa-sha2-nistp256", ecdsa, 1_717_200_001_000),
        host("build.example", 22, "ssh-ed25519", ed25519, 1_717_200_000_000),
        host("build.example", 2222, "ssh-rsa", rsa, 1_717_200_000_000),
    ]
}

#[test]
fn imported_known_hosts_are_never_trusted() {
    let settings = Settings { accent: Accent::Violet, theme: Theme::Light, ..Settings::default() };
    let expected = Library { settings, known_hosts: unverified_hosts(), ..Library::default() };
    assert_eq!(imported("known-hosts.json"), expected);
}

#[test]
fn a_key_trusted_before_the_import_stays_trusted() {
    let test = TestStore::new();
    let mut store = test.open();
    let (trusted, elsewhere) = ("AAAAsynthetic", "AAAAanother");
    let offered = |host: &str, public_key: &str| TrustedKey {
        host: host.to_owned(),
        port: 22,
        algorithm: "ssh-ed25519".to_owned(),
        public_key: public_key.to_owned(),
    };
    store.trust_host(&offered("build.example", trusted), NOW).unwrap();
    store.trust_host(&offered("other.example", elsewhere), NOW).unwrap();

    store.import(&plan("known-hosts.json"), NOW).unwrap();
    let hosts = test.open().load().unwrap().known_hosts;
    let key = |host: &str, port| {
        let found = hosts.iter().find(|known| (known.host.as_str(), known.port) == (host, port));
        found.map(|known| known.trust.clone())
    };
    let is_trusted = |key: &str| Some(HostTrust::Trusted { public_key: key.to_owned() });
    assert_eq!(key("build.example", 22), is_trusted(trusted));
    assert_eq!(key("other.example", 22), is_trusted(elsewhere));
    assert_eq!(hosts.len(), 4, "the other two were added");
}

#[test]
fn a_whole_key_takes_the_place_of_what_v1_kept_for_that_address() {
    let test = TestStore::new();
    let mut store = test.open();
    store.import(&plan("known-hosts.json"), NOW).unwrap();
    let whole = TrustedKey {
        host: "build.example".to_owned(),
        port: 2222,
        // The old record is about another kind of key.
        algorithm: "ssh-ed25519".to_owned(),
        public_key: "AAAAsynthetic".to_owned(),
    };
    assert_eq!(store.import_trusted(&[whole], NOW).unwrap(), (1, 0));
    let hosts = store.load().unwrap().known_hosts;
    let mut there = hosts.iter().filter(|host| host.is_at("build.example", 2222));
    assert!(matches!(there.next().unwrap().trust, HostTrust::Trusted { .. }));
    assert_eq!((there.next(), hosts.len()), (None, 3), "the other two are still there");
}

#[test]
fn an_import_that_was_stored_differently_is_undone() {
    for (change, what) in [
        ("known_hosts BEGIN UPDATE known_hosts SET verified_at = 1", "known hosts"),
        ("settings BEGIN UPDATE settings SET value = replace(value, 'violet', 'cyan')", "settings"),
    ] {
        let test = TestStore::new();
        drop(test.open());
        let saboteur = rusqlite::Connection::open(&test.path).unwrap();
        saboteur
            .execute_batch(&format!("CREATE TRIGGER lie AFTER INSERT ON {change}; END"))
            .unwrap();
        let error = test.open().import(&plan("known-hosts.json"), NOW).unwrap_err();
        assert!(matches!(error, StoreError::ImportMismatch(_)), "{error}");
        assert!(error.to_string().contains(what), "{error}");
        assert_eq!(test.open().load().unwrap(), Library::default());
    }
}

#[test]
fn secrets_never_reach_the_database_and_the_source_is_untouched() {
    let source = fixture("mixed-protocols.json");
    let before = fs::read(&source).unwrap();
    let modified = fs::metadata(&source).unwrap().modified().unwrap();

    let test = TestStore::new();
    test.open().import(&plan("mixed-protocols.json"), NOW).unwrap();

    assert_eq!(fs::read(&source).unwrap(), before);
    assert_eq!(fs::metadata(&source).unwrap().modified().unwrap(), modified);
    let placeholder = b"aW5lcnQtZml4dHVyZS1wbGFjZWhvbGRlcg";
    let database = fs::read(&test.path).unwrap();
    assert!(!database.windows(placeholder.len()).any(|window| window == placeholder));
}

#[test]
fn importing_the_same_file_again_changes_nothing() {
    let test = TestStore::new();
    let mut store = test.open();
    store.import(&plan("mixed-protocols.json"), NOW).unwrap();
    let id = "01J0000000000000000MXDSSH1".into();
    store.toggle_favorite(&id).unwrap();
    let before = store.load().unwrap();

    let outcome = store.import(&plan("mixed-protocols.json"), NOW + 1).unwrap();
    assert!(matches!(outcome, ImportOutcome::AlreadyImported(_)));
    assert_eq!(store.load().unwrap(), before);
}

#[test]
fn a_different_source_never_merges_into_a_used_library() {
    let test = TestStore::new();
    let mut store = test.open();
    store.import(&plan("mixed-protocols.json"), NOW).unwrap();
    let before = store.load().unwrap();
    let error = store.import(&plan("shared-credentials.json"), NOW).unwrap_err();
    assert!(matches!(error, StoreError::LibraryNotEmpty));
    assert_eq!(store.load().unwrap(), before);
}

#[test]
fn planning_without_confirming_writes_nothing_and_can_be_retried() {
    let test = TestStore::new();
    let mut store = test.open();
    let plan = plan("mixed-protocols.json");
    assert!(store.load().unwrap().is_empty());
    store.import(&plan, NOW).unwrap();
    assert_eq!(store.load().unwrap().sessions.len(), 4);
}

#[test]
fn an_interrupted_import_rolls_back_completely() {
    let test = TestStore::new();
    drop(test.open());
    let saboteur = rusqlite::Connection::open(&test.path).unwrap();
    // The marker is the last row written, so everything else is already in place.
    saboteur
        .execute_batch(
            "CREATE TRIGGER stop BEFORE INSERT ON imports
             BEGIN SELECT RAISE(ABORT, 'simulated crash'); END;",
        )
        .unwrap();
    let mut store = test.open();
    store.import(&plan("shared-credentials.json"), NOW).unwrap_err();
    drop(store);

    let mut store = test.open();
    let library = store.load().unwrap();
    assert!(library.is_empty() && library.secrets.is_empty() && library.known_hosts.is_empty());

    saboteur.execute_batch("DROP TRIGGER stop").unwrap();
    assert!(store.import(&plan("shared-credentials.json"), NOW).is_ok());
}

#[test]
fn a_read_only_library_reports_the_failure() {
    let test = TestStore::new();
    drop(test.open());
    let writable = fs::metadata(&test.path).unwrap().permissions();
    let mut read_only = writable.clone();
    read_only.set_readonly(true);
    fs::set_permissions(&test.path, read_only).unwrap();

    let result = Store::open(&test.path, NOW)
        .and_then(|mut store| store.import(&plan("mixed-protocols.json"), NOW));
    fs::set_permissions(&test.path, writable).unwrap();

    assert!(matches!(result, Err(StoreError::Database(_))), "got {result:?}");
    assert!(test.open().load().unwrap().is_empty());
}

#[test]
fn a_damaged_library_can_be_recovered_and_is_never_shown_as_empty() {
    let test = TestStore::new();
    let mut store = test.open();
    store.import(&plan("mixed-protocols.json"), NOW).unwrap();
    store.back_up_daily(NOW).unwrap();
    drop(store);
    fs::write(&test.path, vec![b'x'; 8192]).unwrap();

    let error = Store::open(&test.path, NOW).map(|_| ()).unwrap_err();
    assert!(error.is_repairable(), "got {error:?}");

    let backup = backups(&test.path).unwrap().remove(0);
    let damaged = restore(&test.path, &backup, NOW).unwrap().unwrap();
    assert_eq!(test.open().load().unwrap().sessions.len(), 4);
    assert_eq!(fs::read(damaged).unwrap(), vec![b'x'; 8192]);
}

#[test]
fn a_byte_order_mark_is_ignored() {
    let bytes = std::fs::read(fixture("mixed-protocols.json")).unwrap();
    let marked = [b"\xEF\xBB\xBF".as_slice(), &bytes].concat();
    let fields = |plan: ImportPlan| -> Vec<_> {
        plan.sessions.into_iter().map(|session| session.fields).collect()
    };
    let marked = ImportPlan::parse(&marked).unwrap();
    assert_eq!(fields(marked), fields(plan("mixed-protocols.json")));
}

#[test]
fn damaged_and_unsupported_sources_are_refused() {
    let read = |name| ImportPlan::read(&fixture(name)).unwrap_err();
    assert!(matches!(read("malformed.json"), LegacyError::Malformed(_)));
    assert!(matches!(read("future-schema.json"), LegacyError::UnsupportedSchema(_)));
    let duplicate = read("duplicate-ids.json").to_string();
    assert_eq!(duplicate, "sessions[1]: uses the same ID as sessions[0]");
    assert!(matches!(ImportPlan::read(Path::new("missing.json")), Err(LegacyError::Read { .. })));
    assert!(plan_error("[]").contains("top level"));
    assert!(plan_error("{}").contains("schemaVersion"));
}

#[test]
fn invalid_records_name_the_field() {
    let session = |port: &str| {
        format!(
            r#"{{"schemaVersion":1,"sessions":[{{"id":"a","name":"n","protocol":"SSH","host":"h",
                "port":{port},"authMethod":"password","createdAt":1,"updatedAt":1}}]}}"#
        )
    };
    assert!(ImportPlan::parse(session("22").as_bytes()).is_ok());
    for port in ["0", "65536", "-1", "22.5", "\"22\""] {
        let error = plan_error(&session(port));
        assert!(error.starts_with("sessions[0].port: "), "{port}: {error}");
    }
    // Nothing that is imported opens a terminal on this computer.
    let local = plan_error(&session("22").replace("SSH", "Local"));
    assert!(local.starts_with("sessions[0].protocol: "), "{local}");
    let missing = plan_error(r#"{"schemaVersion":1,"sessions":[{"id":"a"}]}"#);
    assert!(missing.starts_with("sessions[0]: missing field"), "{missing}");
    assert!(plan_error(r#"{"schemaVersion":1,"sessions":{}}"#).starts_with("sessions: "));
}
