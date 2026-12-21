//! Candidate changes use real local flakes and never activate the system.

use crate::common::{commit, fixture, git, Fixture};
use nxf::machine::edit;
use serde_json::json;
use std::fs;

fn with_input(url: &str) -> bool {
    if std::env::var("NXF_INPUT").as_deref() == Ok(url) {
        return true;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", std::thread::current().name().unwrap()])
        .env("NXF_INPUT", url)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    false
}

/// Validate pinned official sources and reject aliases, mirrors and subdirectories.
#[test]
fn identity() {
    if !with_input("github:vbargl/nxf") {
        return;
    }
    let fx = fixture();
    let source = json!({"type":"github","owner":"vbargl","repo":"nxf","rev":"a".repeat(40)});
    let lock = json!({"root":"machine","nodes":{"machine":{"inputs":{"nxf":"nxf_2"}},"nxf_2":{"original":source,"locked":source}}});
    let check = |value: &serde_json::Value| {
        fs::write(fx.checkout.join("flake.lock"), value.to_string()).unwrap();
        edit::verify_input(&fx.checkout)
    };
    check(&lock).unwrap();
    for key in ["original", "locked"] {
        for field in ["owner", "repo", "host", "dir"] {
            let mut other = lock.clone();
            other["nodes"]["nxf_2"][key][field] = json!("elsewhere");
            assert!(check(&other).is_err());
        }
    }
    let mut other = lock.clone();
    other["nodes"]["nxf_2"]["flake"] = json!(false);
    assert!(check(&other).is_err());
    let mut other = lock.clone();
    other["nodes"]["machine"]["inputs"]["nxf"] = json!(["nxf_2"]);
    assert!(check(&other).is_err());
    let mut git_lock = lock;
    for key in ["original", "locked"] {
        git_lock["nodes"]["nxf_2"][key] =
            json!({"type":"git","url":"https://github.com/vbargl/nxf.git"});
    }
    check(&git_lock).unwrap();
}

/// Bootstrap against a real Git input without contacting GitHub.
#[test]
fn bootstrap() {
    let fx = fixture();
    let source = fx.dir.join("a");
    fs::write(source.join("flake.nix"), "{ outputs = _: {}; }").unwrap();
    commit(&source, "fixture flake");
    if std::env::var_os("NXF_TEST_BOOTSTRAP").is_some() {
        edit::ensure_input(&fx.checkout).unwrap();
        edit::verify_input(&fx.checkout).unwrap();
        return;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", std::thread::current().name().unwrap()])
        .env("NXF_TEST_BOOTSTRAP", "1")
        .env("NXF_INPUT", format!("git+file://{}", source.display()))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
}

/// Run the editor in a child with its own EDITOR, and retain only failed edits.
#[test]
fn document() {
    if std::env::var_os("NXF_TEST_EDIT_DOCUMENT").is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", std::thread::current().name().unwrap()])
            .env("NXF_TEST_EDIT_DOCUMENT", "1")
            .env("EDITOR", "sh -c 'sed -i \"/-- drop#/,+1d\" \"$1\"; echo \"-- new --\" >> \"$1\"; echo new >> \"$1\"' test")
            .output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        return;
    }
    let fx = fixture();
    let dir = &fx.checkout;
    fs::write(dir.join("a"), "no final newline").unwrap();
    fs::write(dir.join("drop"), "remove me").unwrap();
    commit(dir, "edit");
    let error = edit::interactive(vec![], false, |req| {
        if req["op"] == "read" {
            return edit::read(dir, req);
        }
        let files = req["files"].as_array().unwrap();
        assert_eq!(files[0]["content"], "no final newline");
        assert!(files
            .iter()
            .any(|f| f["path"] == "drop" && f["content"].is_null()));
        assert!(files
            .iter()
            .any(|f| f["path"] == "new" && f["content"] == "new\n"));
        Err("Edit conflict: drop".into())
    })
    .unwrap_err();
    let path = std::path::Path::new(error.split_once("Edit kept at ").unwrap().1);
    assert!(path.exists());
    fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

/// A first edit can introduce the input directly without fetching a second copy.
#[test]
fn first_edit() {
    if !with_input("path:./nxf") {
        return;
    }
    let fx = fixture();
    let dir = &fx.checkout;
    let mut request = edit::read(dir, &json!({})).unwrap();
    let file = &mut request["files"][0];
    file["content"] = json!(file["content"].as_str().unwrap().replacen(
        '{',
        "{ inputs.nxf.url = \"path:./nxf\";",
        1
    ));
    request["files"]
        .as_array_mut()
        .unwrap()
        .push(json!({"path":"nxf/flake.nix","content":"{ outputs = _: {}; }"}));
    edit::apply(dir, &request).unwrap();
    assert!(
        nxf::platform::flake::root_inputs(&nxf::platform::flake::lock(dir).unwrap())
            .contains(&"nxf".to_owned())
    );
    assert!(git(dir, &["diff", "--cached", "--name-only"]).contains("flake.lock"));
}

fn managed() -> Fixture {
    let fx = fixture();
    let dir = &fx.checkout;
    fs::create_dir(dir.join("nxf")).unwrap();
    fs::write(dir.join("nxf/flake.nix"), "{ outputs = _: {}; }").unwrap();
    let file = dir.join("flake.nix");
    let original = fs::read_to_string(&file).unwrap();
    fs::write(
        file,
        original.replacen('{', "{ inputs.nxf.url = \"path:./nxf\";", 1),
    )
    .unwrap();
    fs::write(dir.join("machine.nix"), "original").unwrap();
    commit(dir, "machine");
    nxf::platform::flake::write_lock(dir).unwrap();
    commit(dir, "lock");
    edit::ensure_input(dir).unwrap();
    fx
}

/// Ignore untouched stale files, accept converged edits and stage only sources.
#[test]
fn merge() {
    if !with_input("path:./nxf") {
        return;
    }
    let fx = managed();
    let dir = &fx.checkout;
    let lock = fs::read(dir.join("flake.lock")).unwrap();
    let mut request = edit::read(dir, &json!({})).unwrap();
    let files = request["files"].as_array_mut().unwrap();
    assert!(!files.iter().any(|file| file["path"] == "flake.lock"));
    fs::write(dir.join("machine.nix"), "concurrent").unwrap();
    files.push(json!({"path":"mod/a.nix","content":"new"}));
    files.push(json!({"path":"secrets/token","content":"private"}));
    edit::apply(dir, &request).unwrap();
    assert_eq!(
        fs::read_to_string(dir.join("machine.nix")).unwrap(),
        "concurrent"
    );
    assert_eq!(fs::read(dir.join("flake.lock")).unwrap(), lock);
    assert_eq!(
        git(dir, &["diff", "--cached", "--name-only"]).trim(),
        "mod/a.nix"
    );
    let response = edit::read(dir, &json!({})).unwrap();
    assert!(!response.to_string().contains("private"));
    let mut explicit = edit::read(dir, &json!({"secrets":["secrets/token"]})).unwrap();
    assert!(explicit.to_string().contains("private"));
    let secret = explicit["files"]
        .as_array_mut()
        .unwrap()
        .last_mut()
        .unwrap();
    secret["content"] = json!(null);
    assert!(edit::apply(dir, &explicit).unwrap());
    assert!(!edit::apply(dir, &explicit).unwrap());
    assert!(!dir.join("secrets/token").exists());
}

/// A blind write conflicts even at identical content and force never overrides a SHA.
#[test]
fn conflicts() {
    if !with_input("path:./nxf") {
        return;
    }
    let fx = managed();
    let dir = &fx.checkout;
    fs::create_dir(dir.join("secrets")).unwrap();
    fs::write(dir.join("secrets/token"), "old").unwrap();
    let mut blind = json!({"files":[{"path":"other","content":"new"},{"path":"secrets/token","content":"old"}]});
    assert!(edit::apply(dir, &blind)
        .unwrap_err()
        .contains("secrets/token"));
    assert!(!dir.join("other").exists());
    let mut stale = edit::read(dir, &json!({"secrets":["secrets/token"]})).unwrap();
    blind["force"] = json!(true);
    blind["files"][1]["content"] = json!("fresh");
    edit::apply(dir, &blind).unwrap();
    stale["force"] = json!(true);
    stale["files"].as_array_mut().unwrap().last_mut().unwrap()["content"] = json!("stale");
    assert!(edit::apply(dir, &stale)
        .unwrap_err()
        .contains("secrets/token"));
    assert_eq!(
        fs::read_to_string(dir.join("secrets/token")).unwrap(),
        "fresh"
    );
}

/// Protected paths, traversal and links cannot reach the checkout's internals.
#[test]
fn paths() {
    let fx = fixture();
    let dir = &fx.checkout;
    std::os::unix::fs::symlink(&fx.dir, dir.join("secrets")).unwrap();
    for path in [
        "../bad",
        "/bad",
        ".git/config",
        "flake.lock",
        "a//b",
        "result",
        "secrets/bad",
    ] {
        assert!(edit::apply(
            dir,
            &json!({"files":[{"path":path,"content":"bad"}],"force":true})
        )
        .is_err());
    }
    assert!(!fx.dir.join("bad").exists());
    assert!(edit::read(dir, &json!({"secrets":["secrets/../flake.lock"]})).is_err());
}

/// Force cannot remove the mandatory input.
#[test]
fn required_input() {
    if !with_input("path:./nxf") {
        return;
    }
    let fx = managed();
    let mut request = edit::read(&fx.checkout, &json!({})).unwrap();
    request["force"] = json!(true);
    let file = &mut request["files"][0];
    file["content"] = json!(file["content"]
        .as_str()
        .unwrap()
        .replace("inputs.nxf.url = \"path:./nxf\";", ""));
    assert!(edit::apply(&fx.checkout, &request)
        .unwrap_err()
        .contains("nxf flake input"));
}
