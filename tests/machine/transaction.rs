//! Transaction workers run with a disposable checkout, store paths and mock nh.

use crate::common;
use crate::common::{commit, fake_systems, fixture, git, sh, Fixture};
use serde_json::{json, Value};
use std::fs;
use std::process::Command;

fn machine() -> Fixture {
    let systems = fake_systems();
    let mut fx = fixture()
        .with("NXF_INPUT", "path:./nxf")
        .with("NXF_TEST_BUILD", &systems.two);
    let running = fx.dir.join("running");
    std::os::unix::fs::symlink(&systems.one, &running).unwrap();
    fx.set("NXF_SYSTEM", running);
    common::append(
        &fx.dir.join("bin/nh"),
        "\nif [[ $2 == test ]]; then ln -sfn \"$3\" \"$NXF_SYSTEM\"; fi\n",
    );
    let path = fx.checkout.join("flake.nix");
    let source = fs::read_to_string(&path).unwrap().replacen(
        "{\n",
        "{\n  inputs.nxf.url = \"path:./nxf\";\n",
        1,
    );
    fs::write(path, source).unwrap();
    fs::create_dir(fx.checkout.join("nxf")).unwrap();
    fs::write(fx.checkout.join("nxf/flake.nix"), "{outputs = _: {};}").unwrap();
    git(&fx.checkout, &["add", "."]);
    sh("nix", &["flake", "lock", fx.checkout.to_str().unwrap()]);
    commit(&fx.checkout, "managed");
    fx.record_build(&systems.one);
    fx
}

/// Isolate the service environment in a new test process.
#[test]
fn worker() {
    let Ok(request) = std::env::var("NXF_TEST_REQUEST") else {
        return;
    };
    let request: Value = serde_json::from_str(&request).unwrap();
    let result = if request["op"] == "automatic" {
        nxf::machine::transaction::automatic(None)
    } else {
        nxf::machine::transaction::execute(&request)
    };
    fs::write(
        std::env::var("NXF_TEST_RESPONSE").unwrap(),
        serde_json::to_string(&result).unwrap(),
    )
    .unwrap();
}

fn call(fx: &Fixture, request: Value) -> Result<Value, String> {
    let path = fx.dir.join("response");
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "transaction::worker"])
        .env_clear()
        .envs(&fx.env)
        .env("NXF_TEST_REQUEST", request.to_string())
        .env("NXF_TEST_RESPONSE", &path)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

fn trial(fx: &Fixture) -> Value {
    fx.bump(&["a"]);
    call(fx, json!({"op":"upgrade","timeout":120,"inputs":["a"]})).unwrap()
}

#[test]
fn terminal_trial_and_rollback() {
    let fx = machine().with("NXF_MANAGED", "1").with("NO_COLOR", "1");
    let previous = fx.head();
    let pending = trial(&fx);
    let status = fx.run(&["status"]);
    status.ok();
    for label in [
        "CANDIDATE",
        "CONFIRMED",
        "DEADLINE",
        "nxf upgrade",
        "nxf rollback",
        &previous[..7],
        &pending["revision"].as_str().unwrap()[..7],
    ] {
        common::assert_contains(&status.stdout, label);
    }
    common::assert_lacks(&status.stdout, "\x1b");
    common::assert_lacks(&status.stdout, "Changes when switched");
    let narrow = fx.terminal(60, &["status"]);
    narrow.ok();
    let deadline = narrow
        .stdout
        .lines()
        .find_map(|line| line.strip_prefix("  DEADLINE   "))
        .expect("deadline below narrow row");
    assert!(deadline.ends_with(" UTC"), "{deadline}");
    common::assert_contains(&status.stdout, deadline);
    let result = fx.run(&["rollback"]);
    result.ok();
    common::assert_contains(&result.stdout, "OPERATION");
    common::assert_contains(&result.stdout, "reverted");
    common::assert_contains(&result.stdout, &previous[..7]);
    let result = fx.run(&["upgrade", "a"]);
    result.ok();
    common::assert_contains(&result.stdout, "confirmed");
    common::assert_contains(&result.stdout, &fx.head()[..7]);
}

/// Never pair a different checkout with a running system, with or without a record.
#[test]
fn mismatched_running() {
    let fx = machine();
    fx.record_build(&fake_systems().two);
    let request = json!({"op":"upgrade"});
    assert!(call(&fx, request.clone())
        .unwrap_err()
        .contains("does not match"));
    assert!(fx.nh_calls().is_empty());
    fs::remove_file(fx.systems().join(fx.tree())).unwrap();
    assert!(call(&fx, request).unwrap_err().contains("does not match"));
    assert_eq!(fx.nh_actions(), ["build"]);
}

/// A verified rebuild allows an unrecorded, matching system to be managed.
#[test]
fn unknown_running() {
    let fx = machine().with("NXF_TEST_BUILD", &fake_systems().one);
    fs::remove_file(fx.systems().join(fx.tree())).unwrap();
    call(&fx, json!({"op":"upgrade"})).unwrap();
    assert_eq!(fx.nh_actions(), ["build"]);
    assert_eq!(
        fs::read_link(fx.systems().join(fx.tree())).unwrap(),
        fake_systems().one
    );
}

/// Neither an unchanged upgrade nor replaying an edit consumes the rollback target.
#[test]
fn preserve_previous() {
    let fx = machine();
    let original = fx.head();
    let edit = json!({"op":"edit","files":[{"path":"new.nix","content":"{}"}]});
    call(&fx, edit.clone()).unwrap();
    call(&fx, edit).unwrap();
    let reply = call(&fx, json!({"op":"upgrade","fleet":true})).unwrap();
    assert_eq!(reply["unchanged"], true);
    assert_eq!(reply["revision"], fx.head());
    assert_eq!(fx.nh_actions(), ["build", "test", "boot"]);
    call(&fx, json!({"op":"rollback"})).unwrap();
    assert_eq!(fx.head(), original);
}

/// A lost build record must not let an unrelated retained system through.
#[test]
fn rollback_requires_matching_build() {
    let fx = machine();
    let record = fx.systems().join(fx.tree());
    call(
        &fx,
        json!({"op":"edit","files":[{"path":"new.nix","content":"{}"}]}),
    )
    .unwrap();
    let current = fx.head();
    fs::remove_file(record).unwrap();
    assert!(call(&fx, json!({"op":"rollback"}))
        .unwrap_err()
        .contains("disagree"));
    assert_eq!(fx.head(), current);
    assert_eq!(fx.nh_actions(), ["build", "test", "boot", "build"]);
}

/// Confirmation refuses a changed candidate before writing the boot default.
#[test]
fn changed_candidate() {
    let fx = machine();
    trial(&fx);
    let journal: Value =
        serde_json::from_slice(&fs::read(fx.updater.join("transaction.json")).unwrap()).unwrap();
    let staged = fx
        .dir
        .join(journal["stage"].as_str().unwrap())
        .join("flake");
    common::append(&staged.join("flake.nix"), "\n# external mutation\n");
    assert!(call(&fx, json!({"op":"upgrade"}))
        .unwrap_err()
        .contains("uncommitted"));
    assert_eq!(fx.nh_actions(), ["build", "test"]);
    call(&fx, json!({"op":"rollback"})).unwrap();
}

/// A queued confirmation cannot start a new upgrade when the trial disappears.
#[test]
fn queued_confirmation() {
    use std::io::Write;
    use std::process::Stdio;
    use std::time::{Duration, Instant};
    let fx = machine();
    trial(&fx);
    let path = fx.updater.join("run.lock");
    let lock = fs::File::open(&path).unwrap();
    lock.lock().unwrap();
    let mut child = fx
        .command(&["machine-request"])
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    write!(child.stdin.take().unwrap(), "{}", json!({"op":"upgrade"})).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let fds = format!("/proc/{}/fd", child.id());
    while !fs::read_dir(&fds)
        .unwrap()
        .flatten()
        .any(|fd| fs::read_link(fd.path()).is_ok_and(|p| p == path))
    {
        assert!(
            Instant::now() < deadline,
            "confirmation did not reach the lock"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    fs::remove_file(fx.updater.join("transaction.json")).unwrap();
    drop(lock);
    let result = child.wait_with_output().unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("pending trial changed"));
    assert_eq!(fx.nh_actions(), ["build", "test"]);
}

/// One unavailable input leaves its pin intact while other updates are deployed.
#[test]
fn independent_inputs() {
    let fx = machine();
    let old_a = fx.locked("a");
    let old_b = fx.locked("b");
    common::lose(&fx, "a");
    fx.bump(&["b"]);
    let result = call(&fx, json!({"op":"automatic"})).unwrap();
    assert_eq!(result["failures"][0]["input"], "a", "{result}");
    assert_eq!(fx.locked("a"), old_a);
    assert_ne!(fx.locked("b"), old_b);
    assert_eq!(fx.nh_actions(), ["build", "test", "boot"]);
}

/// The timer does not rebuild an unchanged running system.
#[test]
fn unchanged_running() {
    let fx = machine();
    fx.record_build(&fake_systems().one);
    let result = call(&fx, json!({"op":"automatic"})).unwrap();
    assert!(result["skipped"].is_string(), "{result}");
    assert!(fx.nh_calls().is_empty());
}

/// A confirmation never updates the pins or rebuilds, even after another input change.
#[test]
fn confirm_exact_candidate() {
    let fx = machine();
    let head = fx.head();
    let pending = trial(&fx);
    assert_eq!(fx.head(), head);
    assert_eq!(pending["phase"], "trial");
    assert_eq!(pending["previous"]["revision"], head);
    assert_eq!(fx.nh_actions(), ["build", "test"]);
    assert!(call(&fx, json!({"op":"upgrade","inputs":["a"]})).is_err());
    assert!(call(&fx, json!({"op":"upgrade","inputs":[],"fleet":true})).is_err());
    assert_eq!(
        call(&fx, json!({"op":"automatic"})).unwrap()["skipped"],
        "waiting for trial confirmation"
    );
    fx.bump(&["b"]);
    let result = call(&fx, json!({"op":"upgrade"})).unwrap();
    assert_eq!(result["revision"], pending["revision"]);
    assert_eq!(fx.head(), pending["revision"].as_str().unwrap());
    assert_eq!(fx.nh_actions(), ["build", "test", "boot"]);
    assert!(!fx.updater.join("transaction.json").exists());
}

/// Timeout restores A and an expired confirmation never starts a fresh upgrade.
#[test]
fn expires() {
    let fx = machine();
    let head = fx.head();
    trial(&fx);
    let path = fx.updater.join("transaction.json");
    let mut journal: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    journal["deadline"] = json!(0);
    fs::write(&path, journal.to_string()).unwrap();
    assert!(call(&fx, json!({"op":"upgrade"}))
        .unwrap_err()
        .contains("expired"));
    assert_eq!(fx.head(), head);
    assert_eq!(fx.nh_actions(), ["build", "test", "test"]);
    assert!(fx
        .nh_calls()
        .last()
        .unwrap()
        .contains(fake_systems().one.to_str().unwrap()));
    assert!(!path.exists());
}

/// After the decision is saved recovery finishes publication, and rollback retains secrets.
#[test]
fn recover_confirmation_and_rollback() {
    let mut fx = machine();
    let original = fx.head();
    let pending = trial(&fx);
    fx.set("NXF_TEST_NH_FAIL_ACTION", "boot");
    assert!(call(&fx, json!({"op":"upgrade"})).is_err());
    assert_eq!(fx.head(), original);
    fx.unset("NXF_TEST_NH_FAIL_ACTION");
    call(&fx, json!({"op":"recover"})).unwrap();
    assert_eq!(fx.head(), pending["revision"].as_str().unwrap());
    fs::create_dir(fx.checkout.join("secrets")).unwrap();
    fs::write(fx.checkout.join("secrets/key"), "current").unwrap();
    call(&fx, json!({"op":"rollback"})).unwrap();
    assert_eq!(fx.head(), original);
    assert_eq!(
        fs::read_to_string(fx.checkout.join("secrets/key")).unwrap(),
        "current"
    );
    assert_eq!(
        fx.nh_actions(),
        ["build", "test", "boot", "boot", "test", "boot"]
    );
}

/// A failed build never publishes the candidate.
#[test]
fn failed_build() {
    let fx = machine().with("NXF_TEST_NH_FAIL_ACTION", "build");
    fx.bump(&["a"]);
    let head = fx.head();
    assert!(call(&fx, json!({"op":"upgrade"})).is_err());
    assert_eq!(fx.head(), head);
    assert_eq!(fx.nh_actions(), ["build"]);
    assert!(!fx.updater.join("transaction.json").exists());
}

/// Failed automatic health checks reactivate A and suppress retries for the same tree.
#[test]
fn unhealthy() {
    let fx = machine();
    let head = fx.head();
    let checks = fx.dir.join("no-health-checks");
    fs::create_dir(&checks).unwrap();
    common::write_script(&checks.join("check"), "#!/bin/sh\nexit 1\n");
    fs::write(fx.dir.join("health.conf"), "timeout=1\ninterval=2\n").unwrap();
    fx.bump(&["a"]);
    let result = call(&fx, json!({"op":"automatic"})).unwrap();
    assert_eq!(result["health"], "failed", "{result}");
    let again = call(&fx, json!({"op":"automatic"})).unwrap();
    assert!(again["skipped"]
        .as_str()
        .unwrap()
        .contains("failed its health check"));
    assert_eq!(fx.head(), head);
    assert_eq!(fx.nh_actions(), ["build", "test", "test"]);
}

/// An edit waiting behind a writer checks its SHA against the published tree.
#[test]
fn queued_conflict() {
    use std::io::Write;
    use std::process::Stdio;
    let fx = machine();
    let response = call(&fx, json!({"op":"read"})).unwrap();
    let mut file = response["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["path"] == "flake.nix")
        .unwrap()
        .clone();
    let original = file["content"].as_str().unwrap().to_owned();
    file["content"] = json!(format!("# operator\n{original}"));
    let lock = fs::File::open(fx.updater.join("run.lock")).unwrap();
    lock.lock().unwrap();
    let mut child = fx
        .command(&["machine-request"])
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    write!(
        child.stdin.take().unwrap(),
        "{}",
        json!({"op":"edit","files":[file]})
    )
    .unwrap();
    let winner = format!("# concurrent writer\n{original}");
    fs::write(fx.checkout.join("flake.nix"), &winner).unwrap();
    git(&fx.checkout, &["add", "flake.nix"]);
    commit(&fx.checkout, "concurrent writer");
    fx.record_build(&fake_systems().one);
    assert!(child.try_wait().unwrap().is_none());
    drop(lock);
    let output = child.wait_with_output().unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("Edit conflict: flake.nix"), "{stderr}");
    assert_eq!(
        fs::read_to_string(fx.checkout.join("flake.nix")).unwrap(),
        winner
    );
    assert!(fx.nh_calls().is_empty());
}

/// An edit which fails activation restores both the source and the runtime secret.
#[test]
fn failed_edit_activation() {
    let mut fx = machine().with("NXF_TEST_NH_FAIL_ACTION", "test");
    let head = fx.head();
    let edit = json!({"op":"edit","files":[{"path":"secrets/key","content":"new"},{"path":"new.nix","content":"{}"}]});
    assert!(call(&fx, edit).is_err());
    assert_eq!(fx.head(), head);
    assert!(!fx.checkout.join("secrets/key").exists());
    assert!(!fx.checkout.join("new.nix").exists());
    fx.unset("NXF_TEST_NH_FAIL_ACTION");
    call(&fx, json!({"op":"recover"})).unwrap();
    assert!(!fx.updater.join("transaction.json").exists());
}

/// A rejected batch publishes neither the new file nor the conflicting secret.
#[test]
fn edit_conflict_and_secret_rollback() {
    let fx = machine();
    let original = fx.head();
    fx.bump(&["a"]);
    call(&fx, json!({"op":"upgrade"})).unwrap();
    let secret = fx.checkout.join("secrets/key");
    call(
        &fx,
        json!({"op":"edit","files":[{"path":"secrets/key","content":"current"}]}),
    )
    .unwrap();
    let conflict = call(&fx,json!({"op":"edit","files":[{"path":"x.nix","content":"{}"},{"path":"secrets/key","content":"other"}]})).unwrap_err();
    assert!(conflict.contains("secrets/key"), "{conflict}");
    assert!(!fx.checkout.join("x.nix").exists());
    assert!(git(&fx.checkout, &["ls-files", "secrets"]).is_empty());
    call(&fx, json!({"op":"rollback"})).unwrap();
    assert_eq!(fx.head(), original);
    assert_eq!(fs::read_to_string(secret).unwrap(), "current");
    assert_eq!(
        fx.nh_actions(),
        ["build", "test", "boot", "build", "test", "boot", "test", "boot"]
    );
}
