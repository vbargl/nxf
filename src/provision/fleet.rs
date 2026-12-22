//! Upgrade named mTLS contexts in bounded waves.
use crate::terminal::output::{self, Mark};
use crate::updates::results::{self, Machine, State};
use serde_json::json;
use std::path::Path;

/// The waves of an upgrade, as ranges of the hosts: the first machine alone,
/// then `batch` machines at a time.
pub fn waves(count: usize, batch: usize) -> Vec<std::ops::Range<usize>> {
    let batch = batch.max(1);
    let mut waves = Vec::new();
    if count > 0 {
        waves.push(0..1);
    }
    let mut start = 1;
    while start < count {
        let end = (start + batch).min(count);
        waves.push(start..end);
        start = end;
    }
    waves
}

pub fn upgrade(file: &Path, inputs: &[String], batch: usize, json: bool) -> Result<bool, String> {
    let hosts = crate::client::contexts::load(Some(file), None)?;
    if json {
        output::divert();
    }
    let width = hosts
        .iter()
        .map(|(name, _)| name.len())
        .max()
        .unwrap_or_default()
        + 2;
    let mut failed = Vec::new();
    let mut machines = Vec::new();
    let mut reached = hosts.len();
    for wave in waves(hosts.len(), batch) {
        if !failed.is_empty() {
            reached = wave.start;
            break;
        }
        let names: Vec<&str> = hosts[wave.clone()]
            .iter()
            .map(|(name, _)| name.as_str())
            .collect();
        let pending = output::pending(&format!("Upgrading {}", names.join(", ")));
        let replies = std::thread::scope(|scope| {
            let workers = hosts[wave]
                .iter()
                .map(|(name, target)| {
                    (
                        name,
                        scope.spawn(move || {
                            let reply =
                                target.call(&json!({"op":"fleet-upgrade","inputs":inputs}))?;
                            if reply["confirmed"] == true {
                                Ok("generation confirmed")
                            } else if reply["unchanged"] == true {
                                Ok("already up to date")
                            } else {
                                Err("Missing upgrade confirmation".to_string())
                            }
                        }),
                    )
                })
                .collect::<Vec<_>>();
            workers
                .into_iter()
                .map(|(name, w)| {
                    (
                        name,
                        w.join()
                            .unwrap_or_else(|_| Err("Upgrade worker stopped".into())),
                    )
                })
                .collect::<Vec<_>>()
        });
        output::settle(pending);
        for (name, reply) in replies {
            match reply {
                Ok(said) => {
                    output::row(Mark::Done, &format!("{name:<width$}{said}"));
                    machines.push(Machine::new(name, State::Upgraded));
                }
                Err(error) => {
                    failed.push(name.clone());
                    output::row(Mark::Failed, &format!("{name:<width$}{error}"));
                    machines.push(Machine {
                        error: Some(error),
                        ..Machine::new(name, State::Failed)
                    });
                }
            }
        }
    }
    let untouched: Vec<&str> = hosts[reached..]
        .iter()
        .map(|(name, _)| name.as_str())
        .collect();
    for name in &untouched {
        output::row(
            Mark::Quiet,
            &format!("{name:<width$}{}", output::dim("not started")),
        );
        machines.push(Machine::new(name, State::NotStarted));
    }
    let total = hosts.len();
    if failed.is_empty() {
        output::success(&format!("{} upgraded", output::machines(total)));
    } else {
        output::failure(&format!(
            "Upgrade failed on {} of {}",
            failed.len(),
            output::machines(total)
        ));
        if !untouched.is_empty() {
            output::effect_err(&format!(
                "Not started: {}. Run the rollout again once the failure is fixed.",
                untouched.join(", ")
            ));
        }
    }
    if json {
        output::data(&results::machines_json(failed.is_empty(), &machines));
    }
    Ok(failed.is_empty())
}
