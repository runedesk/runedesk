//! The only part that changes a server. Run only after the question about
//! these files has been answered for this connection.

use std::ops::Range;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use russh::client::Handle;
use russh_sftp::protocol::{FileAttributes, OpenFlags};
use serde::de::IgnoredAny;
use serde_json::{Deserializer, Value};
use tokio::time::{Instant, timeout_at};

use super::{FILTER, Handler, WAIT};
use crate::files::{FileName, RemotePath};
use crate::ssh::sftp::{self, PART, Sftp};

const SCRIPT: &str = "runedesk-usage.sh";
const CACHE: &str = "runedesk-usage";
const COMMAND: &str = r#"sh "$HOME/.claude/runedesk-usage.sh""#;
const MOST: usize = 256 * 1024;
const INVALID: &str = "The Claude Code settings are not a plain JSON object. Nothing was changed.";
const CHANGED: &str = "The Claude Code settings changed while RuneDesk read them. Try again.";
const EDITED: &str = "The status line or its script has changed. RuneDesk left both alone.";
const READ: &str = "Could not read the Claude Code settings over SFTP.";
const SLOW: &str = "The server took too long to answer. Nothing was changed.";
const WRITE: &str = "Could not save the Claude Code settings over SFTP.";

/// The byte ranges of one member. Even whitespace and large numbers
/// elsewhere in the file stay exactly as they were.
struct Member {
    whole: Range<usize>,
    value: Range<usize>,
}

fn member(json: &str, key: &str) -> Result<Option<Member>, &'static str> {
    let object: Value = serde_json::from_str(json).map_err(|_| INVALID)?;
    if !object.is_object() {
        return Err(INVALID);
    }
    let offset = |rest: &str| json.len() - rest.len();
    let mut rest = json.trim_start()[1..].trim_start();
    let mut found = None;
    let mut previous = None;
    while !rest.starts_with('}') {
        let start = offset(rest);
        let mut keys = Deserializer::from_str(rest).into_iter::<String>();
        let name = keys.next().ok_or(INVALID)?.map_err(|_| INVALID)?;
        rest = rest[keys.byte_offset()..].trim_start()[1..].trim_start();
        let value = offset(rest);
        let mut values = Deserializer::from_str(rest).into_iter::<IgnoredAny>();
        values.next().ok_or(INVALID)?.map_err(|_| INVALID)?;
        rest = &rest[values.byte_offset()..];
        let end = offset(rest);
        rest = rest.trim_start();
        let comma = rest.starts_with(',').then(|| offset(rest));
        if name == key {
            if found.is_some() {
                return Err(INVALID);
            }
            let whole = match comma {
                Some(at) => start..at + 1,
                None => previous.unwrap_or(start)..end,
            };
            found = Some(Member { whole, value: value..end });
        }
        let Some(at) = comma else { break };
        previous = Some(at);
        rest = rest[1..].trim_start();
    }
    Ok(found)
}

fn script(previous: &str) -> String {
    // A single comment remembers only the entry we replaced. Neither line
    // breaks nor shell syntax in the old command can become part of the script.
    include_str!("status.sh")
        .replace("@previous@", &STANDARD.encode(previous))
        .replace("@limits@", FILTER)
}

#[test]
fn the_status_line_is_still_the_one_installed_by_0_2_6_through_0_2_10() {
    use sha2::{Digest, Sha256};

    // Undo compares every byte. Teach previous() to recognise the old script
    // as well before changing either status.sh or limits.awk.
    let hash: String = Sha256::digest(script("")).iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(hash, "fc8f332017780eef9519bf6c8e4a127e2b329d44831109ac280f8d85465f8072");
}

fn status(previous: &str) -> Result<String, &'static str> {
    if previous.is_empty() {
        return Ok(serde_json::json!({"type": "command", "command": COMMAND}).to_string());
    }
    let old: Value = serde_json::from_str(previous).map_err(|_| EDITED)?;
    let Some(command) = old["command"].as_str().filter(|_| old["type"] == "command") else {
        return Err("RuneDesk cannot pass input to this kind of status line. Nothing was changed.");
    };
    if command.contains(SCRIPT) || command.trim().is_empty() {
        return Err(EDITED);
    }
    // The same shell as before interprets the old command, including its quotes.
    let wrapped = format!("{COMMAND} pass | (\n{command}\n)");
    let mut result = previous.to_owned();
    let field = member(previous, "command")?.ok_or(INVALID)?;
    result.replace_range(field.value, &Value::String(wrapped).to_string());
    Ok(result)
}

pub(super) fn install(json: &str) -> Result<(String, String), &'static str> {
    let mut after = json.to_owned();
    let field = member(json, "statusLine")?;
    let previous = field.as_ref().map_or("", |field| &json[field.value.clone()]);
    let line = status(previous)?;
    if let Some(field) = field {
        after.replace_range(field.value, &line);
    } else {
        let start = json.find('{').ok_or(INVALID)? + 1;
        let comma = if json[start..].trim_start().starts_with('}') { "" } else { "," };
        after.insert_str(start, &format!("\"statusLine\":{line}{comma}"));
    }
    let helper = script(previous);
    if after.len() > MOST || helper.len() > MOST {
        return Err("The Claude Code settings are too large to change.");
    }
    Ok((after, helper))
}

/// The name alone does not make a script ours. If a later version changes the script,
/// the ones that are on servers by then have to be recognised here as well.
fn previous(helper: &str) -> Result<String, &'static str> {
    let encoded =
        helper.lines().nth(2).and_then(|line| line.strip_prefix("# Previous: ")).ok_or(EDITED)?;
    let previous =
        String::from_utf8(STANDARD.decode(encoded).map_err(|_| EDITED)?).map_err(|_| EDITED)?;
    if helper != script(&previous) {
        return Err(EDITED);
    }
    status(&previous)?;
    Ok(previous)
}

/// None means that the script is no longer in use. Only its files need to go.
pub(super) fn undo(json: &str, helper: &str) -> Result<Option<String>, &'static str> {
    let previous = previous(helper)?;
    let Some(field) = member(json, "statusLine")? else { return Ok(None) };
    let parse = |s: &str| serde_json::from_str::<Value>(s).map_err(|_| EDITED);
    let line = &json[field.value.clone()];
    let current = parse(line)?;
    if current.is_object() {
        member(line, "command")?;
    }
    if !current["command"].as_str().is_some_and(|command| command.contains(SCRIPT)) {
        return Ok(None);
    }
    if current != parse(&status(&previous)?)? {
        return Err(EDITED);
    }
    let mut after = json.to_owned();
    let range = if previous.is_empty() { field.whole } else { field.value };
    after.replace_range(range, &previous);
    Ok(Some(after))
}

pub(super) async fn change(connection: &Handle<Handler>, enable: bool) -> Result<bool, String> {
    let deadline = Instant::now() + WAIT;
    let files = timeout_at(deadline, Sftp::open(connection)).await.map_err(|_| SLOW)?.map_err(|_| {
        "This server does not offer SFTP for this session. RuneDesk needs it to change the Claude Code status line."
    })?;
    edit(&files, enable, deadline).await.map_err(str::to_owned)
}

fn private(mode: u32) -> FileAttributes {
    FileAttributes { permissions: Some(mode), ..FileAttributes::empty() }
}

async fn read(files: &Sftp, path: &RemotePath) -> Result<String, &'static str> {
    let bytes = files.start_of(path, MOST + 1).await.map_err(|_| READ)?;
    if bytes.len() > MOST {
        return Err("The Claude Code settings or script are larger than 256 KB.");
    }
    String::from_utf8(bytes).map_err(|_| INVALID)
}

/// Never follow a link in place of a new file, even if it appeared just now.
async fn create(files: &Sftp, path: &RemotePath, text: &str) -> Result<(), &'static str> {
    let flags = OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE;
    let handle =
        files.raw.open(path.as_bytes(), flags, private(0o600)).await.map_err(|_| WRITE)?.handle;
    let mut written = true;
    for (index, part) in text.as_bytes().chunks(PART).enumerate() {
        if files.raw.write(handle.clone(), (index * PART) as u64, part.to_vec()).await.is_err() {
            written = false;
            break;
        }
    }
    if files.raw.close(handle).await.is_err() || !written {
        let _ = files.raw.remove(path.as_bytes()).await;
        return Err(WRITE);
    }
    Ok(())
}

/// A settings file can be a link. Check it again each time, since the link
/// itself can also change while the question is being answered.
async fn settings_at(files: &Sftp, path: &RemotePath) -> Result<Option<String>, &'static str> {
    if files.look(path).await.map_err(|_| READ)?.is_none() {
        return Ok(None);
    }
    let target = sftp::real_path(&files.raw, path).await.map_err(|_| READ)?;
    let name = target.as_bytes().rsplit(|&c| c == b'/').next().ok_or(READ)?;
    if matches!(name, b".credentials.json" | b"auth.json" | b".claude.json")
        || !files.look(&target).await.map_err(|_| READ)?.is_some_and(|attrs| attrs.is_regular())
    {
        return Err(READ);
    }
    read(files, &target).await.map(Some)
}

async fn helper_at(files: &Sftp, path: &RemotePath) -> Result<Option<String>, &'static str> {
    let Some(attrs) = files.look(path).await.map_err(|_| READ)? else { return Ok(None) };
    if !attrs.is_regular() {
        return Err(EDITED);
    }
    read(files, path).await.map(Some)
}

async fn remove_helper(
    files: &Sftp,
    path: &RemotePath,
    expected: &str,
) -> Result<(), &'static str> {
    if helper_at(files, path).await?.as_deref() != Some(expected) {
        return Err(EDITED);
    }
    files
        .raw
        .remove(path.as_bytes())
        .await
        .map_err(|_| "Could not remove the Claude Code status script.")?;
    Ok(())
}

async fn edit(files: &Sftp, enable: bool, deadline: Instant) -> Result<bool, &'static str> {
    let folder = files.home.join(&FileName::new(b".claude").unwrap());
    let path = |name: &str| folder.join(&FileName::new(name.as_bytes()).unwrap());
    let (settings, helper, cache) = (path("settings.json"), path(SCRIPT), path(CACHE));
    let prepare = async {
        let present = files.look(&folder).await.map_err(|_| READ)?.is_some();
        let before = if present { settings_at(files, &settings).await? } else { None };
        let old = if present { helper_at(files, &helper).await? } else { None };
        // A last answer can leave the numbers behind after removal.
        if present
            && files.look(&cache).await.map_err(|_| READ)?.is_some_and(|attrs| !attrs.is_regular())
        {
            return Err("The Claude usage file is not a regular file. Nothing was changed.");
        }
        if present && settings_at(files, &settings).await? != before {
            return Err(CHANGED);
        }
        Ok((present, before, old))
    };
    let (present, before, old) = timeout_at(deadline, prepare).await.map_err(|_| SLOW)??;
    let json = before.as_deref().unwrap_or("{}\n");
    // A deadline between truncating settings.json and writing it would lose the file.
    // From the first change on, only the individual SFTP requests have a timeout.
    let (after, script) = if enable {
        let (after, script) = install(json)?;
        if !present {
            files.raw.mkdir(folder.as_bytes(), private(0o700)).await.map_err(|_| WRITE)?;
        }
        if let Some(old) = old {
            // install has already checked that the command no longer runs it.
            previous(&old)?;
            remove_helper(files, &helper, &old).await?;
        }
        create(files, &helper, &script).await?;
        (Some(after), script)
    } else {
        let script = old.ok_or(EDITED)?;
        (undo(json, &script)?, script)
    };
    let save = async {
        if enable && settings_at(files, &settings).await? != before {
            return Err(CHANGED);
        }
        let Some(after) = after else { return Ok(()) };
        if before.is_some() {
            // As for a text in Files, keep the owner, permissions and links.
            files.write_over(&settings, after.as_bytes()).await.map_err(|_| {
                "Could not save the Claude Code settings. Check settings.json. It may be incomplete."
            })
        } else {
            create(files, &settings, &after).await
        }
    }
    .await;
    if (enable && save.is_err()) || (!enable && save.is_ok()) {
        remove_helper(files, &helper, &script).await?;
    }
    save?;
    if !enable
        && files.look(&cache).await.map_err(|_| READ)?.is_some_and(|attrs| attrs.is_regular())
    {
        files
            .raw
            .remove(cache.as_bytes())
            .await
            .map_err(|_| "The status line is restored, but the usage file could not be removed.")?;
    }
    Ok(enable)
}
