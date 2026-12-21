mod common;
use common::{assert_contains, fixture};

/// Adding a context leaves the local machine selected. Removal preserves the keys.
#[test]
fn lifecycle() {
    let fx = fixture();
    let home = fx.dir.join("operator");
    let keys = home.join(".local/share/nxf/operators/laptop");
    std::fs::create_dir_all(&keys).unwrap();
    for file in ["ca.pem", "admin.pem", "admin-key.pem"] {
        std::fs::write(keys.join(file), "test material").unwrap();
    }
    let fx = fx
        .with("HOME", &home)
        .with("XDG_CONFIG_HOME", home.join(".config"));
    let file = home.join(".config/nxf/contexts.toml");
    let add = [
        "config",
        "add",
        "laptop",
        "--endpoint",
        "https://localhost:7443",
    ];
    fx.run(&["config"]).ok();
    assert!(!file.exists());
    let other = home.join("test.toml");
    let path = other.to_str().unwrap();
    fx.run(&[&add[..], &["--config", path]].concat()).ok();
    assert!(other.exists() && !file.exists());
    assert_ne!(fx.run(&["status", "--config", path]).code, 0);
    fx.run(&["config", "--config", path, "use", "laptop"]).ok();
    assert_contains(
        &fx.run(&["config", "--config", path]).stdout,
        "*         laptop",
    );
    assert!(!file.exists());
    let added = fx.run(&add);
    added.ok();
    assert_contains(&added.stdout, "laptop   https://localhost:7443");
    assert!(!added.stdout.contains('*'));
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(!text.contains("test material"));
    for args in [
        &add[..],
        &["config", "use", "unknown"],
        &["config", "add", "bad", "--endpoint", "http://localhost"],
        &["config", "add", "../bad", "--endpoint", "https://localhost"],
        &["config", "remove", "unknown"],
    ] {
        assert_ne!(fx.run(args).code, 0);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
    }
    fx.run(&["config", "use", "laptop"]).ok();
    assert_contains(&fx.run(&["config"]).stdout, "*         laptop");
    assert_ne!(fx.run(&["config", "remove", "laptop"]).code, 0);
    fx.run(&["config", "use", "--local"]).ok();
    fx.run(&["config", "remove", "laptop"]).ok();
    assert!(keys.join("admin-key.pem").is_file());
    assert!(!fx.run(&["config"]).stdout.contains("laptop"));
}

/// An invalid configuration cannot silently redirect an operation to this machine.
#[test]
fn invalid_selection() {
    let fx = fixture();
    let dir = fx.dir.join("config");
    std::fs::create_dir_all(dir.join("nxf")).unwrap();
    let fx = fx.with("XDG_CONFIG_HOME", &dir);
    std::fs::write(dir.join("nxf/contexts.toml"), "current='gone'").unwrap();
    for command in ["status", "edit", "upgrade", "rollback"] {
        let result = fx.run(&[command]);
        assert_ne!(result.code, 0);
        assert_contains(&result.stderr, "Unknown context: gone");
    }
    fx.run(&["status", "--local"]).ok();
}
