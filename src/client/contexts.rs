//! Named mTLS targets are resolved on the operator's machine.
use crate::machine::management::{revision, Target};
use crate::platform::{env, time};
use crate::terminal::output;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    current: Option<String>,
    #[serde(default)]
    contexts: BTreeMap<String, Entry>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Entry {
    endpoint: String,
    ca: PathBuf,
    cert: PathBuf,
    key: PathBuf,
}

#[derive(clap::Subcommand)]
pub(crate) enum Action {
    /// Register a machine. Credentials default to ~/.local/share/nxf/operators/<NAME>/.
    Add {
        name: String,
        #[arg(long)]
        endpoint: String,
        #[arg(long)]
        ca: Option<PathBuf>,
        #[arg(long)]
        cert: Option<PathBuf>,
        #[arg(long)]
        key: Option<PathBuf>,
    },
    /// Select a default machine, or use --local to clear the selection.
    Use {
        #[arg(required_unless_present = "local")]
        name: Option<String>,
        #[arg(long, conflicts_with = "name")]
        local: bool,
    },
    /// Forget a context without deleting its credential files.
    Remove { name: String },
}

impl Entry {
    pub(crate) fn call(&self, request: &Value) -> Result<Value, String> {
        crate::transport::rpc::call(&self.endpoint, &self.ca, &self.cert, &self.key, request)
    }
}

fn config_path(path: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(path) = path {
        return std::path::absolute(path).map_err(|e| e.to_string());
    }
    env::var(env::XDG_CONFIG_HOME)
        .filter(|p| p.is_absolute())
        .or_else(|| env::var(env::HOME).map(|p| p.join(".config")))
        .map(|p| p.join("nxf/contexts.toml"))
        .ok_or("Cannot locate the nxf configuration directory".into())
}

fn validate(name: &str, endpoint: &str) -> Result<(), String> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.starts_with('-')
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    {
        return Err(format!("Invalid context name: {name}"));
    }
    let uri = endpoint
        .parse::<tonic::codegen::http::Uri>()
        .map_err(|_| format!("Invalid endpoint for {name}"))?;
    if uri.scheme_str() != Some("https")
        || uri.host().is_none()
        || uri.path() != "/"
        || uri.query().is_some()
        || endpoint.contains('@')
    {
        return Err(format!("Expected an HTTPS endpoint for {name}"));
    }
    Ok(())
}

impl Config {
    fn read(file: &Path) -> Result<Self, String> {
        let text = match fs::read_to_string(file) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(format!("{}: {e}", file.display())),
        };
        let config: Self =
            toml::from_str(&text).map_err(|e| format!("{}: {}", file.display(), e.message()))?;
        for (name, entry) in &config.contexts {
            validate(name, &entry.endpoint)?;
        }
        if let Some(name) = &config.current {
            config.require(name)?;
        }
        Ok(config)
    }

    fn require(&self, name: &str) -> Result<(), String> {
        if self.contexts.contains_key(name) {
            Ok(())
        } else {
            Err(format!("Unknown context: {name}"))
        }
    }

    fn show(&self) {
        let rows: Vec<_> = self
            .contexts
            .iter()
            .map(|(name, e)| {
                [
                    if self.current.as_ref() == Some(name) {
                        "*"
                    } else {
                        ""
                    },
                    name.as_str(),
                    e.endpoint.as_str(),
                ]
            })
            .collect();
        output::table(["CURRENT", "NAME", "ENDPOINT"], &rows);
        if rows.is_empty() {
            output::note("No contexts. Use nxf config add --help.")
        }
    }
}

pub(crate) fn configure(path: Option<&Path>, action: Option<Action>) -> Result<bool, String> {
    let file = config_path(path)?;
    let dir = file.parent().ok_or("Expected a file path")?;
    let Some(action) = action else {
        Config::read(&file)?.show();
        return Ok(true);
    };
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let guard = fs::File::open(dir).map_err(|e| e.to_string())?;
    guard.lock().map_err(|e| e.to_string())?;
    let mut config = Config::read(&file)?;
    match action {
        Action::Add {
            name,
            endpoint,
            ca,
            cert,
            key,
        } => {
            validate(&name, &endpoint)?;
            if config.contexts.contains_key(&name) {
                return Err(format!("Context {name} already exists"));
            }
            let base = env::var(env::HOME)
                .ok_or("Cannot locate home directory")?
                .join(".local/share/nxf/operators")
                .join(&name);
            let credential = |path: Option<PathBuf>, default: &str| -> Result<PathBuf, String> {
                let path = path.unwrap_or_else(|| base.join(default));
                if !path.is_file() {
                    return Err(format!("Missing credential: {}", path.display()));
                }
                std::path::absolute(path).map_err(|e| e.to_string())
            };
            config.contexts.insert(
                name,
                Entry {
                    endpoint,
                    ca: credential(ca, "ca.pem")?,
                    cert: credential(cert, "admin.pem")?,
                    key: credential(key, "admin-key.pem")?,
                },
            );
        }
        Action::Use { name, .. } => {
            if let Some(name) = &name {
                config.require(name)?
            }
            config.current = name;
        }
        Action::Remove { name } => {
            config.require(&name)?;
            if config.current.as_ref() == Some(&name) {
                return Err("Select another context or run nxf config use --local first".into());
            }
            config.contexts.remove(&name);
        }
    }
    let text = toml::to_string_pretty(&config).map_err(|e| e.to_string())?;
    crate::platform::process::write_atomic(&file, &text)
        .map_err(|e| format!("{}: {e}", file.display()))?;
    config.show();
    Ok(true)
}

pub(crate) fn current(path: Option<&Path>) -> Result<Option<String>, String> {
    if path.is_none()
        && (env::is_set(env::CLIENT_UID)
            || (env::var(env::HOME).is_none() && env::var(env::XDG_CONFIG_HOME).is_none()))
    {
        return Ok(None);
    }
    let file = config_path(path)?;
    let current = Config::read(&file)?.current;
    if path.is_some() && current.is_none() {
        return Err(format!(
            "No active context in {}. Select one with --context.",
            file.display()
        ));
    }
    Ok(current)
}

fn load(path: Option<&Path>, selected: Option<&str>) -> Result<Vec<(String, Target)>, String> {
    let file = config_path(path)?;
    let dir = file.parent().ok_or("Expected a file path")?;
    let config = Config::read(&file)?;
    if let Some(name) = selected {
        config.require(name)?;
    }
    if config.contexts.is_empty() {
        return Err("No contexts. Use nxf config add --help.".into());
    }
    Ok(config
        .contexts
        .into_iter()
        .filter(|(name, _)| selected.is_none_or(|s| s == name))
        .map(|(name, mut entry)| {
            entry.ca = dir.join(entry.ca);
            entry.cert = dir.join(entry.cert);
            entry.key = dir.join(entry.key);
            let target = Target {
                context: Some(name.clone()),
                config: path.map(|_| file.clone()),
                remote: Some(entry),
                ..Target::default()
            };
            (name, target)
        })
        .collect())
}

pub(crate) fn named(path: Option<&Path>, name: &str) -> Result<Target, String> {
    load(path, Some(name))?
        .pop()
        .map(|(_, target)| target)
        .ok_or_else(|| format!("Unknown context: {name}"))
}

pub(crate) fn status(
    path: Option<&Path>,
    inputs: Option<&[String]>,
    as_json: bool,
) -> Result<bool, String> {
    let targets = load(path, None)?;
    let answers: Vec<_> = std::thread::scope(|scope| {
        let jobs: Vec<_> = targets
            .iter()
            .map(|(name, target)| {
                (
                    name,
                    scope.spawn(move || target.fetch_status(inputs.is_some())),
                )
            })
            .collect();
        jobs.into_iter()
            .map(|(name, job)| {
                (
                    name,
                    job.join()
                        .unwrap_or_else(|_| Err("Status worker stopped".into())),
                )
            })
            .collect()
    });
    let ok = answers.iter().all(|(_, v)| v.is_ok());
    if as_json {
        let mut values = json!({});
        for (name, result) in answers {
            values[name] = result.unwrap_or_else(|e| json!({"error":e}));
        }
        output::data(&serde_json::to_string_pretty(&values).unwrap_or_default());
        return Ok(ok);
    }
    let mut notes = Vec::new();
    let mut rows = Vec::new();
    for (name, result) in &answers {
        match result {
            Ok(v) => {
                if v["pending"]["phase"] == "trial" {
                    if let Some(deadline) = v["pending"]["deadline"].as_u64() {
                        notes.push(format!(
                            "{name}  confirm before {}",
                            time::deadline(deadline)
                        ));
                    }
                }
                rows.push([
                    name.to_string(),
                    crate::machine::management::phase(v).into(),
                    revision(&v["running"]),
                    revision(&v["confirmed"]),
                    crate::machine::management::reboot(v).into(),
                ]);
            }
            Err(e) => {
                notes.push(format!("{name}  {e}"));
                rows.push([
                    name.to_string(),
                    "error".into(),
                    "-".into(),
                    "-".into(),
                    "-".into(),
                ]);
            }
        }
    }
    let cells: Vec<_> = rows
        .iter()
        .map(|row| row.each_ref().map(String::as_str))
        .collect();
    output::table(["NODE", "STATE", "RUNNING", "CONFIRMED", "REBOOT"], &cells);
    if let Some(inputs) = inputs {
        matrix(
            answers.iter().map(|(n, v)| {
                (
                    n.as_str(),
                    v.as_ref().ok().map(|status| &status["runningInputs"]),
                )
            }),
            inputs,
        );
    }
    for note in notes {
        output::attention(&crate::terminal::text::strip_controls(
            &crate::terminal::text::plain(&note),
        ));
    }
    Ok(ok)
}

/// A missing pin and an unavailable report are different states.
pub(crate) fn matrix<'a>(
    machines: impl Iterator<Item = (&'a str, Option<&'a Value>)>,
    inputs: &[String],
) {
    let machines: Vec<_> = machines
        .map(|(name, pins)| (name, pins.and_then(Value::as_object)))
        .collect();
    let mut names: Vec<_> = inputs.iter().map(String::as_str).collect();
    if names.is_empty() {
        names = machines
            .iter()
            .filter_map(|(_, m)| *m)
            .flat_map(|m| m.keys().map(String::as_str))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
    }
    if names.is_empty() {
        if machines.iter().any(|(_, m)| m.is_none()) {
            output::note("Running input revisions unavailable.");
        }
        return;
    }
    let mut headers = vec!["NODE".to_string()];
    for name in &names {
        let upper = name.to_ascii_uppercase();
        headers.push(
            if upper == "NODE"
                || names
                    .iter()
                    .any(|other| other != name && other.eq_ignore_ascii_case(name))
            {
                format!("input:{name}")
            } else {
                upper
            },
        );
    }
    let headers: Vec<_> = headers.iter().map(String::as_str).collect();
    let rows: Vec<Vec<_>> = machines
        .iter()
        .map(|(node, pins)| {
            std::iter::once(*node)
                .chain(names.iter().map(|name| match pins {
                    None => "?",
                    Some(p) => match p.get(*name) {
                        None => "-",
                        Some(pin) => pin.as_str().filter(|s| !s.is_empty()).unwrap_or("?"),
                    },
                }))
                .collect()
        })
        .collect();
    output::line("");
    output::table_rows(&headers, rows.iter().map(Vec::as_slice));
    if rows.iter().any(|row| row[1..].contains(&"?")) {
        output::note("? = revision unavailable");
    }
}
