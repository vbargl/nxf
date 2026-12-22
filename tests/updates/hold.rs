//! Tests for src/updates/hold.rs: holding automatic updates back, end to end.

use crate::common;
use crate::common::saved;
use nxf::updates::hold;
use serde_json::Value;

/// Durations are a number with a unit.
#[test]
fn durations() {
    assert_eq!(hold::duration("90m"), Ok(5400));
    assert_eq!(hold::duration("12h"), Ok(43200));
    assert_eq!(hold::duration("3d"), Ok(259200));
    assert_eq!(hold::duration("2w"), Ok(1209600));
    for invalid in ["", "3", "d", "0d", "-1d", "3x", "1.5h"] {
        assert!(hold::duration(invalid).is_err(), "{invalid}");
    }
}

/// The end of a hold is a time, or a duration from now, and lies in the future.
#[test]
fn end() {
    let text = |text: &str| Some(text.to_string());
    assert_eq!(hold::end(None, None), Ok(None));
    let end = hold::end(None, text("3d")).unwrap().unwrap();
    assert!(
        end > nxf::platform::time::now() + 259_000 && end <= nxf::platform::time::now() + 259_200
    );
    assert_eq!(
        hold::end(text("2999-01-31 18:00 UTC"), None),
        Ok(Some(32_474_800_800))
    );
    // A time wins over a duration; the options exclude each other for the command.
    assert_eq!(
        hold::end(text("2999-01-31 00:00 UTC"), text("1m")),
        Ok(Some(32_474_736_000))
    );
    let past = Err("The hold would end in the past.".to_string());
    assert_eq!(hold::end(text("2001-01-31"), None), past);
    assert!(hold::end(text("not a time"), None)
        .unwrap_err()
        .starts_with("Invalid time"));
    assert!(hold::end(None, text("3x"))
        .unwrap_err()
        .starts_with("Invalid duration"));
}

#[test]
fn hold_and_release() {
    let fx = common::machine();
    let _api = common::api::start(&fx);
    fx.run(&["hold", "--reason", "frozen"]).ok();
    fx.run(&["auto-update"]).ok();
    assert_eq!(saved(&fx)["results"][0]["outcome"], "skipped");
    let status = fx.run(&["status", "--json"]);
    let value: Value = serde_json::from_str(&status.ok().stdout).unwrap();
    assert_eq!(value["hold"]["reason"], "frozen");
    fx.run(&["release"]).ok();
    let status = fx.run(&["status", "--json"]);
    let value: Value = serde_json::from_str(&status.ok().stdout).unwrap();
    assert!(value["hold"].is_null());
}
