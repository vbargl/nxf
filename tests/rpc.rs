mod common;

use common::fixture;
use serde_json::{json, Value};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn issue(dir: &Path, name: &str, subject: &str, issuer: Option<&str>) {
    let mut command = Command::new("openssl");
    command.current_dir(dir).args([
        "req",
        "-x509",
        "-newkey",
        "ed25519",
        "-noenc",
        "-days",
        "1",
        "-subj",
        subject,
        "-keyout",
        &format!("{name}.key"),
        "-out",
        &format!("{name}.pem"),
    ]);
    if let Some(ca) = issuer {
        command.args(["-CA", &format!("{ca}.pem"), "-CAkey", &format!("{ca}.key")]);
        command.args(["-addext", "basicConstraints=critical,CA:FALSE"]);
        if name == "server" {
            command.args([
                "-addext",
                "subjectAltName=DNS:localhost",
                "-addext",
                "extendedKeyUsage=serverAuth",
            ]);
        } else {
            command.args(["-addext", "extendedKeyUsage=clientAuth"]);
        }
    } else {
        command.args(["-addext", "basicConstraints=critical,CA:TRUE"]);
    }
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Only a trusted, single-role certificate grants access, checked per RPC.
#[test]
fn roles() {
    let system = &common::fake_systems().one;
    let fx = fixture()
        .with("NXF_SYSTEM", system)
        .with("XDG_CONFIG_HOME", "/nonexistent");
    fx.record_build(system);
    let dir = &fx.dir;
    issue(dir, "ca", "/CN=trusted", None);
    issue(dir, "other", "/CN=untrusted", None);
    issue(dir, "server", "/CN=localhost", Some("ca"));
    issue(dir, "admin", "/CN=A/OU=admin", Some("ca"));
    issue(dir, "reader", "/CN=R/OU=reader", Some("ca"));
    issue(dir, "ambiguous", "/CN=B/OU=reader/OU=admin", Some("ca"));
    issue(dir, "unknown", "/CN=C/OU=operator", Some("ca"));
    issue(dir, "stranger", "/CN=S/OU=admin", Some("other"));
    let address = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let mut server = Server(
        fx.command(&[
            "api",
            "--listen",
            &address.to_string(),
            "--ca",
            "ca.pem",
            "--cert",
            "server.pem",
            "--key",
            "server.key",
        ])
        .current_dir(dir)
        .spawn()
        .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while TcpStream::connect(address).is_err() {
        assert!(
            server.0.try_wait().unwrap().is_none(),
            "API exited before listening"
        );
        assert!(Instant::now() < deadline, "API startup timed out");
        std::thread::sleep(Duration::from_millis(20));
    }
    let endpoint = format!("https://localhost:{}", address.port());
    let call = |name: &str, request: Value| {
        nxf::rpc::call(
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
    for command in ["read", "edit", "upgrade", "rollback"] {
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
    assert!(query(&["config", "use", "--local"]).status.success());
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
    let status = fx
        .command(&[
            "status",
            "--json",
            "--endpoint",
            &endpoint,
            "--ca",
            "ca.pem",
            "--cert",
            "reader.pem",
            "--key",
            "reader.key",
        ])
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        status.status.success(),
        "{}",
        String::from_utf8_lossy(&status.stderr)
    );
    let report: Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(report["confirmed"], fx.head());
    assert_eq!(report["rebootRequired"], false);
    let plain = fx
        .command(&[
            "status",
            "--endpoint",
            &endpoint,
            "--ca",
            "ca.pem",
            "--cert",
            "reader.pem",
            "--key",
            "reader.key",
        ])
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(plain.status.success());
    let text = String::from_utf8(plain.stdout).unwrap();
    assert!(text.starts_with("NODE"));
    assert!(text.contains(endpoint.trim_start_matches("https://")));
    assert!(text.contains(&fx.head()[..7]));
    assert!(text.lines().nth(1).unwrap().ends_with("no"));
    assert!(report.get("files").is_none());
    // Both actions must target the remote machine, including credentials with spaces.
    let journal = fx.updater.join("transaction.json");
    std::fs::create_dir_all(&fx.updater).unwrap();
    std::fs::write(
        &journal,
        json!({
            "phase":"trial", "deadline":nxf::time::now()+60, "revision":"abcdef012345",
            "previous":{"revision":fx.head()}
        })
        .to_string(),
    )
    .unwrap();
    std::fs::copy(dir.join("ca.pem"), dir.join("two roots.pem")).unwrap();
    let trial = fx
        .command(&[
            "status",
            "--endpoint",
            &endpoint,
            "--ca",
            "two roots.pem",
            "--cert",
            "admin.pem",
            "--key",
            "admin.key",
        ])
        .current_dir(dir)
        .output()
        .unwrap();
    std::fs::remove_file(journal).unwrap();
    assert!(trial.status.success());
    let text = String::from_utf8(trial.stdout).unwrap();
    for action in ["upgrade", "rollback"] {
        assert!(text.contains(&format!("nxf {action} --endpoint {endpoint} --ca 'two roots.pem' --cert admin.pem --key admin.key")), "{text}");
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
}
