//! A shell, files, forwards, statistics and usage on a real OpenSSH server. `openssh.sh` starts one, which
//! only a disposable machine should do. The server is this computer, so what it
//! holds can be looked at from both sides.
#![cfg(target_os = "linux")]

mod client;
mod device;
mod harness;
mod keys;
mod server;

use std::fs;
use std::io::Write;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use client::files::{Screen, names, noise, path};
use client::forwards::{rule, run, stop, wait_for};
use client::{Attempt, Client, until};
use runedesk::files::{Answer, Contents, Kind, RemotePath, Ticket, Work};
use runedesk::forward::State;
use runedesk::librarian::SecretChange;
use runedesk::metrics::limits::{Claude, Limits, Order};
use runedesk::metrics::{Report, Sample};
use runedesk::model::{
    AuthMethod, ForwardDirection, Protocol, SessionDraft, SessionFields, SshOptions,
};
use runedesk::runtime::{Input, Progress};
use runedesk::terminal::Place;
use server::tunnels::{Service, talk};

fn variable(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("openssh.sh sets {name}"))
}

/// A session that signs in with a key file.
fn fields(protocol: Protocol) -> SessionFields {
    let mut fields = SessionDraft::new().fields;
    fields.name = "openssh".to_owned();
    fields.protocol = protocol;
    fields.host = "127.0.0.1".to_owned();
    fields.port = variable("RUNEDESK_SSHD_PORT").parse().unwrap();
    fields.username = Some(variable("USER"));
    fields.auth_method = AuthMethod::Key;
    let key_path = Some(variable("RUNEDESK_SSHD_KEY"));
    fields.ssh = Some(SshOptions { key_path, ..SshOptions::default() });
    fields
}

/// Signs in, and trusts the server on the way.
fn sign_in(client: &mut Client, protocol: Protocol) -> Attempt {
    let session = client.save(fields(protocol), SecretChange::Keep);
    let mut attempt = client.connect(&session);
    client.offer(&mut attempt);
    client.send(&attempt, Input::Trust(true));
    client.opened(&mut attempt);
    attempt
}

fn on_server(path: &Path) -> RemotePath {
    RemotePath::new(path.to_str().unwrap())
}

#[test]
#[ignore = "needs the server that openssh.sh starts"]
fn openssh_keeps_files_as_they_are() {
    let mut client = Client::new();
    let attempt = sign_in(&mut client, Protocol::Sftp);
    let mut screen = Screen::of(&client, &attempt);
    let Answer::Listed(home) = screen.do_it(Work::List(None)) else { panic!() };
    assert_eq!(home.folder, home.home);
    assert!(home.folder.is_absolute());

    let there = tempfile::tempdir().unwrap();
    let here = tempfile::tempdir().unwrap();
    let folder = there.path().join("Ünïcode ☂ $(ls)");
    let at = |name: &str| on_server(&folder.join(name));
    assert_eq!(screen.do_it(Work::CreateFolder(on_server(&folder))), Answer::Done);
    for length in [0, 1, 32 * 1024, 5 * 1024 * 1024 + 7] {
        let bytes = noise(length);
        let (out, back) = (here.path().join("out"), here.path().join("back"));
        fs::write(&out, &bytes).unwrap();
        let to = at(&format!("{length}")).to_string();
        assert_eq!(screen.upload(&out, &to, false), Answer::Done);
        assert!(fs::read(folder.join(length.to_string())).unwrap() == bytes, "{length} up");
        assert_eq!(screen.download(&to, &back), Answer::Done);
        assert!(fs::read(&back).unwrap() == bytes, "{length} down");
    }
    assert_eq!(client::files::names_in(here.path()), ["back", "out"]);

    // A file that is replaced stays the same file.
    let kept = folder.join("32768");
    fs::set_permissions(&kept, fs::Permissions::from_mode(0o640)).unwrap();
    symlink("32768", folder.join("link")).unwrap();
    let small = here.path().join("small");
    fs::write(&small, "shorter than before").unwrap();
    let link = at("link").to_string();
    assert_eq!(screen.upload(&small, &link, false), Answer::Exists);
    assert_eq!(screen.upload(&small, &link, true), Answer::Done);
    assert_eq!(fs::read_to_string(&kept).unwrap(), "shorter than before");
    assert!(folder.join("link").is_symlink());
    let listing = screen.list(on_server(&folder).to_string().as_str());
    assert_eq!(names(&listing), ["0", "1", "32768", "5242887", "link"]);
    let kinds: Vec<_> = listing.entries().iter().map(|entry| entry.kind).collect();
    assert_eq!(kinds, [Kind::File, Kind::File, Kind::File, Kind::File, Kind::Link]);
    let entry = &listing.entries()[2];
    assert_eq!((entry.size, entry.mode.map(|mode| mode & 0o777)), (Some(19), Some(0o640)));

    let Answer::Read(preview) = screen.do_it(Work::Open(at("link"))) else { panic!() };
    assert_eq!((&preview.contents.0[..], preview.is_cut), (&b"shorter than before"[..], false));
    let contents = Contents(noise(100_000));
    let before = Some(preview.contents);
    let save = Work::Save { file: at("link"), contents: contents.clone(), before };
    assert_eq!(screen.do_it(save.clone()), Answer::Done);
    assert!(fs::read(&kept).unwrap() == contents.0);
    assert_eq!(fs::metadata(&kept).unwrap().permissions().mode() & 0o777, 0o640);
    assert!(folder.join("link").is_symlink());
    assert_eq!(screen.do_it(save), Answer::Changed);
    let work = Work::Rename { from: at("0"), to: at("1") };
    assert!(matches!(screen.do_it(work), Answer::Failed(_)), "it does not replace anything");
    assert_eq!(fs::read(folder.join("0")).unwrap().len(), 0);
    assert_eq!(fs::read(folder.join("1")).unwrap().len(), 1);
    assert_eq!(screen.do_it(Work::Rename { from: at("0"), to: at("new") }), Answer::Done);

    let reason = screen.refusal(Work::Remove { path: on_server(&folder), kind: Kind::Folder });
    assert!(reason.ends_with("It may not be empty."), "{reason}");
    assert_eq!(screen.do_it(Work::Remove { path: at("link"), kind: Kind::Link }), Answer::Done);
    assert!(kept.exists() && !folder.join("link").exists());

    let closed = there.path().join("closed");
    fs::create_dir(&closed).unwrap();
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
    let reason = screen.refusal(Work::Open(on_server(&closed)));
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(reason.ends_with("The server does not allow it."), "{reason}");
}

#[test]
#[ignore = "needs the server that openssh.sh starts"]
fn openssh_can_be_a_jump_host() {
    let mut client = Client::new();
    let gate = SessionFields { name: "gate".to_owned(), ..fields(Protocol::Ssh) };
    let through = Some(client.save(gate, SecretChange::Keep));
    // The same server once more, under the name that it has for itself.
    let host = "localhost".to_owned();
    let behind = SessionFields { host, through, ..fields(Protocol::Ssh) };
    let session = client.save(behind.clone(), SecretChange::Keep);
    let mut attempt = client.connect(&session);
    for host in ["127.0.0.1", "localhost"] {
        assert_eq!(client.offer(&mut attempt).key.host, host);
        client.send(&attempt, Input::Trust(true));
    }
    client.opened(&mut attempt);
    client.type_text(&attempt, "cd /usr && echo \"I am in $PWD\"\r");
    attempt.wait_for("I am in /usr");

    let folder = tempfile::tempdir().unwrap();
    let bytes = noise(12 * 1024 * 1024 + 7);
    let (out, there, back) =
        (folder.path().join("out"), folder.path().join("there"), folder.path().join("back"));
    fs::write(&out, &bytes).unwrap();
    let mut screen = Screen::of(&client, &attempt);
    let place = there.to_str().unwrap();
    assert_eq!(screen.upload(&out, place, false), Answer::Done);
    assert_eq!(screen.download(place, &back), Answer::Done);
    assert!(fs::read(&back).unwrap() == bytes);
    client.connections.close(attempt.connection);
    client.expect_no_tasks();

    // Nothing listens at this port.
    let session = client.save(SessionFields { port: 1, ..behind }, SecretChange::Keep);
    let mut attempt = client.connect(&session);
    client.offer(&mut attempt);
    client.send(&attempt, Input::Trust(true));
    let expected = "The jump host gate could not connect to localhost:1.";
    assert_eq!(client.failed(&mut attempt), expected);
}

#[test]
#[ignore = "needs the server that openssh.sh starts"]
fn openssh_runs_the_first_command_in_the_chosen_folder() {
    let temporary = tempfile::tempdir().unwrap();
    let odd = temporary.path().join("Joe's work");
    fs::create_dir(&odd).unwrap();
    let home = PathBuf::from(variable("HOME"));
    let below = tempfile::tempdir_in(&home).unwrap();
    let relative = below.path().strip_prefix(&home).unwrap();
    for (folder, name) in [
        (odd.as_path(), odd.display().to_string()),
        (below.path(), format!("~/{}", relative.display())),
    ] {
        fs::write(folder.join("marker.txt"), "started in the right folder\n").unwrap();
        let mut client = Client::new();
        let mut fields = fields(Protocol::Ssh);
        fields.working_directory = Some(name);
        fields.ssh.as_mut().unwrap().startup_command = Some("cat marker.txt".into());
        let session = client.save(fields, SecretChange::Keep);
        let mut attempt = client.connect(&session);
        client.offer(&mut attempt);
        client.send(&attempt, Input::Trust(true));
        client.opened(&mut attempt);
        attempt.wait_for("started in the right folder");
        client.send(&attempt, Input::Follow(true));
        let expected = Place::Here(on_server(&folder.canonicalize().unwrap()));
        until("the files can follow the first folder", || {
            (attempt.terminal.lock().place() == expected).then_some(())
        });
        client.connections.close(attempt.connection);
        client.expect_no_tasks();
    }
}

#[test]
#[ignore = "needs the server that openssh.sh starts"]
fn openssh_has_a_shell_and_files_on_one_connection() {
    let mut client = Client::new();
    let attempt = sign_in(&mut client, Protocol::Ssh);
    let mut screen = Screen::of(&client, &attempt);
    assert!(!screen.list("/").entries().is_empty());
    client.type_text(&attempt, "cd /usr && echo \"I am in $PWD\"\r");
    attempt.wait_for("I am in /usr");
    client.send(&attempt, Input::Follow(true));
    let expect_shell_in = |folder: &Path| {
        until(&format!("the shell is in {}", folder.display()), || {
            (attempt.terminal.lock().place() == Place::Here(on_server(folder))).then_some(())
        });
    };
    expect_shell_in(Path::new("/usr"));
    assert!(names(&screen.list("/usr")).contains(&"bin".to_owned()));

    let odd = tempfile::tempdir().unwrap();
    let odd = odd.path().canonicalize().unwrap().join("Ünïcode ☂ 'quotes' $(ls)");
    fs::create_dir(&odd).unwrap();
    std::os::unix::fs::symlink(&odd, odd.with_file_name("link")).unwrap();
    let link = odd.with_file_name("link");
    client.type_text(&attempt, &format!("cd {}\r", link.display()));
    expect_shell_in(&odd);
    // A shell inside the shell counts, and a program that goes elsewhere does not.
    client.type_text(&attempt, "PS1='inside: ' sh\r");
    attempt.wait_for("\ninside:");
    client.type_text(&attempt, "cd /etc\r");
    expect_shell_in(Path::new("/etc"));
    client.type_text(&attempt, "env -C /var sleep 1; echo it is over\r");
    attempt.wait_for("\nit is over");
    assert_eq!(attempt.terminal.lock().place(), Place::Here(path("/etc")));
    client.type_text(&attempt, "exit\r");
    expect_shell_in(&odd);

    // It goes where someone goes in the files, but only from its prompt.
    let mut tickets = 1_000;
    let mut bring = |folder: &Path| {
        tickets += 1;
        client.send(&attempt, Input::BringShell(Ticket(tickets), on_server(folder)));
        until("the shell has answered", || screen.said(Ticket(tickets)).pop())
    };
    assert_eq!(bring(Path::new("/usr")), Answer::Done);
    expect_shell_in(Path::new("/usr"));
    assert_eq!(bring(&odd), Answer::Done);
    expect_shell_in(&odd);
    // Another program, a script and the shell itself, which all wait for something else.
    for (command, end) in [
        ("cat; echo cat ended", "\u{4}"),
        ("bash -c 'read -n 1 -p more? it'; echo; echo key ended", "y"),
        ("exec 3>&1; (exec -a bash cat); echo other ended", "\u{4}"),
        ("bash -c 'read -p more? it; echo \"got <$it>\"'; echo script ended", "yes\r"),
        ("read -p more? it; echo read ended", "yes\r"),
    ] {
        client.type_text(&attempt, &format!("{command}\r"));
        std::thread::sleep(Duration::from_millis(500));
        assert!(matches!(bring(Path::new("/etc")), Answer::Failed(_)), "{command}");
        client.type_text(&attempt, end);
        let last = command.rsplit("echo ").next().unwrap();
        attempt.wait_for(&format!("\n{last}"));
    }
    assert!(!attempt.terminal.lock().screen().text().contains("cd '/etc'"));
    // The shell waits for the rest of this, which must not be the folder.
    let kept = odd.join("kept");
    fs::create_dir(&kept).unwrap();
    for (command, more) in [("rm -rf \\", "more:"), ("echo 'one", ">")] {
        client.type_text(&attempt, &format!("PS2='{more} '\r{command}\r"));
        attempt.wait_for(&format!("\n{more}"));
        assert!(matches!(bring(&kept), Answer::Failed(_)), "{command}");
        client.type_text(&attempt, "\x03");
        // The shell drops what it reads before it is done with that.
        std::thread::sleep(Duration::from_millis(500));
    }
    assert_eq!(bring(&kept), Answer::Done);
    expect_shell_in(&kept);
    assert_eq!(bring(&odd), Answer::Done);
    expect_shell_in(&odd);
    // A shell inside the shell has a prompt too.
    client.type_text(&attempt, "PS1='nested: ' bash --norc\r");
    attempt.wait_for("\nnested:");
    assert_eq!(bring(Path::new("/etc")), Answer::Done);
    expect_shell_in(Path::new("/etc"));
    client.type_text(&attempt, "exit\r");
    expect_shell_in(&odd);
    client.type_text(&attempt, "exit 0\r");
    until("the shell ends", || {
        let last = client.reports_of(attempt.connection).pop();
        (last == Some(Progress::Ended(None))).then_some(())
    });
    client.expect_no_tasks();
}

#[test]
#[ignore = "needs the server that openssh.sh starts"]
fn openssh_finds_a_picture_where_the_program_is_that_wrote_about_it() {
    let folder = tempfile::tempdir().unwrap();
    let [shell, program] = ["shell", "program"].map(|name| folder.path().join(name));
    for place in [&shell, &program] {
        fs::create_dir(place).unwrap();
        fs::write(place.join("a.png"), place.to_str().unwrap()).unwrap();
    }
    let mut client = Client::new();
    let attempt = sign_in(&mut client, Protocol::Ssh);
    let mut screen = Screen::of(&client, &attempt);
    let mut look = || {
        let picture =
            screen.do_it(Work::Look { path: "a.png".to_owned(), or: vec![], folder: None });
        let Answer::Picture(contents) = picture else { panic!("{picture:?}") };
        PathBuf::from(String::from_utf8(contents.0).unwrap())
    };
    client.type_text(&attempt, &format!("cd {}; echo in $?\r", shell.display()));
    attempt.wait_for("\nin 0");
    assert_eq!(look(), shell);
    let command = format!("env -C {} sh -c 'echo it runs; cat'\r", program.display());
    client.type_text(&attempt, &command);
    attempt.wait_for("\nit runs");
    assert_eq!(look(), program);
    client.type_text(&attempt, "\u{4}");
    client.connections.close(attempt.connection);
    client.expect_no_tasks();
}

#[test]
#[ignore = "needs the server that openssh.sh starts"]
fn openssh_forwards_ports_in_both_directions() {
    let service = Service::echo("");
    let mut client = Client::new();
    let attempt = sign_in(&mut client, Protocol::Ssh);
    for direction in [ForwardDirection::Local, ForwardDirection::Remote] {
        let rule = rule(direction, &service);
        // Twice, because the port has to be free again.
        for _ in 0..2 {
            run(&client, &attempt, &rule);
            let bytes = noise(1024 * 1024 + 7);
            assert!(talk(rule.bind_port, &bytes).unwrap() == bytes, "{direction:?}");
            stop(&client, &attempt, &rule);
            wait_for(&client, &attempt, &rule, &State::Stopped);
            assert!(talk(rule.bind_port, b"").is_err(), "{direction:?}");
        }
    }
    client.connections.close(attempt.connection);
    client.expect_no_tasks();
}

#[test]
#[ignore = "needs the server that openssh.sh starts"]
fn linux_says_how_busy_it_is() {
    let mut client = Client::new();
    let attempt = sign_in(&mut client, Protocol::Ssh);
    client.send(&attempt, Input::Metrics(true));
    let reports = || {
        let reports = client.reports_of(attempt.connection).into_iter();
        let own = reports.filter_map(|report| match report {
            Progress::Metrics(report) => Some(report),
            _ => None,
        });
        own.collect::<Vec<_>>()
    };
    let samples: Vec<Sample> = until("there are three samples", || {
        let samples = reports().into_iter().filter_map(|report| match report {
            Report::Sample(sample) => Some(sample),
            _ => None,
        });
        Some(samples.collect::<Vec<_>>()).filter(|samples| samples.len() >= 3)
    });
    let kernel = fs::read_to_string("/proc/sys/kernel/osrelease").unwrap();
    assert_eq!(reports()[0], Report::System(format!("Linux {}", kernel.trim())));
    let last = samples.last().unwrap();
    assert!(last.cpu.is_some_and(|share| (0.0..=1.0).contains(&share)), "{last:?}");
    assert!(last.network.is_some_and(|rate| rate >= 0.0), "{last:?}");
    let disk = last.disk.unwrap();
    assert!(disk.used > 0 && disk.used < disk.total, "{disk:?}");
    let memory = fs::read_to_string("/proc/meminfo").unwrap();
    let total: u64 = memory.split_whitespace().nth(1).unwrap().parse().unwrap();
    assert_eq!(last.memory.unwrap().total, total * 1024);
    let uptime = fs::read_to_string("/proc/uptime").unwrap();
    let uptime: f64 = uptime.split_whitespace().next().unwrap().parse().unwrap();
    assert!((uptime - last.uptime.unwrap()).abs() < 30.0, "{uptime} {last:?}");
}

#[test]
#[ignore = "needs the server that openssh.sh starts"]
fn usage_comes_from_both_tools_and_the_setup_leaves_nothing_behind() {
    let home = PathBuf::from(variable("HOME"));
    let (claude, codex, bin) = (home.join(".claude"), home.join(".codex"), home.join(".local/bin"));
    let account = home.join(".claude.json");
    assert!(!claude.exists() && !codex.exists() && !account.exists(), "somebody uses them here");
    fs::create_dir(&claude).unwrap();
    fs::create_dir(&codex).unwrap();
    fs::create_dir_all(&bin).unwrap();
    let profile = serde_json::json!({"oauthAccount":{
        "emailAddress":"jane@acme.example", "organizationName":"Acme",
        "organizationType":"claude_enterprise"
    }});
    fs::write(&account, format!("{profile:#}")).unwrap();
    // Codex answers one question after another, and stays until nobody asks any more.
    let answers = r#"#!/bin/sh
[ "$1" = app-server ] || exit 1
soon=$(($(date +%s) + 600))
read -r _ && echo '{"id":0,"result":{}}'
read -r _ && read -r _ && echo '{"id":1,"result":{"rateLimits":{
    "primary":{"usedPercent":12,"windowDurationMins":10080,"resetsAt":'$soon'},
    "secondary":{"usedPercent":34.5,"windowDurationMins":300,"resetsAt":'$soon'}}}}' | tr -d '\n'
echo
read -r question && [ "$question" = '{"id":2,"method":"account/read","params":{}}' ] || exit 1
echo '{"id":2,"result":{"account":{"type":"chatgpt","email":"dev@example.com","workspaceName":"Lab"}}}'
cat > /dev/null
"#;
    for (name, program) in [("claude", "#!/bin/sh\n"), ("codex", answers)] {
        fs::write(bin.join(name), program).unwrap();
        fs::set_permissions(bin.join(name), fs::Permissions::from_mode(0o755)).unwrap();
    }
    let settings = claude.join("settings.json");
    let before = r#"{ "statusLine": {"type": "command", "command": "wc -l; echo 'mine'"} }"#;
    fs::write(&settings, before).unwrap();
    fs::set_permissions(&settings, fs::Permissions::from_mode(0o640)).unwrap();

    let mut client = Client::new();
    let attempt = sign_in(&mut client, Protocol::Ssh);
    let seen = std::cell::Cell::new(0);
    let next = |what: &str| {
        until(what, || {
            let reports = client.reports_of(attempt.connection).into_iter().skip(seen.get());
            for report in reports {
                seen.set(seen.get() + 1);
                if let Progress::Metrics(report @ (Report::Limits(_) | Report::Claude(_))) = report
                {
                    return Some(report);
                }
            }
            None
        })
    };
    let look = || {
        client.send(&attempt, Input::Usage(Order::Stop));
        client.send(&attempt, Input::Usage(Order::Start));
        let Report::Limits(reading) = next("the limits") else { panic!() };
        let jane = reading.claude_account.as_ref().unwrap();
        assert_eq!(jane.email, "jane@acme.example");
        assert_eq!(jane.workspace.as_deref(), Some("Acme"));
        let dev = reading.codex_account.as_ref().unwrap();
        assert_eq!(dev.email, "dev@example.com");
        assert_eq!(dev.workspace.as_deref(), Some("Lab"));
        reading
    };
    let shares = |limits: Limits| {
        (limits.five_hours.map(|limit| limit.percent), limits.week.map(|limit| limit.percent))
    };
    let first = look();
    assert_eq!((first.claude, shares(first.codex)), (Claude::Available, (Some(34.5), Some(12.0))));

    client.send(&attempt, Input::Usage(Order::Install));
    assert_eq!(next("it is set up"), Report::Claude(Ok(true)));
    assert_eq!(look().claude, Claude::Installed(Limits::default()));
    // The same as Claude Code does after an answer.
    let json: serde_json::Value = serde_json::from_slice(&fs::read(&settings).unwrap()).unwrap();
    let mut line = Command::new("sh")
        .args(["-c", json["statusLine"]["command"].as_str().unwrap()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let soon = jiff::Timestamp::now().as_second() + 600;
    let state = serde_json::json!({"rate_limits": {
        "five_hour": {"used_percentage": 56.5, "resets_at": soon},
        "seven_day": {"used_percentage": 78, "resets_at": soon},
    }});
    writeln!(line.stdin.take().unwrap(), "{state:#}").unwrap();
    let output = line.wait_with_output().unwrap();
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "12\nmine\n");
    let Claude::Installed(limits) = look().claude else { panic!() };
    assert_eq!(shares(limits), (Some(56.5), Some(78.0)));

    client.send(&attempt, Input::Usage(Order::Remove));
    assert_eq!(next("it is removed"), Report::Claude(Ok(false)));
    assert_eq!(fs::read_to_string(&settings).unwrap(), before);
    assert_eq!(fs::metadata(&settings).unwrap().permissions().mode() & 0o777, 0o640);
    assert_eq!(client::files::names_in(&claude), ["settings.json"]);
    assert_eq!(fs::read_to_string(&account).unwrap(), format!("{profile:#}"));
    fs::remove_file(account).unwrap();
    for folder in [claude, codex] {
        fs::remove_dir_all(folder).unwrap();
    }
    for name in ["claude", "codex"] {
        fs::remove_file(bin.join(name)).unwrap();
    }
}
