//! What this build calls itself towards the system. The files in `packaging/` use the
//! same names.

use std::path::Path;

/// The name of the program, its packages and its window. RuneDesk 0.1 has the shorter one:
/// its installer ends every process called `RuneDesk.exe` and empties the folder of that
/// name, and its packages for Linux are called `runedesk`.
pub const NAME: &str = "runedesk-app";
/// The name that the previews had. A copy that was one can still go by it.
pub const PREVIEW_NAME: &str = "runedesk-preview";
/// What people read.
pub const PRODUCT: &str = "RuneDesk";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// The commit that GitHub built. Absent in a build from anywhere else.
pub const COMMIT: Option<&str> = option_env!("GITHUB_SHA");

/// What a copy of this program calls itself when an updater asks it.
pub fn name_of(program: &Path) -> &'static str {
    let is_for_previews = program.file_stem().is_some_and(|stem| stem == PREVIEW_NAME);
    if is_for_previews { PREVIEW_NAME } else { NAME }
}
