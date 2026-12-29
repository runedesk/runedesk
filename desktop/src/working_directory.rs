//! Where a terminal starts. Only the server can expand its own home folder.

use std::path::{Path, PathBuf};

use crate::platform::paths;

/// A path on this computer. The drive may not be there until the session opens.
pub fn local(name: &str) -> Result<PathBuf, &'static str> {
    in_home(name, paths::home().as_deref())
}

pub fn in_home(name: &str, home: Option<&Path>) -> Result<PathBuf, &'static str> {
    let path = Path::new(name);
    let folder = match path.strip_prefix("~") {
        Ok(rest) => home.ok_or("Could not find the home folder.")?.join(rest),
        Err(_) => path.to_owned(),
    };
    if !folder.is_absolute() {
        return Err("Enter a full path, such as ~/work.");
    }
    if name.contains('\0') {
        return Err("A folder name cannot contain a null character.");
    }
    Ok(folder)
}

/// Many shells keep a command out of their history if it starts with a space.
pub fn go_to(name: &str) -> Result<String, &'static str> {
    // Not all shells agree on what a backslash means between quotes.
    if name.contains('\\') || name.contains(char::is_control) {
        return Err("Choose a folder without backslashes or control characters.");
    }
    let quote = |text: &str| text.replace('\'', r"'\''");
    let command = if name == "~" {
        " cd ~\r".to_owned()
    } else if let Some(rest) = name.strip_prefix("~/") {
        format!(" cd ~/'{}'\r", quote(rest))
    } else if name.starts_with('/') {
        format!(" cd '{}'\r", quote(name))
    } else {
        return Err("Start the path with / or ~/, or enter ~ for the home folder.");
    };
    Ok(command)
}
