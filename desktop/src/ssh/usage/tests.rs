use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::{Value, json};

use super::{
    Check, Checks, Claude, INITIALIZE, Instant, READ, account, cached, script, setup, windows,
};

#[test]
fn only_claude_gets_an_extra_look_each_minute_for_at_most_an_hour() {
    let start = Instant::now();
    let at = |minutes| start + Checks::MINUTE * minutes;
    let mut checks = Checks { both: start, waiting: None };
    assert_eq!(checks.start(start), Check::Both);
    checks.changed(true, start);
    for minute in 1..=60 {
        assert_eq!(checks.next(), at(minute));
        let expected = if minute % 5 == 0 { Check::Both } else { Check::Claude };
        assert_eq!(checks.start(at(minute)), expected);
        checks.received(Claude::Installed(Default::default()), 1000);
    }
    assert_eq!(checks.next(), at(65));
}

#[test]
fn extra_looks_end_at_the_first_current_limit_or_on_removal() {
    let start = Instant::now();
    let at = |minutes| start + Checks::MINUTE * minutes;
    let mut checks = Checks { both: at(5), waiting: None };
    checks.changed(true, at(1));
    assert_eq!(checks.next(), at(2));
    checks.start(at(2));
    let limits = cached("1000 33 1050 - -", 1100).unwrap();
    checks.received(Claude::Installed(limits), 1100);
    assert_eq!(checks.next(), at(3), "the only limit had already reset");
    checks.start(at(3));
    let limits = cached("1200 - - 0 2000", 1200).unwrap();
    checks.received(Claude::Installed(limits), 1200);
    assert_eq!(checks.next(), at(5));
    checks.changed(true, at(3));
    checks.changed(false, at(3));
    assert_eq!(checks.next(), at(5));
}

#[test]
fn the_week_can_be_the_only_limit_or_the_first_of_two() {
    let week = windows("25 1798931091 10080 - - -", 1798930000).unwrap();
    assert_eq!(week.week.unwrap().percent, 25.0);
    assert_eq!(week.five_hours, None);
    let both = windows("25 1798931091 10080 88.5 1798930100 300", 1798930000).unwrap();
    assert_eq!(both.fullest().unwrap().percent, 88.5);
    assert_eq!(both.current(1798930100), week);
    assert!(both.current(1798931091).fullest().is_none());
}

#[test]
fn bad_numbers_do_not_hide_a_good_one_or_outlive_a_reset() {
    let now = 1798930000;
    for bad in ["101", "-0.1", "NaN", "inf", "1e999", "lots"] {
        let limits = cached(&format!("{now} {bad} 1798930100 0 1798931000"), now).unwrap();
        assert_eq!(limits.five_hours, None);
        assert_eq!(limits.week.unwrap().percent, 0.0);
    }
    for bad in ["0", "1798929999", "1900000000", "9223372036854775807", "-"] {
        let limits = windows(&format!("42 {bad} 300 42 1798930100 600"), now).unwrap();
        assert_eq!(limits.fullest(), None);
    }
    for bad in ["0", "1900000000", "9223372036854775807", "-"] {
        assert!(cached(&format!("{bad} - - 0 1798931000"), now).is_none());
    }
    assert!(cached("some extra data 1 2 3 4 5", now).is_none());
    assert!(windows("not a limit", now).is_none());
}

#[test]
fn an_account_has_to_fit_and_say_what_it_looks_like() {
    let good = account(br#"["dev\u0040example.com","A \"team\""]"#).unwrap();
    assert_eq!(good.email, "dev@example.com");
    assert_eq!(good.workspace.as_deref(), Some("A \"team\""));
    assert!(!format!("{good:?}").contains("dev"));
    assert!(account(b"[\"dev@\xff\",null]").is_none());
    assert!(account(br#"["dev@example.com",null]"#).unwrap().workspace.is_none());
    let email = format!("{}@example.com", "a".repeat(242));
    let workspace = "ñ".repeat(100);
    let longest = account(json!([email, workspace]).to_string().as_bytes()).unwrap();
    assert_eq!(longest.workspace.as_ref(), Some(&workspace));
    for bad in [
        json!(["", null]),
        json!(["somebody", null]),
        json!(["dev@\nexample.com", null]),
        json!(["de\u{200b}v@example.com", null]),
        json!([format!("a{email}"), null]),
    ] {
        assert!(account(bad.to_string().as_bytes()).is_none(), "{bad}");
    }
}

#[test]
fn an_unreadable_workspace_leaves_the_email_alone() {
    let email = "dev@example.com";
    let long = "w".repeat(101);
    for name in ["", "  ", "team\u{202e}", "te\0am", "a\u{200c}b", "a\u{200d}b", &long] {
        let user = account(json!([email, name]).to_string().as_bytes()).unwrap();
        assert_eq!(user.email, email);
        assert_eq!(user.workspace, None);
    }
    let user = account(b"[\"dev@example.com\",\"\xff\"]").unwrap();
    assert_eq!(user.email, email);
    assert_eq!(user.workspace, None);
}

#[test]
fn only_the_command_changes_and_only_while_it_is_ours() {
    for before in [
        "{}\n",
        " {  \n  \"a\":true } ",
        r#"{ "n" : 123456789012345678901234, "statusLine": { "type": "command", "command": "echo 'a b'", "padding":1,"refreshInterval":5 }, "a": {} }"#,
    ] {
        let (after, script) = setup::install(before).unwrap();
        assert_eq!(setup::undo(&after, &script).unwrap().as_deref(), Some(before));
        assert_eq!(setup::undo(&after.replace("runedesk-usage", "other"), &script).unwrap(), None);
        assert_eq!(setup::undo("{}", &script).unwrap(), None);
        assert!(
            setup::undo(&after.replace("runedesk-usage.sh", "runedesk-usage.sh extra"), &script)
                .is_err()
        );
        assert!(setup::undo(&after, &(script.clone() + "echo hello")).is_err());
        if before.contains("padding") {
            assert!(after.contains(r#""padding":1,"refreshInterval":5"#));
            assert!(setup::undo(&after.replace("padding", "changed"), &script).is_err());
            let edited = after.replace("123456789012345678901234", "3");
            assert_eq!(
                setup::undo(&edited, &script).unwrap(),
                Some(before.replace("123456789012345678901234", "3"))
            );
        }
    }
    for bad in [
        "[]",
        "{/*comment*/}",
        r#"{"x":1,}"#,
        r#"{"statusLine":false}"#,
        r#"{"statusLine":{},"statusLine":{}}"#,
    ] {
        assert!(setup::install(bad).is_err());
    }
}

fn shell(home: &Path) -> Option<Command> {
    let mut sh = if cfg!(windows) {
        let git = Path::new("C:/Program Files/Git/bin/sh.exe");
        if !git.is_file() {
            return None;
        }
        Command::new(git)
    } else {
        Command::new("sh")
    };
    sh.current_dir(home).env("HOME", home.to_str().unwrap().replace('\\', "/"));
    sh.stdin(Stdio::piped()).stdout(Stdio::piped());
    Some(sh)
}

#[test]
fn the_status_line_sees_the_same_input_and_only_the_limits_are_kept() {
    let home = tempfile::tempdir().unwrap();
    let Some(mut sh) = shell(home.path()) else { return };
    let directory = home.path().join(".claude");
    fs::create_dir(&directory).unwrap();
    let previous = json!({"statusLine": {
        "type":"command", "padding":2, "refreshInterval":10,
        "command":r#"cat > "$HOME/what it saw"; printf '%s\n' 'still "here"'"#
    }});
    let (after, script) = setup::install(&previous.to_string()).unwrap();
    fs::write(directory.join("runedesk-usage.sh"), script).unwrap();
    let settings: Value = serde_json::from_str(&after).unwrap();
    sh.arg("-c").arg(settings["statusLine"]["command"].as_str().unwrap());
    let mut run = |input: &str| {
        let mut child = sh.spawn().unwrap();
        child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout, b"still \"here\"\n");
        assert_eq!(fs::read_to_string(home.path().join("what it saw")).unwrap(), input);
        fs::read_to_string(directory.join("runedesk-usage")).unwrap()
    };
    let example = json!({
        "context_window": {"used_percentage": 37},
        "cwd": r#"a } string \"rate_limits\": {"five_hour": {}} {"#,
        "other": [{"rate_limits": {"five_hour":{"used_percentage":92,"resets_at":1}}}],
        "rate_limits":{
            "five_hour":{"used_percentage":23.5,"resets_at":1738425600},
            "seven_day":{"used_percentage":41.2,"resets_at":1738857600},
            "spend_limit":{"used_percentage":62.8,"resets_at":1740787200}
        }
    });
    for input in [example.to_string(), serde_json::to_string_pretty(&example).unwrap() + "\n\n"] {
        let kept = run(&input);
        let (stamp, numbers) = kept.split_once(' ').unwrap();
        assert!(stamp.parse::<i64>().is_ok());
        assert_eq!(numbers, "23.5 1738425600 41.2 1738857600\n");
    }
    let last = run(r#"{"rate_limits":{"seven_day":{"resets_at":1738857600,"used_percentage":0}}}"#);
    assert!(last.ends_with(" - - 0 1738857600\n"));
    for missing in [
        r#"{"text":"} rate_limits {","other":{"rate_limits":{"five_hour":{"used_percentage":1,"resets_at":42}}}}"#,
        r#"{"rate_limits":{"five_hour":{"used_percentage":140,"resets_at":42}}}"#,
        r#"{"rate_limits":{"five_hour":{"used_percentage":10,"resets_at":42}}}trailing"#,
        "not JSON",
    ] {
        assert_eq!(run(missing), last);
    }
    let mut long = example;
    long["cwd"] = Value::String("x".repeat(65536));
    assert_eq!(run(&long.to_string()), last);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(directory.join("runedesk-usage")).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

fn program(bin: &Path, name: &str, contents: &str) {
    let path = bin.join(name);
    fs::write(&path, contents).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
}

fn probe_at(home: &Path) -> String {
    program(home, "claude", "#!/bin/sh\ntouch \"$HOME/started\"\n");
    let probe =
        script().replace("/usr/local/bin", "").replace("command -v codex", "command -v fake-codex");
    format!("PATH=.:/usr/bin:/bin\n{probe}")
}

#[test]
fn only_the_account_in_the_claude_settings_comes_back() {
    let home = tempfile::tempdir().unwrap();
    let Some(mut sh) = shell(home.path()) else { return };
    let script = probe_at(home.path());
    sh.args(["-s", "claude"]);
    let mut run = || {
        let mut child = sh.spawn().unwrap();
        child.stdin.take().unwrap().write_all(script.as_bytes()).unwrap();
        let answer = child.wait_with_output().unwrap();
        assert!(answer.status.success());
        assert!(!home.path().join("started").exists());
        String::from_utf8(answer.stdout).unwrap()
    };
    assert_eq!(run(), "C\n");
    let settings = home.path().join(".claude.json");
    let other = json!({"emailAddress":"wrong@example.com", "organizationName":"Other",
                       "organizationType":"claude_team"});
    let prompt = format!("{:#}", json!({"oauthAccount":other}));
    let mut file = json!({
        "history": [prompt, "a".repeat(400_000)],
        "projects": {r#"  "oauthAccount": {"#: {"oauthAccount":other}},
        "mcpServers": {"somewhere":{"env":{"KEY":"very secret"}}},
        "nested": {"oauthAccount": other}
    });
    fs::write(&settings, format!("{file:#}")).unwrap();
    assert_eq!(run(), "C\n");
    file["oauthAccount"] = json!({
        "accountUuid":"private", "organizationUuid":"private", "nested":other,
        "emailAddress":"jane@acme.example", "organizationName":"Acme \"West\"",
        "organizationType":"claude_team"
    });
    fs::write(&settings, file.to_string()).unwrap();
    assert_eq!(run(), "C\n");
    let partial = "{\n  \"oauthAccount\": {\n    \"emailAddress\": \"dev@example.com\",\n";
    fs::write(&settings, partial).unwrap();
    assert_eq!(run(), "C\n");
    fs::write(&settings, format!("{file:#}")).unwrap();
    let team = "C\nClaude [\"jane@acme.example\",\"Acme \\\"West\\\"\"]\n";
    assert_eq!(run(), team);
    #[cfg(unix)]
    {
        let target = home.path().join("profile.json");
        fs::rename(&settings, &target).unwrap();
        std::os::unix::fs::symlink(&target, &settings).unwrap();
        assert_eq!(run(), team);
    }
    file["oauthAccount"]["organizationName"] = json!("x".repeat(5000));
    fs::write(&settings, format!("{file:#}")).unwrap();
    assert_eq!(run(), "C\nClaude [\"jane@acme.example\",null]\n");
    file["oauthAccount"]["organizationName"] = json!("Personal");
    file["oauthAccount"]["organizationType"] = json!("claude_pro");
    fs::write(&settings, format!("{file:#}").replace("jane@", r"jane\u0040")).unwrap();
    assert_eq!(run(), "C\nClaude [\"jane\\u0040acme.example\",null]\n");
    let folder = home.path().join(".claude");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("runedesk-usage.sh"), "").unwrap();
    fs::write(folder.join("runedesk-usage"), "1000 33 1050 - -").unwrap();
    file["oauthAccount"]["emailAddress"] = json!("x".repeat(10_000));
    fs::write(&settings, format!("{file:#}")).unwrap();
    assert_eq!(run(), "A 1000 33 1050 - -\nClaude null\n");
}

#[test]
fn the_limits_come_back_whatever_an_npm_codex_says_about_its_account() {
    let home = tempfile::tempdir().unwrap();
    let Some(mut sh) = shell(home.path()) else { return };
    let bin = home.path().join(".nvm/versions/node/v22/bin");
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir(home.path().join(".codex")).unwrap();
    program(&bin, "fake-codex", "#!/bin/sh\n[ \"$1\" = app-server ] && exec node\n");
    program(
        &bin,
        "node",
        r#"#!/bin/sh
IFS= read -r init || exit
echo '{"method":"skills/changed","params":{"path":"/private"}}'
echo '{"id":0,"result":{}}'
IFS= read -r ready || exit
IFS= read -r ask || exit
IFS= read -r account || exit
printf '%s\n' "$init" "$ready" "$ask" "$account" > "$HOME/asked"
cat "$HOME/before"
echo '{"id":1,"result":{"accountId":"private","rateLimits":{"limitId":"other","primary":{"usedPercent":92,"windowDurationMins":300,"resetsAt":1798931091}},"rateLimitsByLimitId":{"codex":{"primary":{"usedPercent":25,"windowDurationMins":10080,"resetsAt":1798931091},"secondary":null}}}}'
cat "$HOME/after"
"#,
    );
    // Some systems, including macOS, have no timeout.
    #[cfg(target_os = "macos")]
    program(&bin, "timeout", "#!/bin/sh\nshift 3\nexec \"$@\"\n");
    let script = probe_at(home.path());

    let mut extra = shell(home.path()).unwrap().args(["-s", "claude"]).spawn().unwrap();
    extra.stdin.take().unwrap().write_all(script.as_bytes()).unwrap();
    let answer = extra.wait_with_output().unwrap();
    assert!(answer.status.success());
    assert_eq!(answer.stdout, b"C\n", "no handshake with Codex");

    sh.arg("-s");
    let mut run = |before: &str, after: &str| {
        fs::write(home.path().join("before"), before).unwrap();
        fs::write(home.path().join("after"), after).unwrap();
        let mut child = sh.spawn().unwrap();
        let mut input = child.stdin.take().unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        input.write_all(script.as_bytes()).unwrap();
        assert_eq!(lines.next().unwrap().unwrap(), "C");
        assert_eq!(lines.next().unwrap().unwrap(), "R");
        input.write_all(INITIALIZE.as_bytes()).unwrap();
        assert_eq!(lines.next().unwrap().unwrap(), "I");
        input.write_all(READ.as_bytes()).unwrap();
        drop(input);
        let answers = lines.collect::<Result<Vec<_>, _>>().unwrap();
        assert!(child.wait().unwrap().success());
        assert!(!home.path().join("started").exists());
        let asked = fs::read_to_string(home.path().join("asked")).unwrap();
        assert_eq!(asked, format!("{INITIALIZE}{READ}"));
        let last: Value = serde_json::from_str(asked.lines().last().unwrap()).unwrap();
        assert_eq!(last, json!({"id":2, "method":"account/read", "params":{}}));
        answers
    };
    let reply = |account: Value| {
        let result = json!({"account":account, "userId":"never send this", "workspaceRouting":{
            "account":{"email":"wrong@example.com", "workspaceName":"wrong"}
        }});
        format!("{}\n", json!({"id":2, "result":result}))
    };
    let team = reply(json!({"type":"chatgpt", "email":"dev@example.com",
                            "workspaceName":"Acme", "planType":"pro"}));
    let limits = "D 25 1798931091 10080 - - -";
    let account = r#"Codex ["dev@example.com","Acme"]"#;
    assert_eq!(run(&team, ""), [account, limits]);
    assert_eq!(run("", &team), [limits, account]);
    assert_eq!(run("", ""), [limits]);
    let personal = reply(json!({"type":"chatgpt","email":"dev@example.com","workspaceName":null}));
    assert_eq!(run(&personal, ""), [r#"Codex ["dev@example.com",null]"#, limits]);
    let long =
        reply(json!({"type":"chatgpt","email":"dev@example.com","workspaceName":"x".repeat(5000)}));
    assert_eq!(run("", &long), [limits, r#"Codex ["dev@example.com",null]"#]);
    let escaped =
        reply(json!({"type":"chatgpt","email":"dev@example.com"})).replace("dev@", r"dev\u0040");
    assert_eq!(run(&escaped, ""), [r#"Codex ["dev\u0040example.com",null]"#, limits]);
    let error = json!({"error":{"code":-32600, "message":"x".repeat(5000)}, "id":2});
    for answer in [
        format!("{error}\n"),
        reply(Value::Null),
        reply(json!({"type":"chatgpt", "workspaceName":"Acme"})),
        reply(json!({"type":"chatgpt", "email":null})),
        reply(json!({"type":"apiKey", "email":"wrong@example.com"})),
        reply(json!({"type":"chatgpt", "email":"x".repeat(5000)})),
    ] {
        assert_eq!(run(&answer, ""), ["Codex null", limits]);
    }
    let enormous = reply(json!({"type":"chatgpt", "email":"x".repeat(66000)}));
    assert_eq!(run(&enormous, ""), [limits]);
}
