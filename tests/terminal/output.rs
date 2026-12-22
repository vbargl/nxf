//! Tests for src/terminal/output.rs: live progress and terminal compatibility, through
//! the mock nh. Style tests are in tests/environment.rs.

use std::process::Command;

use crate::common::assert_contains;
use nxf::terminal::output::{self, Tail};

/// Streaming diagnostics must never turn a failing subprocess into success.
#[test]
fn stream_failure() {
    let mut failing = Command::new("sh");
    failing.args(["-c", "echo diagnostic >&2; exit 3"]);
    assert_eq!(
        output::stream(&mut failing, true, &[]).unwrap_err(),
        "sh exited with status 3.\ndiagnostic"
    );
    let mut missing = Command::new("/nonexistent/tool");
    assert_contains(
        &output::stream(&mut missing, true, &[]).unwrap_err(),
        "cannot run /nonexistent/tool",
    );
}

/// Only the last eight diagnostic lines of a failing tool are kept.
#[test]
fn stream_failure_tail() {
    let mut failing = Command::new("sh");
    failing.args(["-c", "seq 1 20; exit 1"]);
    let error = output::stream(&mut failing, true, &[]).unwrap_err();
    assert_eq!(
        error,
        format!(
            "sh exited with status 1.\n{}",
            (13..=20)
                .map(|n| n.to_string())
                .collect::<Vec<_>>()
                .join("\n")
        )
    );
}

/// A failing tool's tail holds the last eight lines it said, however many it
/// said, so that the memory it takes does not grow with the output.
#[test]
fn tail_bound() {
    let mut tail = Tail::default();
    for number in 1..=10_000 {
        tail.push(&format!("line {number}"), None);
    }
    assert_eq!(
        tail.text(),
        (9_993..=10_000)
            .map(|number| format!("line {number}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// The tail keeps the last eight lines that are not blank, however the tool
/// broke its lines: with carriage returns, escape sequences or JSON events.
#[test]
fn tail_lines() {
    let mut tail = Tail::default();
    for number in 1..=4 {
        tail.push(&format!("old {number}"), None);
    }
    tail.push("\u{1b}[31mred\u{1b}[0m", None);
    tail.push("", None);
    tail.push("   ", None);
    let log = r#"@nix {"action":"result","type":101,"id":1,"fields":["first\rsecond\n\nthird"]}"#;
    tail.push(log, nxf::terminal::progress::event(log).as_ref());
    let progress = r#"@nix {"action":"start","type":105,"id":1}"#;
    tail.push(progress, nxf::terminal::progress::event(progress).as_ref());
    tail.push("last", None);
    assert_eq!(
        tail.text(),
        "old 2\nold 3\nold 4\nred\nfirst\nsecond\nthird\nlast"
    );
}

/// An event of the tool that is longer than a piece is dropped from the tail,
/// whole: no fragment of its JSON is shown beside the lines around it.
#[test]
fn long_event() {
    let mut tool = Command::new("sh");
    tool.args([
        "-c",
        "echo before >&2; printf '@nix {\"action\":\"msg\",\"level\":0,\"msg\":\"%s\"}\\n' \"$(head -c 200000 /dev/zero | tr '\\0' x)\" >&2; echo after >&2; exit 1",
    ]);
    let error = output::stream(&mut tool, true, &[]).unwrap_err();
    assert_eq!(error, "sh exited with status 1.\nbefore\nafter");
}

/// A label column is as wide as the labels, and two more than the longest
/// name when that is wider.
#[test]
fn widened() {
    assert_eq!(output::widened([]), output::LABEL);
    assert_eq!(output::widened(["a", "node-1"]), output::LABEL);
    assert_eq!(output::widened(["a", "a-name-of-ten"]), 15);
    // Characters, not bytes.
    assert_eq!(output::widened(["ééééééééééé"]), 13);
}

/// A revision is shown by its first twelve characters, and a shorter one whole.
#[test]
fn revision() {
    assert_eq!(output::REVISION, 12);
    assert_eq!(output::revision("0123456789abcdef0123"), "0123456789ab");
    assert_eq!(output::revision("0123456789ab"), "0123456789ab");
    assert_eq!(output::revision("unknown"), "unknown");
    assert_eq!(output::revision("ééééééééééééé"), "éééééééééééé");
}

/// Machines are counted in the singular for one.
#[test]
fn machines() {
    assert_eq!(output::machines(0), "0 machines");
    assert_eq!(output::machines(1), "1 machine");
    assert_eq!(output::machines(3), "3 machines");
}

/// A fact with no value ends with its label, not with the padding after it.
#[test]
fn fact_without_value() {
    output::capture();
    output::fact_in(12, "name", "");
    output::fact("Flake", "value");
    let printed = output::release();
    assert_eq!(printed.stdout, "  name\n  Flake     value\n");
}

/// The descriptor whose width bounds the rows is standard output, or standard
/// error when the text of the run is diverted there. This pins the choice,
/// not the width that a terminal reports.
#[test]
fn rows_width() {
    assert_eq!(output::rows_descriptor(false), 1);
    assert_eq!(output::rows_descriptor(true), 2);
}
