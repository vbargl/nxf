//! Tests for src/platform/state.rs. Tests that need their own environment are in
//! tests/environment.rs.

use std::path::Path;

use crate::common;
use nxf::platform::state;

/// The records, the results and the mark of an installation have one name
/// each, in the updater's state.
#[test]
fn names() {
    assert_eq!(state::SYSTEMS, "systems");
    assert_eq!(state::INSTALLED, "installed.json");
    assert_eq!(state::UPDATER, "/var/lib/nxf");
    assert_eq!(
        state::update_file(Path::new("/state")),
        Path::new("/state/update.json")
    );
}

/// A directory can be used when this process can search it and create entries
/// in it; a file, a missing path and a directory it may only read cannot.
#[test]
fn writable() {
    use std::os::unix::fs::PermissionsExt;
    let dir = common::temp_dir("state");
    assert!(state::writable_directory(&dir));
    assert!(!state::writable_directory(&dir.join("missing")));
    std::fs::write(dir.join("file"), "").unwrap();
    assert!(!state::writable_directory(&dir.join("file")));
    let locked = dir.join("locked");
    std::fs::create_dir(&locked).unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();
    // The superuser may write anywhere.
    let superuser = unsafe { libc::geteuid() } == 0;
    assert_eq!(state::writable_directory(&locked), superuser);
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}
