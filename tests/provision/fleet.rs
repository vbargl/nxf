/// The first machine is a wave of its own; the others follow in waves of the batch.
#[allow(clippy::single_range_in_vec_init)]
#[test]
fn waves() {
    use nxf::provision::fleet::waves;
    assert_eq!(waves(0, 2), Vec::<std::ops::Range<usize>>::new());
    assert_eq!(waves(1, 2), [0..1]);
    assert_eq!(waves(4, 1), [0..1, 1..2, 2..3, 3..4]);
    assert_eq!(waves(6, 2), [0..1, 1..3, 3..5, 5..6]);
    assert_eq!(waves(3, 10), [0..1, 1..3]);
}

#[test]
fn failed_canary_stops_following_contexts() {
    let fx = crate::common::fixture();
    let config = fx.dir.join("contexts.toml");
    let mut text = String::new();
    for name in ["b", "a", "c"] {
        text += &format!("[contexts.{name}]\nendpoint='https://localhost:7443'\nca='missing'\ncert='missing'\nkey='missing'\n");
    }
    std::fs::write(&config, text).unwrap();
    let result = fx.run(&[
        "rollout",
        "--config",
        config.to_str().unwrap(),
        "--upgrade",
        "--json",
    ]);
    assert_ne!(result.code, 0);
    let value: serde_json::Value = serde_json::from_str(&result.stdout).unwrap();
    assert_eq!(value["machines"][0]["state"], "failed", "{value}");
    assert_eq!(value["machines"][1]["state"], "not started", "{value}");
}

/// Only the requested input changes, using the contexts file without an SSH host list.
#[test]
fn upgrade_selected_pin_over_mtls() {
    let fx = crate::common::machine().with("NXF_SSH", "/nonexistent");
    let _server = crate::common::api::start(&fx);
    let config = std::path::Path::new(&fx.env["XDG_CONFIG_HOME"]).join("nxf/contexts.toml");
    let before = (fx.locked("a"), fx.locked("b"));
    fx.bump(&["a", "b"]);
    let result = fx.run(&[
        "rollout",
        "--config",
        config.to_str().unwrap(),
        "--upgrade",
        "a",
        "--json",
    ]);
    let response: serde_json::Value = serde_json::from_str(&result.ok().stdout).unwrap();
    assert_eq!(response["machines"][0]["state"], "upgraded");
    assert_ne!(before.0, fx.locked("a"));
    assert_eq!(before.1, fx.locked("b"));
    assert_eq!(fx.nh_actions(), ["build", "test", "boot"]);
}
