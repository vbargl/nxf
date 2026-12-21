//! One machine operation per worker, with the editor always on the client.
use crate::{edit, git, hold, output, process, rpc, state, status, transaction};
use serde_json::{json, Value};
use std::{io::Read, path::PathBuf, process::Command};

#[derive(clap::Args, Default)]
#[group(multiple = true)]
pub struct Target {
    /// Read mTLS contexts from one TOML file.
    #[arg(long, value_name="FILE", conflicts_with_all=["local","endpoint"])]
    pub config: Option<PathBuf>,
    /// Use a named mTLS context for this command.
    #[arg(long, conflicts_with = "endpoint")]
    pub context: Option<String>,
    /// Ignore the selected context and operate on this machine.
    #[arg(long,conflicts_with_all=["endpoint","context"])]
    pub local: bool,
    /// Direct HTTPS address of a managed PC.
    #[arg(long, requires_all=["ca","cert","key"])]
    pub endpoint: Option<String>,
    #[arg(long, requires = "endpoint")]
    /// PEM bundle of trusted server CAs.
    pub(crate) ca: Option<PathBuf>,
    #[arg(long, requires = "endpoint")]
    /// Client certificate in PEM format.
    pub(crate) cert: Option<PathBuf>,
    #[arg(long, requires = "endpoint")]
    /// Private key matching the client certificate.
    pub(crate) key: Option<PathBuf>,
}

impl Target {
    pub(crate) fn select(&mut self) -> Result<(), String> {
        if self.endpoint.is_none() && self.context.is_none() && !self.local {
            self.context = crate::contexts::current(self.config.as_deref())?;
        }
        Ok(())
    }
    pub(crate) fn resolve(mut self) -> Result<Self, String> {
        self.select()?;
        match &self.context {
            Some(name) => crate::contexts::named(self.config.as_deref(), name),
            None => Ok(self),
        }
    }

    pub(crate) fn fetch_status(&self, inputs: bool) -> Result<Value, String> {
        let status = self.call(&json!({"op":"status","includeInputs":inputs}))?;
        if inputs && !status["runningInputs"].is_object() {
            return Err("Missing running input revisions in status response".into());
        }
        Ok(status)
    }

    pub(crate) fn remote_status(
        &self,
        inputs: Option<&[String]>,
        as_json: bool,
    ) -> Result<bool, String> {
        let value = self.fetch_status(inputs.is_some())?;
        if as_json {
            return self.show(value, true, "status");
        }
        self.status(&value);
        if let Some(inputs) = inputs {
            crate::contexts::matrix(
                std::iter::once((self.node().as_str(), Some(&value["runningInputs"]))),
                inputs,
            );
        }
        Ok(true)
    }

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
        let mut request = request;
        if !json && !request["timeout"].is_null() {
            request["display"] = json!(true);
        }
        self.show(
            self.call(&request)?,
            json,
            request["op"].as_str().unwrap_or_default(),
        )
    }

    pub fn edit(&self, secrets: Vec<String>, force: bool, json: bool) -> Result<bool, String> {
        self.show(
            edit::interactive(secrets, force, |r| self.call(r))?,
            json,
            "edit",
        )
    }

    fn node(&self) -> String {
        self.endpoint
            .as_deref()
            .map(|url| url.trim_start_matches("https://").to_owned())
            .unwrap_or_else(crate::nixos::hostname)
    }

    fn show(&self, value: Value, json: bool, op: &str) -> Result<bool, String> {
        if json {
            output::data(&serde_json::to_string_pretty(&value).map_err(|e| e.to_string())?);
        } else if value["phase"] == "trial" {
            self.trial(&value, &value["previous"]["revision"]);
            if value["rebootRequired"] == true
                || (self.endpoint.is_none() && crate::nixos::reboot_required())
            {
                output::attention("Restart needed after confirmation");
            }
        } else {
            let state = if value["changed"] == false || value["unchanged"] == true {
                "unchanged"
            } else if value["reverted"] == true {
                "reverted"
            } else if op == "rollback" {
                "rolled back"
            } else {
                "confirmed"
            };
            output::table(
                ["NODE", "OPERATION", "STATE", "REVISION"],
                &[[&self.node(), op, state, &revision(&value["revision"])]],
            );
        }
        Ok(true)
    }

    pub(crate) fn status(&self, value: &Value) {
        let pending = &value["pending"];
        let running = &value["running"];
        let confirmed = &value["confirmed"];
        if pending["phase"] == "trial" {
            self.trial(pending, confirmed);
            if self.endpoint.is_some() && value["rebootRequired"] == true {
                output::attention("Restart needed after confirmation");
            }
            return;
        }
        let state = phase(value);
        let reboot = reboot(value);
        output::table(
            ["NODE", "STATE", "RUNNING", "CONFIRMED", "REBOOT"],
            &[[
                &self.node(),
                state,
                &revision(running),
                &revision(confirmed),
                reboot,
            ]],
        );
    }

    fn trial(&self, trial: &Value, confirmed: &Value) {
        let deadline = trial["deadline"]
            .as_u64()
            .map(crate::time::deadline)
            .unwrap_or_else(|| "-".into());
        output::table(
            ["NODE", "STATE", "CANDIDATE", "CONFIRMED", "DEADLINE"],
            &[[
                &self.node(),
                "trial",
                &revision(&trial["revision"]),
                &revision(confirmed),
                &deadline,
            ]],
        );
        output::line("");
        let mut flags = if self.endpoint.is_none() {
            String::from(" --local")
        } else {
            String::new()
        };
        if let (Some(url), Some(ca), Some(cert), Some(key)) =
            (&self.endpoint, &self.ca, &self.cert, &self.key)
        {
            for (name, arg) in [
                ("endpoint", url.as_str()),
                ("ca", &ca.to_string_lossy()),
                ("cert", &cert.to_string_lossy()),
                ("key", &key.to_string_lossy()),
            ] {
                flags.push_str(&format!(" --{name} {}", crate::ssh::quoted(arg)));
            }
        }
        output::line("Confirm before the deadline or the previous system will be restored.");
        output::fact("Confirm", &format!("nxf upgrade{flags}"));
        output::fact("Cancel", &format!("nxf rollback{flags}"));
    }
}

pub(crate) fn phase(value: &Value) -> &str {
    let running = &value["running"];
    let confirmed = &value["confirmed"];
    value["pending"]["phase"].as_str().unwrap_or_else(|| {
        if value["dirty"] == true {
            "dirty"
        } else if running.is_null() || confirmed.is_null() {
            "unknown"
        } else if running == confirmed {
            "ready"
        } else {
            "different"
        }
    })
}
pub(crate) fn reboot(value: &Value) -> &str {
    match value["rebootRequired"].as_bool() {
        Some(true) => "yes",
        Some(false) => "no",
        None => "-",
    }
}
pub(crate) fn revision(value: &Value) -> String {
    value
        .as_str()
        .map(|s| s.chars().take(7).collect())
        .unwrap_or_else(|| "-".into())
}

/// Update selected flake inputs or confirm the current trial.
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
    /// Print the result as JSON.
    pub json: bool,
    /// Input names. Omit to update all inputs or confirm a pending trial.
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
        self.target.resolve()?.run(
            json!({"op":"upgrade","timeout":timeout,"inputs":self.inputs}),
            self.json,
        )
    }
}

pub fn use_upgrade() -> bool {
    let args: Vec<_> = std::env::args().skip(2).collect();
    !args.iter().any(|a| a == "--dry-run")
        && args.iter().any(|a| {
            matches!(
                a.split('=').next(),
                Some(
                    "-h" | "--help"
                        | "--try"
                        | "--timeout"
                        | "--config"
                        | "--context"
                        | "--local"
                        | "--endpoint"
                        | "--ca"
                        | "--cert"
                        | "--key"
                )
            )
        })
}

fn public_status(include_inputs: bool) -> Result<Value, String> {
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
    let mut result = json!({"running":running,"confirmed":confirmed,
        "rebootRequired":crate::nixos::reboot_required(),"pending":pending,"lastUpdate":latest.map(|s|s.results.into_iter().map(|r|r.kind.as_str()).collect::<Vec<_>>())});
    if include_inputs {
        let rev = running.as_str().ok_or("Unknown running revision")?;
        let lock = serde_json::from_str(&git::show_file(&comparison.dir, rev, "flake.lock")?)
            .map_err(|_| "Invalid running lockfile")?;
        result["runningInputs"] = status::pins(&lock);
    }
    Ok(result)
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
        Some("status") => public_status(request["includeInputs"] == true)?,
        Some("read" | "edit" | "upgrade" | "rollback") => transaction::execute(&request)?,
        _ => return Err("Unsupported machine operation".into()),
    };
    output::data(&result.to_string());
    Ok(true)
}
