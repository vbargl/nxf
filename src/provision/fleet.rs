//! Commands against the machines of a hosts file. nxf runs itself on each
//! machine over ssh and reports one row for each; it knows SSH destinations
//! and nothing more. The upgrade goes in waves: the first machine alone, then
//! a batch at a time.

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::platform::{env, process};
use crate::provision::hosts::{self, Host};
use crate::provision::ssh::{self, Link, Trust};
use crate::terminal::output::{self, Mark};
use crate::terminal::text::{last_line, plain};
use crate::updates::results::{self, Kind, Machine, Outcome, Refusal, State};
use crate::updates::tasks::UPDATE;

/// What a machine answered. No code means that ssh did not end within the limit.
struct Reply {
    host: Host,
    code: Option<i32>,
    limit: Duration,
    stdout: String,
    stderr: String,
}

impl Reply {
    /// Why the machine gave no usable answer, if it did not. A refusal that
    /// nxf printed as JSON is the cause, before the last line of text.
    fn error(&self) -> Option<String> {
        let said = || last_line(&plain(&self.stderr)).or_else(|| last_line(&plain(&self.stdout)));
        match self.code {
            Some(0) => None,
            // ssh itself exits with 255 when it cannot connect.
            Some(255) => Some(format!(
                "unreachable: {}",
                said().unwrap_or_else(|| "ssh failed".to_string())
            )),
            Some(code) => Some(
                Refusal::from_json(&self.stdout)
                    .map(|refusal| refusal.error)
                    .or_else(said)
                    .unwrap_or_else(|| format!("nxf exited with status {code}")),
            ),
            // The machine may have been reached: it did not finish, which is not unreachable.
            None => Some(match self.limit.as_secs() {
                1 => "timed out after 1 second".to_string(),
                seconds => format!("timed out after {seconds} seconds"),
            }),
        }
    }
}

fn ask(host: &Host, args: &[String], timeout: Duration) -> Reply {
    let remote = std::iter::once("nxf".to_string())
        .chain(args.iter().map(|arg| ssh::quoted(arg)))
        .collect::<Vec<_>>()
        .join(" ");
    let link = Link {
        host: host.clone(),
        trust: Trust::Keys,
    };
    let mut ssh = link.command(&remote);
    let reply = |code, stdout, stderr| Reply {
        host: host.clone(),
        code,
        limit: timeout,
        stdout,
        stderr,
    };
    match process::run_within(&mut ssh, Instant::now() + timeout, false) {
        // A signal ends ssh without a code of its own.
        Ok(done) => reply(
            done.status.map(|status| status.code().unwrap_or(255)),
            done.stdout,
            done.stderr,
        ),
        Err(err) => reply(Some(255), String::new(), err),
    }
}

/// Runs nxf with the arguments on every host at once; replies come back in
/// the order of the hosts.
fn run(hosts: &[Host], args: &[String]) -> Vec<Reply> {
    let timeout = env::seconds(env::SSH_TIMEOUT, 120);
    run_for(hosts, args, timeout)
}

fn run_for(hosts: &[Host], args: &[String], timeout: Duration) -> Vec<Reply> {
    std::thread::scope(|scope| {
        let asked: Vec<_> = hosts
            .iter()
            .map(|host| scope.spawn(move || ask(host, args, timeout)))
            .collect();
        asked
            .into_iter()
            .zip(hosts)
            .map(|(asked, host)| {
                asked.join().unwrap_or_else(|_| Reply {
                    host: host.clone(),
                    code: None,
                    limit: timeout,
                    stdout: String::new(),
                    stderr: String::new(),
                })
            })
            .collect()
    })
}

fn header(file: &Path, hosts: &[Host]) -> usize {
    output::context(&format!(
        "{} · {}",
        file.display(),
        output::machines(hosts.len())
    ));
    output::line("");
    output::widened(hosts.iter().map(|host| host.name.as_str()))
}

/// Runs one command on every machine of the hosts file and reports what each
/// said last. `done` names the outcome when all succeed, and `failed` the
/// failure of some.
pub fn each(file: &Path, args: &[&str], done: &str, failed: &str) -> Result<bool, String> {
    let hosts = &hosts::load(file)?;
    let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
    let replies = run(hosts, &args);
    let width = header(file, hosts);
    let mut failures = 0;
    for reply in &replies {
        let name = &reply.host.name;
        match reply.error() {
            Some(error) => {
                failures += 1;
                output::row(Mark::Failed, &format!("{name:<width$}{error}"));
            }
            None => {
                let said = last_line(&plain(&reply.stdout)).unwrap_or_default();
                output::row(Mark::Done, &format!("{name:<width$}{said}"));
            }
        }
    }
    let total = hosts.len();
    if failures > 0 {
        output::failure(&format!(
            "{failed} on {failures} of {}",
            output::machines(total)
        ));
    } else {
        output::success(&format!("{done} on {}", output::machines(total)));
    }
    Ok(failures == 0)
}

/// Holds automatic updates back on every machine.
pub fn hold(file: &Path, reason: &str, until: Option<u64>) -> Result<bool, String> {
    // The end is one point in time, whatever each machine's clock zone is.
    let until = until.map(|until| format!("@{until}"));
    let mut args = vec!["hold", "--reason", reason];
    if let Some(until) = &until {
        args.extend(["--until", until]);
    }
    each(file, &args, "Automatic updates are held", "Not held")
}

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

/// The release that writes the outcomes as nxf reads them.
const RELEASE: &str = concat!(
    env!("CARGO_PKG_VERSION_MAJOR"),
    ".",
    env!("CARGO_PKG_VERSION_MINOR")
);

/// What the upgrade did on one machine, from the outcomes its `--json` printed.
fn upgraded(reply: &Reply) -> Result<String, String> {
    if let (None, Some(error)) = (reply.code, reply.error()) {
        // Ending ssh here does not end the task there.
        return Err(format!("{error}; the upgrade may still run on the machine"));
    }
    let list = match reply.code {
        Some(255) | None => None,
        Some(_) => serde_json::from_str::<Value>(&reply.stdout).ok(),
    };
    if reply.code == Some(0) && list.as_ref().is_some_and(|v| v["confirmed"] == true) {
        return Ok("generation confirmed".to_string());
    }
    if reply.code == Some(0) && list.as_ref().is_some_and(|v| v["unchanged"] == true) {
        return Ok("already up to date".to_string());
    }
    let outcomes: Option<Vec<Outcome>> = list
        .as_ref()
        .and_then(|list| list.as_array()?.iter().map(Outcome::from_json).collect());
    let Some(outcomes) = outcomes else {
        // A list of another shape is what an older nxf prints; its state is unknown.
        if list.is_some_and(|list| list.is_array()) {
            return Err(format!(
                "unreadable answer: nxf on the machine is older than {RELEASE}; the upgrade may have run"
            ));
        }
        // Otherwise nxf refused before any task ran, and its refusal is the cause.
        return Err(reply
            .error()
            .unwrap_or_else(|| "unreadable answer".to_string()));
    };
    if let Some(failed) = outcomes.iter().find(|outcome| outcome.failed()) {
        // The details are the task's own failure, whose mark the row repeats.
        let details = failed.details.join(" | ");
        let detail = details.trim_start_matches(['✗', ' ']);
        return Err(if detail.is_empty() {
            format!("{} failed", failed.task)
        } else {
            format!("{} failed: {detail}", failed.task)
        });
    }
    if reply.code != Some(0) {
        return Err(reply
            .error()
            .unwrap_or_else(|| "the upgrade failed".to_string()));
    }
    let updated = outcomes
        .iter()
        .any(|outcome| outcome.task == UPDATE && outcome.kind == Kind::Done);
    Ok(if updated {
        "inputs updated, switched".to_string()
    } else {
        "no input changed, switched".to_string()
    })
}

/// Runs `nxf upgrade` on the machines in waves: the first machine alone, then
/// `batch` at a time. A failure lets its wave end and starts no other. With
/// `json` the machines and the outcome are printed as JSON on standard output, and the text on standard error.
pub fn upgrade(file: &Path, hosts: &[Host], inputs: &[String], batch: usize, json: bool) -> bool {
    if json {
        output::divert();
    }
    let mut args = vec![
        "--json".to_string(),
        "upgrade".to_string(),
        "--fleet".to_string(),
    ];
    args.extend(inputs.iter().cloned());
    let timeout = env::seconds(env::UPGRADE_TIMEOUT, 3 * 3600);
    let width = header(file, hosts);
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
            .map(|host| host.name.as_str())
            .collect();
        let pending = output::pending(&format!("Upgrading {}", names.join(", ")));
        let replies = run_for(&hosts[wave], &args, timeout);
        output::settle(pending);
        for reply in &replies {
            let name = &reply.host.name;
            match upgraded(reply) {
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
        .map(|host| host.name.as_str())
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
    failed.is_empty()
}
