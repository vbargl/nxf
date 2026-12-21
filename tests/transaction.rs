//! Transaction workers run with a disposable checkout, store paths and mock nh.
mod common;

use common::{commit, fake_systems, fixture, git, sh, Fixture};
use serde_json::{json, Value};
use std::fs;
use std::process::Command;

fn machine() -> Fixture {
    let systems = fake_systems();
    let fx = fixture()
        .with("NXF_SYSTEM", &systems.one)
        .with("NXF_TEST_BUILD", &systems.two);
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
        nxf::transaction::automatic(None)
    } else {
        nxf::transaction::execute(&request)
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
        .args(["--exact", "worker"])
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
    assert_eq!(fs::read_to_string(secret).unwrap(), "current");
    assert_eq!(fx.nh_actions(), ["build", "test", "boot", "test", "boot"]);
}
