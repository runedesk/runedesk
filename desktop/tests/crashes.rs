//! What stays behind after an error in RuneDesk itself. The hook that writes it is for a
//! whole process, so this one has it to itself.

use runedesk::crash;
use runedesk::platform::paths::AppPaths;

#[test]
fn a_panic_leaves_its_place_but_not_its_message() {
    let folder = tempfile::tempdir().unwrap();
    let paths = AppPaths::at(folder.path().join("native"));
    paths.prepare().unwrap();
    crash::record(&paths);
    assert_eq!(crash::contain(|| 7), Some(7));
    assert!(!paths.crashes().exists());

    let typed = "synthetic-secret";
    assert_eq!(crash::contain(|| panic!("cannot use {typed}")), None::<()>);
    let noted = std::fs::read_to_string(paths.crashes()).unwrap();
    assert!(noted.contains(env!("CARGO_PKG_VERSION")) && noted.contains(file!()), "{noted}");
    assert!(!noted.contains(typed), "{noted}");
}
