//! Tests for src/updates/auto_update.rs: the unattended update, end to end.

use crate::common;
use crate::common::{
    append, assert_contains, details, fake_systems, git, lose, outcomes, pair, saved, strategies,
};

/// A managed run must take the lock before inspecting the live flake.
#[test]
fn busy_managed_update_skips_before_reading_inputs() {
    let fx = common::machine();
    std::fs::create_dir_all(&fx.updater).unwrap();
    let lock = std::fs::File::create(fx.updater.join("run.lock")).unwrap();
    lock.lock().unwrap();
    std::fs::remove_file(fx.checkout.join("flake.lock")).unwrap();
    fx.run(&["scheduled-update"]).ok();
    assert_eq!(
        details(&saved(&fx)["results"][0]),
        ["another run is going on"]
    );
    std::fs::write(fx.updater.join("transaction.json"), r#"{"phase":"trial"}"#).unwrap();
    fx.run(&["scheduled-update"]).ok();
    assert_eq!(
        details(&saved(&fx)["results"][0]),
        ["waiting for trial confirmation"]
    );
}

/// A new input revision is built, committed and switched to.
#[test]
fn updates_and_switches() {
    let system = &fake_systems().one;
    let fx = common::machine().with("NXF_TEST_BUILD", system);
    let old = fx.locked("a");
    fx.bump(&["a"]);
    let result = fx.run(&["scheduled-update"]);
    result.ok();
    assert_ne!(fx.locked("a"), old);
    assert_eq!(fx.porcelain(), "");
    assert_eq!(fx.nh_actions(), ["build", "test", "boot"]);
    let report = saved(&fx);
    assert!(report["time"].as_u64().unwrap() > 0);
    assert_eq!(
        outcomes(&report),
        [pair("update", "done"), pair("switch", "done")]
    );
    assert_contains(&result.stdout, "  ✓ update\n  ✓ switch\n");
}

#[test]
fn commits_without_email() {
    let system = &fake_systems().one;
    let fx = common::machine()
        .with("NXF_TEST_BUILD", system)
        .with("GIT_AUTHOR_NAME", "nxf")
        .with("GIT_COMMITTER_NAME", "nxf")
        .with("GIT_AUTHOR_EMAIL", "")
        .with("GIT_COMMITTER_EMAIL", "");
    fx.bump(&["a"]);
    fx.run(&["scheduled-update"]).ok();
    assert_eq!(
        git(&fx.checkout, &["log", "-1", "--format=%an <%ae> %cn <%ce>"]),
        "nxf <> nxf <>"
    );
}

#[test]
fn unchanged_and_running() {
    let fx = common::machine();
    fx.run(&["scheduled-update"]).ok();
    assert_eq!(outcomes(&saved(&fx)), [pair("update", "skipped")]);
    assert!(fx.nh_calls().is_empty());
}
#[test]
fn uncommitted_changes() {
    let fx = common::machine();
    append(&fx.checkout.join("flake.nix"), "# local edit");
    assert_eq!(fx.run(&["scheduled-update"]).code, 1);
    assert!(fx.nh_calls().is_empty());
    assert!(std::fs::read_to_string(fx.checkout.join("flake.nix"))
        .unwrap()
        .ends_with("# local edit"));
}
#[test]
fn failed_build_is_restored() {
    let fx = common::machine().with("NXF_TEST_NH_FAIL_ACTION", "build");
    let before = (fx.head(), fx.locked("a"));
    fx.bump(&["a"]);
    assert_eq!(fx.run(&["scheduled-update"]).code, 1);
    assert_eq!((fx.head(), fx.locked("a")), before);
    assert_eq!(fx.nh_actions(), ["build"]);
    assert_eq!(outcomes(&saved(&fx)), [pair("update", "failed")]);
}
#[test]
fn off_is_left_alone() {
    let fx = common::machine();
    strategies(&fx, r#"{ inputs.a = "off"; }"#);
    fx.record_build(&fake_systems().one);
    let a = fx.locked("a");
    let b = fx.locked("b");
    fx.bump(&["a", "b"]);
    fx.run(&["scheduled-update"]).ok();
    assert_eq!(fx.locked("a"), a);
    assert_ne!(fx.locked("b"), b);
    let _api = common::api::start(&fx);
    fx.run(&["upgrade", "a"]).ok();
    assert_ne!(fx.locked("a"), a);
}
#[test]
fn all_off() {
    let fx = common::machine();
    strategies(&fx, r#"{ strategy = "off"; }"#);
    fx.bump(&["a"]);
    fx.run(&["scheduled-update"]).ok();
    assert_eq!(outcomes(&saved(&fx)), [pair("update", "skipped")]);
    assert!(fx.nh_calls().is_empty());
}
#[test]
fn independent_inputs() {
    for (policy, outcome) in [("report", "reported"), ("flag", "flagged")] {
        let fx = common::machine();
        strategies(&fx, &format!("{{ inputs.a = \"{policy}\"; }}"));
        fx.record_build(&fake_systems().one);
        let a = fx.locked("a");
        let b = fx.locked("b");
        lose(&fx, "a");
        fx.bump(&["b"]);
        fx.run(&["scheduled-update"]).ok();
        assert_eq!(fx.locked("a"), a);
        assert_ne!(fx.locked("b"), b);
        assert_eq!(saved(&fx)["results"][0]["outcome"], outcome);
    }
}
#[test]
fn unknown_strategy() {
    let fx = common::machine().with("NXF_TEST_BUILD", &fake_systems().one);
    strategies(&fx, "{ inputs.a = \"sometimes\"; }");
    fx.bump(&["a"]);
    let result = fx.run(&["scheduled-update"]);
    assert_ne!(result.code, 0);
    assert_contains(&result.stderr, "unknown update strategy 'sometimes'");
    assert!(fx.nh_calls().is_empty());
}
