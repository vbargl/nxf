//! Tests for src/client/cli.rs: command routing.

use crate::common::{assert_contains, fixture};

/// Version prints the tool version.
#[test]
fn version() {
    let result = fixture().run(&["version"]);
    result.ok();
    assert_eq!(
        result.stdout.trim(),
        format!("nxf {}", env!("CARGO_PKG_VERSION"))
    );
}

/// Help describes only machine commands.
#[test]
fn help() {
    let result = fixture().run(&[]);
    result.ok();
    assert_contains(&result.stdout, "Usage:");
    assert!(!result.stdout.contains("Tasks:"));
    assert_eq!(result.stdout.matches("\n  upgrade ").count(), 1);
    assert_contains(&result.stdout, "auto-update");
    assert_contains(&result.stdout, "Machine:");
    assert_contains(&result.stdout, "nxf upgrade --try");
    let fx = fixture();
    for args in [["upgrade", "--help"], ["help", "upgrade"]] {
        let help = fx.run(&args);
        help.ok();
        assert_contains(&help.stdout, "Usage: nxf upgrade");
        assert_contains(&help.stdout, "--timeout");
        assert_contains(&help.stdout, "--context");
    }
}

/// Commands refuse an extra word instead of running it as a task: each fails
/// with the cause of its refusal, and nh is not called.
#[test]
fn commands_reject_tasks() {
    let fx = fixture();
    for (args, cause) in [
        (&["version", "update"][..], "unexpected argument 'update'"),
        (&["status", "update"], "unexpected argument 'update'"),
        (&["doctor", "update"], "unexpected argument 'update'"),
        (
            &["init", "machine", "more", "--template", "x#y"],
            "unexpected argument 'more'",
        ),
        (
            &["install", "machine", "more"],
            "unexpected argument 'more'",
        ),
        (
            &[
                "rollout",
                "--config",
                "hosts.toml",
                "--template",
                "x#y",
                "more",
            ],
            "✗ Inputs and --batch belong to the upgrade",
        ),
        (&["auto-update", "more"], "unexpected argument 'more'"),
    ] {
        let result = fx.run(args);
        assert_ne!(result.code, 0, "nxf {} succeeded", args.join(" "));
        assert_contains(&result.stderr, cause);
    }
    assert!(fx.nh_calls().is_empty());
}

#[test]
fn no_local_fallback() {
    let fx = fixture()
        .with("NXF_SOCKET", "")
        .with("NXF_FLAKE", "/nonexistent");
    for args in [
        &["status"][..],
        &["upgrade"],
        &["read"],
        &["edit"],
        &["rollback"],
        &["hold", "--reason", "test"],
        &["release"],
        &["doctor"],
        &["version", "--system"],
        &["auto-update"],
    ] {
        let result = fx.run(args);
        assert_ne!(result.code, 0, "{args:?}");
        assert_contains(&result.stderr, "No active context");
    }
    for args in [
        &["update"][..],
        &["build"],
        &["switch"],
        &["test"],
        &["boot"],
        &["serve"],
        &["machine-request"],
        &["upgrade", "--refresh"],
        &["status", "--local"],
    ] {
        assert_eq!(fx.run(args).code, 2, "{args:?}");
    }
    assert!(fx.nh_calls().is_empty());
}

#[test]
fn json_refusals() {
    let fx = fixture();
    for args in [["upgrade", "--json"], ["build", "--json"]] {
        let r = fx.run(&args);
        assert_ne!(r.code, 0);
        let v: serde_json::Value = serde_json::from_str(&r.stdout).unwrap();
        assert!(v["error"].is_string());
    }
}

/// Even a usable local checkout cannot substitute for an unreachable API.
#[test]
fn disconnected_client_cannot_upgrade() {
    let fx = crate::common::machine().with("NXF_SOCKET", "");
    let server = crate::common::api::start(&fx);
    let before = fx.head();
    fx.bump(&["a"]);
    drop(server);
    let result = fx.run(&["upgrade", "a"]);
    assert_ne!(result.code, 0);
    assert_contains(&result.stderr, "Cannot reach");
    assert_eq!(fx.head(), before);
    assert!(fx.nh_calls().is_empty());
}
