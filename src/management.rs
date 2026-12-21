//! One machine operation per worker, with the editor always on the client.
use crate::{edit, forward, git, hold, output, process, rpc, state, status, transaction};
use serde_json::{json, Value};
use std::{io::Read, path::PathBuf, process::Command};

#[derive(clap::Args, Default)]
#[group(multiple = true)]
pub struct Target {
    /// Direct HTTPS address of a managed PC.
    #[arg(long, requires_all=["ca","cert","key"])]
    pub endpoint: Option<String>,
    #[arg(long, requires = "endpoint")]
    ca: Option<PathBuf>,
    #[arg(long, requires = "endpoint")]
    cert: Option<PathBuf>,
    #[arg(long, requires = "endpoint")]
    key: Option<PathBuf>,
}

impl Target {
    fn call(&self, request: &Value) -> Result<Value, String> {
        if let (Some(endpoint), Some(ca), Some(cert), Some(key)) =
            (&self.endpoint, &self.ca, &self.cert, &self.key)
        {
            return rpc::call(endpoint, ca, cert, key, request);
        }
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let response = process::feed(
            Command::new(exe).arg("machine-request"),
            &request.to_string(),
        )?;
        if !response.status.success() {
            return Err(String::from_utf8_lossy(&response.stderr).trim().to_string());
        }
        serde_json::from_slice(&response.stdout)
            .map_err(|e| format!("Invalid machine response: {e}"))
    }

    pub fn run(&self, request: Value, json: bool) -> Result<bool, String> {
        show(self.call(&request)?, json)
    }

    pub fn edit(&self, secrets: Vec<String>, force: bool, json: bool) -> Result<bool, String> {
        show(edit::interactive(secrets, force, |r| self.call(r))?, json)
    }
}

fn show(value: Value, json: bool) -> Result<bool, String> {
    if !json && value["message"].is_string() {
        output::line(value["message"].as_str().unwrap_or_default());
        if let Some(deadline) = value["deadline"].as_u64() {
            output::fact("Deadline", &crate::time::shown(deadline));
            output::fact("Candidate", value["revision"].as_str().unwrap_or_default());
            output::fact(
                "Confirmed",
                value["previous"]["revision"].as_str().unwrap_or_default(),
            );
        }
    } else {
        output::data(&serde_json::to_string_pretty(&value).map_err(|e| e.to_string())?);
    }
    Ok(true)
}

#[derive(clap::Parser)]
#[command(name = "nxf upgrade", bin_name = "nxf upgrade")]
pub struct Upgrade {
    #[command(flatten)]
    target: Target,
    /// Activate a trial and return to the last confirmed system unless confirmed.
    #[arg(long = "try")]
    trial: bool,
    /// Confirmation window, e.g. 30s or 5m (default 1m).
    #[arg(long, requires = "trial")]
    timeout: Option<String>,
    #[arg(long)]
    pub json: bool,
    inputs: Vec<String>,
}

impl Upgrade {
    pub fn run(self) -> Result<bool, String> {
        let timeout = if self.trial {
            let raw = self.timeout.as_deref().unwrap_or("1m");
            let seconds = match raw.strip_suffix('s') {
                Some(n) => n.parse::<u64>().map_err(|_| "Invalid timeout")?,
                None => hold::duration(raw)?,
            };
            if seconds == 0 || seconds.checked_add(crate::time::now()).is_none() {
                return Err("Invalid timeout".into());
            }
            Some(seconds)
        } else {
            None
        };
        self.target.run(
            json!({"op":"upgrade","timeout":timeout,"inputs":self.inputs}),
            self.json,
        )
    }
}

pub fn use_upgrade() -> bool {
    let args: Vec<_> = std::env::args().skip(2).collect();
    !args.iter().any(|a| a == "--dry-run")
        && (forward::socket().is_some()
            || args.iter().any(|a| {
                matches!(
                    a.split('=').next(),
                    Some("--try" | "--timeout" | "--endpoint" | "--ca" | "--cert" | "--key")
                )
            })
            || transaction::pending().ok().flatten().is_some()
            || crate::env::text(crate::env::MANAGED).as_deref() == Some("1"))
}

fn public_status() -> Result<Value, String> {
    let comparison = status::compare().map_err(|_| "Machine status unavailable")?;
    let latest = std::fs::read(state::update_file(&state::updater_dir()))
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| crate::results::Saved::from_json(&v));
    let journal = transaction::pending()?;
    let confirmed = journal
        .as_ref()
        .and_then(|p| p["previous"]["revision"].as_str())
        .map(str::to_owned)
        .map_or_else(|| git::head(&comparison.dir), Ok)?;
    let pending = journal
        .map(|p| json!({"phase":p["phase"],"deadline":p["deadline"],"revision":p["revision"],"message":p["message"]}));
    let running = match pending.as_ref() {
        Some(p) if p["phase"] == "trial" => p["revision"].clone(),
        _ => json!(comparison.commit()),
    };
    Ok(json!({"running":running,"confirmed":confirmed,
        "pending":pending,"lastUpdate":latest.map(|s|s.results.into_iter().map(|r|r.kind.as_str()).collect::<Vec<_>>())}))
}

pub fn worker() -> Result<bool, String> {
    output::divert();
    let mut bytes = Vec::new();
    std::io::stdin()
        .take(16 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > 16 * 1024 * 1024 {
        return Err("Request exceeds 16 MiB".into());
    }
    let request: Value = serde_json::from_slice(&bytes).map_err(|_| "Invalid machine request")?;
    if request["op"] == "upgrade" && !request["timeout"].is_null() {
        let timer = process::capture(Command::new(crate::nixos::systemctl()).args([
            "is-active",
            "--quiet",
            "nxf-recover.timer",
        ]))?;
        if !timer.status.success() {
            return Err("Trial requires an active nxf-recover.timer on this machine".into());
        }
    }
    let result = match request["op"].as_str() {
        Some("status") => public_status()?,
        Some("read" | "edit" | "upgrade" | "rollback") => transaction::execute(&request)?,
        _ => return Err("Unsupported machine operation".into()),
    };
    output::data(&result.to_string());
    Ok(true)
}
