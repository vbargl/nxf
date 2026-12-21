//! The unattended update the timer starts. It decides which task comes next,
//! checks the health of the system it switched to and returns to the one before
//! when that fails, and saves the results for `nxf status`.

use std::path::{Path, PathBuf};

use crate::client::status;
use crate::platform::{flake, process, state, time};
use crate::terminal::output;
use crate::updates::results::{Kind, Outcome, Saved};
use crate::updates::{hold, hooks, strategy};

const UPDATE: &str = "update";
const SWITCH: &str = "switch";

fn outcome(task: &str, kind: Kind, details: Vec<String>) -> Outcome {
    Outcome::new(task, Vec::new(), kind, details)
}

/// Runs what comes next and adds its results as they come, so that a run
/// that cannot go on keeps the results of what ran before.
fn decide(results: &mut Vec<Outcome>) -> Result<(), String> {
    let lock = state::run_lock()?;
    // The recovery timer can briefly hold the lock during an open trial.
    // The atomically published journal is safe to read for the skip reason.
    let pending = crate::machine::transaction::pending()?;
    if lock.is_none() || pending.is_some() {
        let reason = if pending.is_some_and(|p| p["phase"] == "trial") {
            "waiting for trial confirmation"
        } else {
            "another run is going on"
        };
        results.push(outcome(UPDATE, Kind::Skipped, vec![reason.into()]));
        return Ok(());
    }
    hold::forget_ended();
    if let Some(hold) = hold::active() {
        results.push(outcome(
            UPDATE,
            Kind::Skipped,
            vec![format!("held: {}", hold.describe())],
        ));
        return Ok(());
    }
    if let Some(reason) = hooks::refused() {
        results.push(outcome(UPDATE, Kind::Skipped, vec![reason]));
        return Ok(());
    }
    let dir = flake::checkout()?;
    let strategies = strategy::read(&dir, &flake::configuration(&dir)?)?;
    let inputs = flake::root_inputs(&flake::lock(&dir)?)
        .into_iter()
        .filter(|input| strategies.of(input) != strategy::Strategy::Off)
        .collect();
    let result = crate::machine::transaction::automatic_locked(Some(inputs))?;
    for failure in result["failures"].as_array().into_iter().flatten() {
        let input = failure["input"].as_str().ok_or("Missing failed input")?;
        if let Some(kind) = strategies.of(input).outcome() {
            results.push(Outcome::new(
                UPDATE,
                vec![input.to_owned()],
                kind,
                vec![failure["reason"]
                    .as_str()
                    .unwrap_or("Update failed")
                    .to_owned()],
            ));
        }
    }
    if let Some(reason) = result["skipped"].as_str() {
        results.push(outcome(UPDATE, Kind::Skipped, vec![reason.to_owned()]));
    } else {
        results.push(outcome(UPDATE, Kind::Done, vec![]));
        results.push(outcome(SWITCH, Kind::Done, vec![]));
        match result["health"].as_str() {
            Some("failed") => results.push(outcome(
                "health",
                Kind::Failed,
                serde_json::from_value(result["details"].clone()).map_err(|e| e.to_string())?,
            )),
            Some("done") => results.push(outcome("health", Kind::Done, vec![])),
            _ => {}
        }
    }
    Ok(())
}

fn save(dir: &Path, results: &[Outcome]) -> Result<PathBuf, String> {
    let report = Saved {
        time: time::now(),
        results: results.to_vec(),
    };
    let file = state::update_file(dir);
    process::write_atomic(&file, &format!("{:#}\n", report.to_json()))
        .map_err(|err| format!("cannot save {}: {err}", file.display()))?;
    Ok(file)
}

/// What failed after the run did, beneath the cause of the run; alone when
/// the run has none.
fn beneath(cause: Option<&str>, then: String) -> String {
    match cause {
        Some(cause) => format!("{cause}\n{then}"),
        None => then,
    }
}

/// Runs one update and returns whether every task succeeded.
pub fn run(state: &Path) -> Result<bool, String> {
    // A run that could not go on failed too: it is saved, and the hook runs.
    let mut results = Vec::new();
    let mut error = decide(&mut results).err();
    if let Some(error) = &error {
        let cause = process::cause_first(error);
        results.push(outcome(
            UPDATE,
            Kind::Failed,
            cause.lines().map(str::to_string).collect(),
        ));
    }
    let saved = save(state, &results).map_err(|unsaved| beneath(error.as_deref(), unsaved))?;
    // The hook reads the saved results; when it fails, that is a result too.
    if results
        .iter()
        .any(|result| result.failed() || result.reported())
    {
        if let Some(failed) = hooks::failure(&saved) {
            if let Some(error) = &mut error {
                error.push_str(&format!("\nThe failure hook failed too: {failed}"));
            }
            results.push(outcome("hook", Kind::Failed, vec![failed]));
            save(state, &results).map_err(|unsaved| beneath(error.as_deref(), unsaved))?;
        }
    }
    if let Some(error) = error {
        return Err(error);
    }
    let rows = status::result_rows(&results);
    if rows.is_empty() {
        output::note("Nothing changed.");
    }
    status::print_rows(&rows);
    Ok(!results.iter().any(Outcome::failed))
}
