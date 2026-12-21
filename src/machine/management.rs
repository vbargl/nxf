//! One machine operation per worker, with the editor always on the client.
use crate::client::status;
use crate::machine::{edit, transaction};
use crate::platform::{git, process, state};
use crate::terminal::output;
use crate::updates::hold;
use serde_json::{json, Value};
use std::{path::PathBuf, process::Command};

#[derive(clap::Args, Default)]
#[group(multiple = true)]
pub struct Target {
    /// Read mTLS contexts from one TOML file.
    #[arg(long, value_name = "FILE")]
    pub config: Option<PathBuf>,
    /// Use a named mTLS context for this command.
    #[arg(long)]
    pub context: Option<String>,
}

pub(crate) struct Machine {
    pub(crate) config: Option<PathBuf>,
    pub(crate) name: String,
    pub(crate) entry: crate::client::contexts::Entry,
}

impl Target {
    pub(crate) fn resolve(self) -> Result<Machine, String> {
        let path = self.config.as_deref();
        let name = match self.context {
            Some(name) => name,
            None => crate::client::contexts::current(path)?,
        };
        crate::client::contexts::named(path, &name)
    }
}

impl Machine {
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
            crate::client::contexts::matrix(
                std::iter::once((self.name.as_str(), Some(&value["runningInputs"]))),
                inputs,
            );
        }
        Ok(true)
    }

    pub(crate) fn call(&self, request: &Value) -> Result<Value, String> {
        self.entry.call(request)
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

    fn show(&self, value: Value, json: bool, op: &str) -> Result<bool, String> {
        if json {
            output::data(&serde_json::to_string_pretty(&value).map_err(|e| e.to_string())?);
        } else if value["phase"] == "trial" {
            self.trial(&value, &value["previous"]["revision"]);
            if value["rebootRequired"] == true {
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
                &[[&self.name, op, state, &revision(&value["revision"])]],
            );
        }
        Ok(true)
    }

    pub(crate) fn status(&self, value: &Value) {
        if let Some(reason) = value["hold"]["reason"].as_str() {
            output::attention(&format!(
                "Automatic updates are held: {}",
                crate::terminal::text::plain(reason)
            ));
        }
        let pending = &value["pending"];
        let running = &value["running"];
        let confirmed = &value["confirmed"];
        if pending["phase"] == "trial" {
            self.trial(pending, confirmed);
            if value["rebootRequired"] == true {
                output::attention("Restart needed after confirmation");
            }
            return;
        }
        let state = phase(value);
        let reboot = reboot(value);
        output::table(
            ["NODE", "STATE", "RUNNING", "CONFIRMED", "REBOOT"],
            &[[
                &self.name,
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
            .map(crate::platform::time::deadline)
            .unwrap_or_else(|| "-".into());
        output::table(
            ["NODE", "STATE", "CANDIDATE", "CONFIRMED", "DEADLINE"],
            &[[
                &self.name,
                "trial",
                &revision(&trial["revision"]),
                &revision(confirmed),
                &deadline,
            ]],
        );
        output::line("");
        let mut flags = format!(" --context {}", crate::provision::ssh::quoted(&self.name));
        if let Some(file) = &self.config {
            flags.push_str(&format!(
                " --config {}",
                crate::provision::ssh::quoted(&file.to_string_lossy())
            ));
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
#[derive(clap::Args)]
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
            if seconds == 0 || seconds.checked_add(crate::platform::time::now()).is_none() {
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

fn public_status(include_inputs: bool, admin: bool) -> Result<Value, String> {
    let comparison = status::compare().map_err(|_| "Machine status unavailable")?;
    let latest = std::fs::read(state::update_file(&state::updater_dir()))
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| crate::updates::results::Saved::from_json(&v));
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
        "rebootRequired":crate::platform::nixos::reboot_required(),"pending":pending,"lastUpdate":latest.map(|s|s.results.into_iter().map(|r|r.kind.as_str()).collect::<Vec<_>>())});
    if admin {
        result["hold"] = json!(hold::active().map(|h| h.to_json()));
    }
    if include_inputs {
        let rev = running.as_str().ok_or("Unknown running revision")?;
        let lock = serde_json::from_str(&git::show_file(&comparison.dir, rev, "flake.lock")?)
            .map_err(|_| "Invalid running lockfile")?;
        result["runningInputs"] = status::pins(&lock);
    }
    Ok(result)
}

pub(crate) fn worker(input: &str) -> Result<Vec<u8>, String> {
    output::divert();
    let request: Value = serde_json::from_str(input).map_err(|_| "Invalid machine request")?;
    if request["op"] == "upgrade" && !request["timeout"].is_null() {
        let timer = process::capture(Command::new(crate::platform::nixos::systemctl()).args([
            "is-active",
            "--quiet",
            "nxf-recover.timer",
        ]))?;
        if !timer.status.success() {
            return Err("Trial requires an active nxf-recover.timer on this machine".into());
        }
    }
    let result = match request["op"].as_str() {
        Some("hold") => {
            let until: Option<u64> =
                serde_json::from_value(request["until"].clone()).map_err(|e| e.to_string())?;
            let reason = request["reason"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .ok_or("Missing reason")?;
            if until.is_some_and(|end| end <= crate::platform::time::now()) {
                return Err("The hold would end in the past.".into());
            }
            let held = hold::set(reason, until)?;
            json!({"message":format!("Automatic updates are held: {}",held.describe())})
        }
        Some("release") => json!({"released":hold::clear()?}),
        Some("doctor") => json!(crate::client::doctor::checks()),
        Some("auto-update") => {
            json!({"ok":crate::updates::auto_update::run(&state::updater_dir())?})
        }
        Some("status") => {
            public_status(request["includeInputs"] == true, request["admin"] == true)?
        }
        Some("read" | "edit" | "upgrade" | "rollback") => transaction::execute(&request)?,
        _ => return Err("Unsupported machine operation".into()),
    };
    serde_json::to_vec(&result).map_err(|e| e.to_string())
}
