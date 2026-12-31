use crate::common;
use serde_json::{json, Value};

use crate::common::api::{issue, listen};
#[test]
fn roles() {
    let fx = common::machine().with("XDG_CONFIG_HOME", "/nonexistent");
    let dir = &fx.dir;
    issue(dir, "ca", "/CN=trusted", None);
    issue(dir, "other", "/CN=untrusted", None);
    issue(dir, "server", "/CN=localhost", Some("ca"));
    issue(dir, "admin", "/CN=A/OU=admin", Some("ca"));
    issue(dir, "reader", "/CN=R/OU=reader", Some("ca"));
    issue(dir, "ambiguous", "/CN=B/OU=reader/OU=admin", Some("ca"));
    issue(dir, "unknown", "/CN=C/OU=operator", Some("ca"));
    issue(dir, "stranger", "/CN=S/OU=admin", Some("other"));
    let (_server, endpoint) = listen(&fx);
    let call = |name: &str, request: Value| {
        nxf::transport::rpc::call(
            &endpoint,
            &dir.join("ca.pem"),
            &dir.join(format!("{name}.pem")),
            &dir.join(format!("{name}.key")),
            &request,
        )
    };
    let config = dir.join("nxf");
    std::fs::create_dir_all(&config).unwrap();
    let contexts = ["admin", "reader"]
        .map(|role| {
            format!(
                r#"[contexts.{role}]
endpoint = "{endpoint}"
ca = "../ca.pem"
cert = "../{role}.pem"
key = "../{role}.key"
"#
            )
        })
        .join("");
    let file = config.join("contexts.toml");
    std::fs::write(&file, &contexts).unwrap();
    let query = |args: &[&str]| {
        fx.command(args)
            .env("XDG_CONFIG_HOME", dir)
            .output()
            .unwrap()
    };
    assert!(query(&["config", "use", "reader"]).status.success());
    for command in [
        "read",
        "edit",
        "upgrade",
        "rollback",
        "release",
        "doctor",
        "auto-update",
    ] {
        let denied = query(&[command]);
        assert!(!denied.status.success(), "{denied:?}");
        assert!(
            String::from_utf8_lossy(&denied.stderr).contains("Certificate role"),
            "{denied:?}"
        );
    }
    let selected = query(&["status"]);
    assert!(selected.status.success(), "{selected:?}");
    assert!(String::from_utf8_lossy(&selected.stdout).contains("reader"));
    assert!(query(&["read", "--context", "admin"]).status.success());
    let archive = query(&["read", "--txtar", "--context", "admin"]);
    assert!(archive.status.success(), "{archive:?}");
    assert!(String::from_utf8_lossy(&archive.stdout).contains("-- flake.nix#"));
    let archive_path = dir.join("flake.txtar");
    std::fs::write(&archive_path, archive.stdout).unwrap();
    let args = ["apply", "-f", archive_path.to_str().unwrap(), "--json"];
    let denied = query(&args);
    assert!(!denied.status.success());
    assert!(String::from_utf8_lossy(&denied.stdout).contains("Certificate role"));
    let applied = query(&[&args[..], &["--context", "admin"]].concat());
    assert!(applied.status.success(), "{applied:?}");
    let result: serde_json::Value = serde_json::from_slice(&applied.stdout).unwrap();
    assert!(
        result["unchanged"] == true || result["changed"] == false,
        "{result}"
    );
    assert!(!query(&["config", "use", "--local"]).status.success());
    let nodes = query(&["status", "--all"]);
    assert!(nodes.status.success(), "{:?}", nodes);
    assert_eq!(
        String::from_utf8_lossy(&nodes.stdout)
            .matches("NODE")
            .count(),
        1
    );
    let missing = query(&["status", "--context", "admin", "--inputs", "b,absent"]);
    assert!(missing.status.success(), "{missing:?}");
    assert!(String::from_utf8_lossy(&missing.stdout)
        .trim_end()
        .ends_with("   -"));
    let all = query(&["status", "--all", "--inputs", "b,a"]);
    assert!(!all.status.success(), "{:?}", all);
    let text = String::from_utf8(all.stdout).unwrap();
    let matrix = text.split("\n\n").nth(1).unwrap();
    assert!(matrix.starts_with("NODE     B              A"), "{text}");
    assert!(
        matrix.contains(&format!("admin    {}", fx.short("b"))),
        "{text}"
    );
    assert!(
        text.contains("Certificate role does not allow this operation"),
        "{text}"
    );
    assert!(text.contains("reader   error"), "{text}");
    assert!(matrix.contains("reader   ?"), "{text}");
    std::fs::write(&file,format!("{contexts}[contexts.offline]\nendpoint='{endpoint}'\nca='missing'\ncert='missing'\nkey='missing'")).unwrap();
    let one = query(&["status", "--context", "admin", "--inputs"]);
    assert!(one.status.success(), "{:?}", one);
    assert!(!String::from_utf8_lossy(&one.stdout).contains("offline"));
    let partial = query(&["status", "--all", "--json"]);
    assert!(!partial.status.success());
    let data: Value = serde_json::from_slice(&partial.stdout).unwrap();
    assert!(data["offline"]["error"].is_string());
    assert_eq!(data["admin"]["confirmed"], fx.head());
    let status = query(&["status", "--json", "--context", "reader"]);
    assert!(
        status.status.success(),
        "{}",
        String::from_utf8_lossy(&status.stderr)
    );
    let report: Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(report["confirmed"], fx.head());
    assert_eq!(report["rebootRequired"], false);
    let plain = query(&["status", "--context", "reader"]);
    assert!(plain.status.success());
    let text = String::from_utf8(plain.stdout).unwrap();
    assert!(text.starts_with("NODE"));
    assert!(text.contains("reader"));
    assert!(text.contains(&fx.head()[..7]));
    assert!(text.lines().nth(1).unwrap().ends_with("no"));
    assert!(report.get("files").is_none());
    // Both actions must target the remote machine, including a config path with spaces.
    let journal = fx.updater.join("transaction.json");
    std::fs::create_dir_all(&fx.updater).unwrap();
    std::fs::write(
        &journal,
        json!({
            "phase":"trial", "deadline":nxf::platform::time::now()+60, "revision":"abcdef012345",
            "previous":{"revision":fx.head()}
        })
        .to_string(),
    )
    .unwrap();
    let custom = config.join("two roots.toml");
    std::fs::copy(&file, &custom).unwrap();
    let trial = query(&[
        "status",
        "--context",
        "admin",
        "--config",
        custom.to_str().unwrap(),
    ]);
    std::fs::remove_file(journal).unwrap();
    assert!(trial.status.success());
    let text = String::from_utf8(trial.stdout).unwrap();
    for action in ["upgrade", "rollback"] {
        assert!(
            text.contains(&format!(
                "nxf {action} --context admin --config '{}'",
                custom.display()
            )),
            "{text}"
        );
    }
    for name in ["ambiguous", "unknown", "stranger"] {
        assert!(call(name, json!({"op":"status"})).is_err(), "{name}");
    }
    let read = json!({"op":"read","secrets":[]});
    for request in [
        read.clone(),
        json!({"op":"edit","files":[],"force":true}),
        json!({"op":"upgrade","inputs":[],"timeout":null}),
        json!({"op":"rollback"}),
    ] {
        let error = call("reader", request).unwrap_err();
        assert!(error.contains("Certificate role"), "{error}");
    }
    let files = call("admin", read).unwrap();
    assert!(files["files"]
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f["path"] == "flake.nix"));
    assert!(call("admin", json!({"op":"serve"})).is_err());
    assert!(fx.nh_calls().is_empty());
    std::fs::write(&archive_path, "-- notes.txt --\nManaged through apply\n").unwrap();
    let applied = query(&[&args[..], &["--context", "admin"]].concat());
    assert!(applied.status.success(), "{applied:?}");
    assert_eq!(
        std::fs::read_to_string(fx.checkout.join("notes.txt")).unwrap(),
        "Managed through apply\n"
    );
    assert!(!fx.nh_calls().is_empty());
}
