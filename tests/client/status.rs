use crate::common;
use serde_json::{json, Value};

#[test]
fn machine_status() {
    let fx = common::machine();
    let _api = common::api::start(&fx);
    let result = fx.run(&["status", "--json"]);
    let status: Value = serde_json::from_str(&result.ok().stdout).unwrap();
    assert_eq!(status["confirmed"], fx.head());
    assert_eq!(status["running"], fx.head());
    assert!(status["pending"].is_null());
    assert!(status.get("runningInputs").is_none());
    fx.save_update(json!({"time":10,"results":[{"task":"update","inputs":[],"outcome":"failed","details":["private detail"]}]}));
    let result = fx.run(&["status", "--json"]);
    let status: Value = serde_json::from_str(&result.ok().stdout).unwrap();
    assert_eq!(status["lastUpdate"], json!(["failed"]));
    assert!(!result.stdout.contains("private detail"));
}

#[test]
fn selected_inputs() {
    let fx = common::machine();
    let _api = common::api::start(&fx);
    let report = fx.run(&["status", "--inputs", "a,b"]);
    common::assert_contains(&report.ok().stdout, &fx.short("a"));
    common::assert_contains(&report.stdout, &fx.short("b"));
    assert_ne!(fx.run(&["status", "--inputs", "b,b"]).code, 0);
}
