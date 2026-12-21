//! Named mTLS targets are resolved on the operator's machine.
use crate::{
    env,
    management::{revision, Target},
    output, time,
};
use serde_json::{json, Value};
use std::collections::BTreeSet;

fn load(selected: Option<&str>) -> Result<Vec<(String, Target)>, String> {
    let dir = env::var(env::XDG_CONFIG_HOME)
        .filter(|p| p.is_absolute())
        .or_else(|| env::var(env::HOME).map(|p| p.join(".config")))
        .ok_or("Cannot locate the nxf configuration directory")?
        .join("nxf");
    let file = dir.join("contexts.toml");
    let text = std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
    let config = text
        .parse::<toml::Table>()
        .map_err(|_| format!("Invalid TOML in {}", file.display()))?;
    let entries = config
        .get("contexts")
        .and_then(toml::Value::as_table)
        .filter(|t| !t.is_empty())
        .ok_or("Expected [contexts.NAME] in contexts.toml")?;
    if let Some(name) = selected {
        if !entries.contains_key(name) {
            return Err(format!("Unknown context: {name}"));
        }
    }
    entries
        .iter()
        .filter(|(name, _)| selected.is_none_or(|s| s == *name))
        .map(|(name, t)| {
            if name.is_empty() || name.chars().any(char::is_control) {
                return Err("Invalid context name".into());
            }
            let field = |key: &str| {
                t.get(key)
                    .and_then(toml::Value::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| format!("Missing {key} in context {name}"))
            };
            Ok((
                name.clone(),
                Target {
                    endpoint: Some(field("endpoint")?.into()),
                    ca: Some(dir.join(field("ca")?)),
                    cert: Some(dir.join(field("cert")?)),
                    key: Some(dir.join(field("key")?)),
                },
            ))
        })
        .collect()
}

pub(crate) fn status(
    selected: Option<&str>,
    inputs: Option<&[String]>,
    as_json: bool,
) -> Result<bool, String> {
    let targets = load(selected)?;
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
        let value = selected.map_or(&values, |name| &values[name]);
        output::data(&serde_json::to_string_pretty(value).unwrap_or_default());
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
                    crate::management::phase(v).into(),
                    revision(&v["running"]),
                    revision(&v["confirmed"]),
                    crate::management::reboot(v).into(),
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
        output::attention(&crate::text::strip_controls(&crate::text::plain(&note)));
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
