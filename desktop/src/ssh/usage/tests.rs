use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::{Value, json};

use super::{Check, Checks, Claude, FILTER, INITIALIZE, Instant, READ, cached, setup, windows};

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

#[test]
fn only_the_numbers_make_it_back_from_an_npm_codex() {
    let home = tempfile::tempdir().unwrap();
    let Some(mut sh) = shell(home.path()) else { return };
    let bin = home.path().join(".nvm/versions/node/v22/bin");
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir(home.path().join(".codex")).unwrap();
    let put = |name: &str, contents: &str| {
        let path = bin.join(name);
        fs::write(&path, contents).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
    };
    put("claude", "#!/bin/sh\nexit 1\n");
    put("fake-codex", "#!/bin/sh\n[ \"$1\" = app-server ] && exec node\n");
    put(
        "node",
        r#"#!/bin/sh
IFS= read -r init || exit
echo '{"method":"skills/changed","params":{"path":"/private"}}'
echo '{"id":0,"result":{}}'
IFS= read -r ready || exit
IFS= read -r ask || exit
printf '%s\n' "$init" "$ready" "$ask" > "$HOME/asked"
echo '{"id":1,"result":{"accountId":"private","rateLimits":{"limitId":"other","primary":{"usedPercent":92,"windowDurationMins":300,"resetsAt":1798931091}},"rateLimitsByLimitId":{"codex":{"primary":{"usedPercent":25,"windowDurationMins":10080,"resetsAt":1798931091},"secondary":null}}}}'
"#,
    );
    // Some systems, including macOS, have no timeout.
    #[cfg(target_os = "macos")]
    put("timeout", "#!/bin/sh\nshift 3\nexec \"$@\"\n");
    let script = include_str!("probe.sh")
        .replace("@limits@", FILTER)
        .replace("/usr/local/bin", "")
        .replace("command -v codex", "command -v fake-codex");

    let mut extra = shell(home.path()).unwrap().args(["-s", "claude"]).spawn().unwrap();
    extra.stdin.take().unwrap().write_all(script.as_bytes()).unwrap();
    let answer = extra.wait_with_output().unwrap();
    assert!(answer.status.success());
    assert_eq!(answer.stdout, b"C\n", "no handshake with Codex");

    let mut child = sh.arg("-s").spawn().unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    input.write_all(script.as_bytes()).unwrap();
    assert_eq!(lines.next().unwrap().unwrap(), "C");
    assert_eq!(lines.next().unwrap().unwrap(), "R");
    input.write_all(INITIALIZE.as_bytes()).unwrap();
    assert_eq!(lines.next().unwrap().unwrap(), "I");
    input.write_all(READ.as_bytes()).unwrap();
    drop(input);
    assert_eq!(lines.next().unwrap().unwrap(), "D 25 1798931091 10080 - - -");
    assert!(child.wait().unwrap().success());
    assert!(lines.next().is_none());
    assert_eq!(
        fs::read_to_string(home.path().join("asked")).unwrap(),
        format!("{INITIALIZE}{READ}")
    );
}
