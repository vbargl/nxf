//! Tests for src/platform/flake.rs.

use crate::common::{assert_contains, fixture, hostname, names};
use nxf::platform::flake::{self, InputUpdate};
use serde_json::json;

/// Update summaries compare full pins and include added and removed inputs.
#[test]
fn input_updates() {
    let before = json!({
        "root": "root",
        "nodes": {
            "root": {"inputs": {"a": "a", "removed": "removed", "follows": ["a"]}},
            "a": {"locked": {"rev": "0123456789ab1111"}},
            "removed": {"locked": {"rev": "eeeeeeeeeeeeeeee"}},
        }
    });
    let mut after = before.clone();
    after["nodes"]["a"]["locked"]["rev"] = json!("0123456789ab2222");
    after["nodes"]["root"]["inputs"]
        .as_object_mut()
        .unwrap()
        .shift_remove("removed");
    after["nodes"]["root"]["inputs"]["added"] = json!("added");
    after["nodes"]["added"] = json!({"locked": {"rev": "aaaaaaaaaaaaaaaa"}});
    let update = |name: &str, before: &str, after: &str, changed: bool| InputUpdate {
        name: name.to_string(),
        before: before.to_string(),
        after: after.to_string(),
        changed,
    };
    assert_eq!(
        flake::input_updates(&before, &after, &[]),
        [
            update("a", "0123456789ab", "0123456789ab", true),
            update("removed", "eeeeeeeeeeee", "removed", true),
            update("follows", "follows a", "follows a", false),
            update("added", "new", "aaaaaaaaaaaa", true),
        ]
    );
    let follows = flake::input_updates(&before, &after, &names(&["follows"]));
    assert_eq!(follows.len(), 1);
    assert!(!follows[0].changed);
}

/// The lockfile of the checkout is read, and its root inputs are those of the
/// flake, a and b.
#[test]
fn lock() {
    let fx = fixture();
    let lock = flake::lock(&fx.checkout).unwrap();
    assert_eq!(flake::root_inputs(&lock), ["a", "b"]);
}

/// Update changes only the named inputs and does not commit the lockfile.
#[test]
fn update() {
    let fx = fixture();
    let (a, b) = (fx.locked("a"), fx.locked("b"));
    fx.bump(&["a", "b"]);
    flake::update(&fx.checkout, &names(&["b"]), false).unwrap();
    assert_eq!(fx.locked("a"), a);
    assert_ne!(fx.locked("b"), b);
    assert_eq!(fx.porcelain(), "M flake.lock");
}

/// Configurations are the attribute names of nixosConfigurations.
#[test]
fn configurations() {
    let fx = fixture();
    assert_eq!(flake::configurations(&fx.checkout).unwrap(), [hostname()]);
}

/// The configuration is the one named default, then the only one.
#[test]
fn choose() {
    assert_eq!(flake::choose(&names(&["default"])).unwrap(), "default");
    assert_eq!(flake::choose(&names(&["node-7"])).unwrap(), "node-7");
    assert_eq!(
        flake::choose(&names(&["a", "default", "b"])).unwrap(),
        "default"
    );
    assert_contains(
        &flake::choose(&names(&["a", "b"])).unwrap_err(),
        "none is named default",
    );
    assert_contains(&flake::choose(&[]).unwrap_err(), "no nixosConfigurations");
}
