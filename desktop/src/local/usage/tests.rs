use std::fs;
use std::path::Path;
use std::time::Duration;

use serde_json::json;
use tokio::time::{sleep, timeout};

use super::*;
use crate::usage::setup::{CACHE, SCRIPT, SETTINGS};

fn program(folder: &Path, name: &str, text: &str) {
    fs::create_dir_all(folder).unwrap();
    #[cfg(windows)]
    fs::write(
        folder.join(format!("{name}.cmd")),
        format!("@echo off\n{text}\n").replace('\n', "\r\n"),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let file = folder.join(name);
        fs::write(&file, format!("#!/bin/sh\n{text}\n")).unwrap();
        fs::set_permissions(file, fs::Permissions::from_mode(0o700)).unwrap();
    }
}

fn invented(home: &Path) -> LocalPaths {
    let bin = home.join(".local/bin");
    program(&bin, "claude", "echo started > started");
    let paths = LocalPaths::new(Some(home.to_owned()));
    #[cfg(windows)]
    {
        let mut paths = paths;
        let bash = bin.join("bash.exe");
        fs::write(&bash, "").unwrap();
        paths.bash = Some(bash);
        paths
    }
    #[cfg(unix)]
    paths
}

fn terminal(computer: &Arc<Computer>) -> (UnboundedSender<Order>, UnboundedReceiver<Progress>) {
    let (orders, inbox) = unbounded_channel();
    let (say, reports) = unbounded_channel();
    let computer = computer.clone();
    tokio::spawn(async move {
        serve(&computer, inbox, Arc::new(move |progress| say.send(progress).unwrap())).await;
    });
    orders.send(Order::Start).unwrap();
    (orders, reports)
}

async fn next(reports: &mut UnboundedReceiver<Progress>) -> Progress {
    timeout(Duration::from_secs(12), reports.recv()).await.unwrap().unwrap()
}

async fn until(what: &str, ready: impl Fn() -> bool) {
    timeout(Duration::from_secs(10), async {
        while !ready() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect(what);
}

#[tokio::test]
async fn changing_the_status_line_reaches_every_terminal() {
    let home = tempfile::tempdir().unwrap();
    let computer = Computer::new(invented(home.path()));
    let (first, mut here) = terminal(&computer);
    let (_second, mut there) = terminal(&computer);
    for (order, state) in [
        (None, Claude::Available),
        (Some(Order::Install), Claude::Installed(Default::default())),
        (Some(Order::Remove), Claude::Available),
    ] {
        if let Some(order) = order {
            first.send(order).unwrap();
            let installed = order == Order::Install;
            assert_eq!(next(&mut here).await, Progress::Metrics(Metrics::Claude(Ok(installed))));
        }
        for reports in [&mut here, &mut there] {
            let Progress::Metrics(Metrics::Limits(reading)) = next(reports).await else { panic!() };
            assert_eq!(reading.claude, state);
        }
    }
}

#[test]
fn only_the_account_in_the_profile_and_only_the_name_of_a_shared_workspace() {
    let home = tempfile::tempdir().unwrap();
    let paths = invented(home.path());
    let read = || claude::read(&paths, &paths.folders()).1;
    let profile = home.path().join(".claude.json");
    assert!(read().is_none());
    let identity = json!({"emailAddress":"dev@example.com","organizationName":"A team","organizationType":"claude_team"});
    let mut data = json!({"history":["a secret"], "projects":{"other":{"oauthAccount":identity}}, "keys":["private"]});
    fs::write(&profile, data.to_string()).unwrap();
    assert!(read().is_none());
    data["oauthAccount"] = identity;
    for kind in ["claude_team", "claude_enterprise", "claude_pro"] {
        data["oauthAccount"]["organizationType"] = json!(kind);
        fs::write(&profile, data.to_string()).unwrap();
        let account = read().unwrap();
        assert_eq!(account.email, "dev@example.com");
        assert_eq!(account.workspace.as_deref(), (kind != "claude_pro").then_some("A team"));
    }
    data["oauthAccount"]["emailAddress"] = json!("a\nb@example.com");
    fs::write(&profile, data.to_string()).unwrap();
    assert!(read().is_none());
    data["oauthAccount"]["emailAddress"] = json!("dev@example.com");
    let good = data.to_string();
    for bad in [&good[..good.len() - 1], "not JSON", &(good.clone() + &" ".repeat(5_000_000))] {
        fs::write(&profile, bad).unwrap();
        assert!(read().is_none());
    }
    assert!(!home.path().join("started").exists());
}

#[tokio::test]
async fn setup_and_undo_keep_an_existing_command_and_windows_line_ends() {
    let home = tempfile::tempdir().unwrap();
    let paths = Arc::new(invented(home.path()));
    let folder = home.path().join(".claude");
    fs::create_dir(&folder).unwrap();
    let settings = folder.join(SETTINGS);
    let before = "{\r\n  \"statusLine\": {\"type\":\"command\",\"command\":\"echo hello\",\"padding\":3}\r\n}\r\n";
    fs::write(&settings, before).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&settings, fs::Permissions::from_mode(0o640)).unwrap();
    }
    assert!(claude::change(paths.clone(), true).await.unwrap());
    assert!(fs::read_to_string(&settings).unwrap().contains("echo hello"));
    assert!(claude::change(paths.clone(), true).await.is_err());
    let now = jiff::Timestamp::now().as_second();
    fs::write(folder.join(CACHE), format!("{now} 12 {} 101 {}\n", now + 90, now + 100)).unwrap();
    let (Claude::Installed(limits), _) = claude::read(&paths, &[]) else { panic!() };
    assert_eq!(limits.five_hours.unwrap().percent, 12.0);
    assert!(limits.week.is_none());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(folder.join(SCRIPT).metadata().unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(settings.metadata().unwrap().permissions().mode() & 0o777, 0o640);
    }
    // Undo does not need Git.
    let bare = LocalPaths::new(Some(home.path().to_owned()));
    assert!(!claude::change(Arc::new(bare), false).await.unwrap());
    assert_eq!(fs::read_to_string(settings).unwrap(), before);
    assert!(!folder.join(SCRIPT).exists() && !folder.join(CACHE).exists());
}

fn link(target: &Path, path: &Path) -> bool {
    #[cfg(unix)]
    use std::os::unix::fs::symlink;
    #[cfg(windows)]
    use std::os::windows::fs::symlink_file as symlink;

    match symlink(target, path) {
        Ok(()) => true,
        Err(error) if cfg!(windows) && error.raw_os_error() == Some(1314) => {
            eprintln!("Windows does not allow this account to make links.");
            false
        }
        Err(error) => panic!("{error}"),
    }
}

#[test]
fn a_link_to_a_claude_profile_can_lead_to_a_repository_but_never_to_a_login() {
    let home = tempfile::tempdir().unwrap();
    let paths = invented(home.path());
    let profile = home.path().join(".claude.json");
    let repo = home.path().join("dotfiles");
    fs::create_dir(&repo).unwrap();
    for (name, allowed) in
        [(".claude.json", true), (".credentials.json", false), ("auth.json", false)]
    {
        let target = repo.join(name);
        fs::write(&target, r#"{"oauthAccount":{"emailAddress":"dev@example.com"}}"#).unwrap();
        if !link(&target, &profile) {
            return;
        }
        let (_, account) = claude::read(&paths, &paths.folders());
        assert_eq!(
            account.as_ref().map(|a| a.email.as_str()),
            allowed.then_some("dev@example.com"),
            "{name}"
        );
        fs::remove_file(&profile).unwrap();
    }
}

#[tokio::test]
async fn only_the_settings_can_be_a_link_during_setup() {
    let home = tempfile::tempdir().unwrap();
    let paths = Arc::new(invented(home.path()));
    let folder = home.path().join(".claude");
    fs::create_dir(&folder).unwrap();
    let target = home.path().join("other.json");
    fs::write(&target, "{}").unwrap();
    let settings = folder.join(SETTINGS);
    if !link(&target, &settings) {
        return;
    }
    claude::change(paths.clone(), true).await.unwrap();
    assert!(settings.is_symlink() && fs::read_to_string(&target).unwrap().contains("statusLine"));
    claude::change(paths.clone(), false).await.unwrap();
    assert!(settings.is_symlink());
    for name in [SCRIPT, CACHE] {
        let path = folder.join(name);
        assert!(link(&target, &path));
        assert!(claude::change(paths.clone(), true).await.is_err());
        assert!(path.is_symlink());
        fs::remove_file(path).unwrap();
    }
    assert_eq!(fs::read_to_string(target).unwrap(), "{}");
}

#[test]
fn a_link_in_place_of_the_claude_numbers_is_ignored() {
    let home = tempfile::tempdir().unwrap();
    let paths = invented(home.path());
    let folder = home.path().join(".claude");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join(SCRIPT), "").unwrap();
    let numbers = home.path().join("numbers");
    let now = jiff::Timestamp::now().as_second();
    fs::write(&numbers, format!("{now} 12 {} - -\n", now + 500)).unwrap();
    if link(&numbers, &folder.join(CACHE)) {
        assert_eq!(claude::read(&paths, &[]).0, Claude::Installed(Default::default()));
    }
}

#[cfg(windows)]
#[tokio::test]
async fn without_git_bash_there_is_no_change() {
    let home = tempfile::tempdir().unwrap();
    let mut paths = LocalPaths::new(Some(home.path().to_owned()));
    let wsl = home.path().join("System32");
    fs::create_dir(&wsl).unwrap();
    fs::write(wsl.join("bash.exe"), "").unwrap();
    paths.bash = Some(wsl.join("bash.exe"));
    paths.search.push(wsl);
    let paths = Arc::new(paths);
    let reason = claude::change(paths.clone(), true).await.unwrap_err();
    assert!(reason.contains("Git for Windows"));
    assert!(!home.path().join(".claude").exists());
    let mut paths = Arc::try_unwrap(paths).ok().unwrap();
    let git = home.path().join("Git");
    fs::create_dir_all(git.join("bin")).unwrap();
    fs::write(git.join("bin/bash.exe"), "").unwrap();
    for dir in ["cmd", "mingw64/bin"] {
        let bin = git.join(dir);
        fs::create_dir_all(&bin).unwrap();
        fs::write(bin.join("git.exe"), "").unwrap();
        paths.search = vec![bin];
        assert!(paths.has_git_bash());
    }
}

#[cfg(windows)]
const INIT: &str = r#"if not "%1"=="app-server" exit /b 1
echo yes>>runs
set /p init=
echo {"id":0,"result":{}}
set /p ready=
echo {"method":"skills/changed"}"#;
#[cfg(unix)]
const INIT: &str = r#"[ "$1" = app-server ] || exit 1
echo yes >>runs
read -r init
echo '{"id":0,"result":{}}'
read -r ready
read -r limits
read -r account
echo '{"method":"skills/changed"}'"#;

fn server(home: &Path, answers: &[serde_json::Value], end: &str) {
    let bin = home.join(".nvm/versions/node/v22/bin");
    let mut script = INIT.to_owned();
    for answer in answers {
        #[cfg(windows)]
        script.push_str(&format!("\necho {answer}"));
        #[cfg(unix)]
        script.push_str(&format!("\necho '{answer}'"));
    }
    program(&bin, "codex", &format!("{script}\n{end}"));
}

fn windows() -> serde_json::Value {
    let now = jiff::Timestamp::now().as_second();
    json!({"id":1, "result":{"rateLimits":{"limitId":"other"},
    "rateLimitsByLimitId":{"codex":{
        "primary":{"usedPercent":17,"resetsAt":now+20000,"windowDurationMins":10080},
        "secondary":{"usedPercent":28,"resetsAt":now+500,"windowDurationMins":300}
    }}}})
}

#[tokio::test]
async fn a_check_that_finishes_out_of_sight_is_ready_when_the_terminal_returns() {
    let home = tempfile::tempdir().unwrap();
    let computer = Computer::new(invented(home.path()));
    fs::create_dir(home.path().join(".codex")).unwrap();
    #[cfg(windows)]
    let delayed = format!(":wait\nif not exist ready goto wait\necho {}", windows());
    #[cfg(unix)]
    let delayed = format!("while [ ! -f ready ]; do :; done\necho '{}'", windows());
    server(home.path(), &[], &delayed);
    let runs = home.path().join("runs");
    let (orders, mut reports) = terminal(&computer);
    until("Codex started", || runs.exists()).await;
    orders.send(Order::Stop).unwrap();
    let latest = &computer.usage.get().unwrap().latest;
    timeout(Duration::from_secs(5), latest.closed()).await.expect("the last terminal left");

    // Let Codex answer only after the last subscription has gone.
    fs::write(home.path().join("ready"), "").unwrap();
    until("the reading arrived", || latest.borrow().is_some()).await;
    assert!(reports.is_empty());
    orders.send(Order::Start).unwrap();
    let Progress::Metrics(Metrics::Limits(reading)) = next(&mut reports).await else { panic!() };
    assert_eq!(reading.codex.week.unwrap().percent, 17.0);
    assert_eq!(fs::read_to_string(runs).unwrap().lines().count(), 1);
}

#[test]
fn a_separate_codex_home_counts_and_relative_search_paths_do_not() {
    let home = tempfile::tempdir().unwrap();
    let mut paths = invented(home.path());
    paths.search = vec![Path::new(".").into(), Path::new("").into()];
    let folder = home.path().join("other home");
    paths.codex_home = Some(folder.clone());
    server(home.path(), &[], "");
    let search = paths.folders();
    assert!(search.iter().all(|dir| dir.is_absolute()));
    assert!(paths.codex(&search).is_none());
    fs::create_dir(folder).unwrap();
    assert!(paths.codex(&search).is_some());
}

#[tokio::test]
async fn either_answer_can_come_first_and_only_the_limits_have_to_arrive() {
    let home = tempfile::tempdir().unwrap();
    let paths = Arc::new(invented(home.path()));
    let user = json!({"id":2, "result":{"account":{"type":"chatgpt","email":"dev@example.com","workspaceName":"Acme"}}});
    let error = json!({"id":2, "error":{"message":"x".repeat(5000)}});
    server(home.path(), &[windows()], "");
    probe(paths.clone(), Check::Both, Reading::default()).await;
    assert!(!home.path().join("runs").exists(), "no .codex folder");
    fs::create_dir(home.path().join(".codex")).unwrap();
    for (answers, signed_in) in [
        (vec![user.clone(), windows()], true),
        (vec![windows(), user], true),
        (vec![windows()], false),
        (vec![error, windows()], false),
    ] {
        server(home.path(), &answers, "");
        let reading = probe(paths.clone(), Check::Both, Reading::default()).await;
        assert_eq!(reading.claude, Claude::Available);
        assert_eq!(reading.codex.week.unwrap().percent, 17.0);
        assert_eq!(reading.codex.five_hours.unwrap().percent, 28.0);
        assert_eq!(reading.codex_account.is_some(), signed_in);
        if let Some(user) = reading.codex_account {
            assert_eq!(user.email, "dev@example.com");
            assert_eq!(user.workspace.as_deref(), Some("Acme"));
        }
    }
    assert!(!home.path().join("started").exists());
}

#[cfg(windows)]
const FLOOD: &str = ":again\n<nul set /p =xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\ngoto again";
#[cfg(unix)]
const FLOOD: &str =
    "while :; do printf xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx; done";

#[tokio::test]
async fn a_flood_without_line_ends_cannot_keep_the_limits_waiting() {
    let home = tempfile::tempdir().unwrap();
    let paths = Arc::new(invented(home.path()));
    fs::create_dir(home.path().join(".codex")).unwrap();
    server(home.path(), &[windows()], &format!("echo yes >flooding\n{FLOOD}"));
    let check = tokio::spawn(probe(paths, Check::Both, Reading::default()));
    // Count only the wait for the account. Starting the launcher can take time.
    until("Codex sent the limits", || home.path().join("flooding").exists()).await;
    let answer = timeout(Duration::from_secs(5), check).await.unwrap().unwrap();
    assert!(answer.codex.week.is_some());
}

#[tokio::test]
async fn a_silent_launcher_and_its_child_end_even_when_the_check_is_dropped() {
    for cancel in [true, false] {
        let home = tempfile::tempdir().unwrap();
        let computer = Computer::new(invented(home.path()));
        fs::create_dir(home.path().join(".codex")).unwrap();
        let beat = home.path().join("beat");
        let bin = home.path().join(".local/bin");
        #[cfg(windows)]
        {
            program(
                home.path(),
                "busy",
                ":again\nif not exist .codex exit /b\necho here>beat\ngoto again",
            );
            program(&bin, "codex", r#""%SystemRoot%\System32\cmd.exe" /d /c .\busy.cmd"#);
        }
        #[cfg(unix)]
        program(&bin, "codex", "(while [ -d .codex ]; do echo here >beat; done) & wait");
        let (orders, mut reports) = terminal(&computer);
        until("the grandchild started", || beat.exists()).await;
        if cancel {
            // Closing RuneDesk drops the connector as well as the terminal.
            drop(orders);
            drop(computer);
            assert!(timeout(Duration::from_secs(5), reports.recv()).await.unwrap().is_none());
        } else {
            let Progress::Metrics(Metrics::Limits(result)) = next(&mut reports).await else {
                panic!()
            };
            assert!(result.codex.fullest().is_none());
        }
        // Windows can still be closing the writer. Once gone it cannot make the file again.
        let stopped = async {
            loop {
                let removed = fs::remove_file(&beat).is_ok();
                sleep(Duration::from_millis(150)).await;
                if removed && !beat.try_exists().unwrap() {
                    return;
                }
            }
        };
        timeout(Duration::from_secs(3), stopped).await.expect("the grandchild stopped");
    }
}
