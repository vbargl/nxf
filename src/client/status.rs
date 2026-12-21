//! Reports what the machine runs and how it compares with the checkout.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::platform::state::{Remembered, Tree};
use crate::platform::time;
use crate::platform::{flake, git, nixos, process, state};
use crate::terminal::output::{self, Mark, Style};
use crate::terminal::text::plain;
use crate::updates::hold;
use crate::updates::results::{Kind, Outcome, Saved};

/// A task result as a row: its state, its name with what happened, and
/// supporting lines. Results that changed nothing are left out.
pub struct ResultRow {
    pub mark: Mark,
    pub text: String,
    pub more: Vec<String>,
}

pub fn result_rows(results: &[Outcome]) -> Vec<ResultRow> {
    results
        .iter()
        .filter(|result| result.kind != Kind::Unchanged)
        .map(|result| {
            let name = std::iter::once(result.task.as_str())
                .chain(result.inputs.iter().map(String::as_str))
                .collect::<Vec<_>>()
                .join(" ");
            // The title of a failure repeats what the mark already says.
            let mut pieces = result
                .details
                .iter()
                .map(|detail| plain(detail))
                .filter(|piece| !piece.is_empty() && !piece.starts_with('✗'));
            let (mark, said) = match result.kind {
                Kind::Done => (Mark::Done, pieces.next().unwrap_or_default()),
                Kind::Failed => (Mark::Failed, pieces.next().unwrap_or_default()),
                other => {
                    let word = other.as_str();
                    (
                        Mark::Quiet,
                        match pieces.next() {
                            Some(first) => format!("{word}, {first}"),
                            None => word.to_string(),
                        },
                    )
                }
            };
            ResultRow {
                mark,
                // A long name keeps its distance from what follows.
                text: format!(
                    "{name:<width$}{said}",
                    width = output::widened([name.as_str()])
                )
                .trim_end()
                .to_string(),
                more: pieces.collect(),
            }
        })
        .collect()
}

/// Prints result rows, with their supporting lines beneath the text column.
pub fn print_rows(rows: &[ResultRow]) {
    for row in rows {
        output::row(row.mark, &row.text);
        for more in &row.more {
            output::beneath(more);
        }
    }
}

/// The task results the updater saved last, with their time. Results of
/// another shape, such as those an older nxf saved, count as none.
fn saved_update() -> Result<Option<Saved>, String> {
    let file = state::update_file(&state::updater_dir());
    if !file.exists() {
        return Ok(None);
    }
    let text = std::fs::read_to_string(&file)
        .map_err(|err| format!("cannot read {}: {err}", file.display()))?;
    let value: Value = serde_json::from_str(&text)
        .map_err(|err| format!("cannot parse {}: {err}", file.display()))?;
    Ok(Saved::from_json(&value))
}

/// The latest automatic update: the saved task results, and the service's
/// failure if it ended after them, as when it was killed before saving.
struct Latest {
    update: Option<Saved>,
    failure: Option<Value>,
    /// Changes whenever either does.
    id: String,
}

/// None when there is nothing to report.
fn update_result() -> Result<Option<Latest>, String> {
    let update = saved_update()?;
    let saved_at = update.as_ref().map_or(0, |update| update.time);
    let failure = nixos::service_failure()
        .filter(|failure| failure.get("time").and_then(Value::as_u64).unwrap_or(0) > saved_at);
    if update.is_none() && failure.is_none() {
        return Ok(None);
    }
    let seen = json!({"update": update.as_ref().map(Saved::to_json), "failure": failure});
    let id = Sha256::digest(seen.to_string().as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    Ok(Some(Latest {
        update,
        failure,
        id,
    }))
}

/// Prints the latest unread summary, then acknowledges this exact snapshot for
/// the invoking user. The updater's result is shared and is never modified.
fn update_summary() {
    let snapshot = match update_result() {
        Ok(Some(snapshot)) => snapshot,
        Ok(None) => return,
        Err(err) => {
            output::warning(&format!(
                "Cannot read the automatic update summary: {}",
                plain(&err)
            ));
            return;
        }
    };
    let id = snapshot.id.as_str();
    let marker = state::read_marker();
    let seen = std::fs::read_to_string(&marker).unwrap_or_default();
    if seen.trim() == id {
        return;
    }

    let when = snapshot
        .update
        .as_ref()
        .map(|update| time::age(update.time));
    output::section("Last automatic update", &when.unwrap_or_default());
    if let Some(update) = &snapshot.update {
        let rows = result_rows(&update.results);
        if rows.is_empty() {
            output::note("Nothing changed.");
        }
        print_rows(&rows);
    }
    if let Some(failure) = &snapshot.failure {
        output::row(
            Mark::Failed,
            &format!(
                "{:<width$}{}",
                "service",
                failure["result"].as_str().unwrap_or("failed"),
                width = output::LABEL
            ),
        );
        output::command(&format!(
            "journalctl -u {}",
            failure["service"].as_str().unwrap_or(nixos::UPDATE_SERVICE)
        ));
    }
    if let Err(err) = mark_read(&marker, id) {
        output::warning(&format!(
            "Could not mark the update summary as read: {}",
            plain(&err)
        ));
    }
}

fn mark_read(marker: &Path, id: &str) -> Result<(), String> {
    process::write_atomic(marker, id).map_err(|err| format!("{}: {err}", marker.display()))
}

/// The flake commit that built a system, if one is remembered. Several commits
/// can build the same system; the checkout's, given by its tree when it is
/// committed, wins, then the newest.
pub fn system_commit(
    dir: &Path,
    checkout: Option<&Tree>,
    system: &Path,
    remembered: &[Remembered],
) -> Option<String> {
    let trees: Vec<Tree> = remembered
        .iter()
        .filter(|record| record.system == system)
        .map(|record| record.tree.clone())
        .collect();
    match checkout {
        Some(checkout) if trees.contains(checkout) => {
            git::commit_of(dir, std::slice::from_ref(checkout))
        }
        _ if !trees.is_empty() => git::commit_of(dir, &trees),
        _ => None,
    }
}

/// The flake commit of the running system.
pub fn running_commit() -> Result<String, String> {
    let dir = flake::checkout()?;
    let tree = git::clean_tree(&dir);
    system_commit(&dir, tree.as_ref(), &nixos::running(), &state::remembered())
        .ok_or_else(|| "The running system was not built by nxf or the updater.".to_string())
}

/// How the committed checkout relates to the running system.
pub struct Comparison {
    pub dir: PathBuf,
    pub lock: Value,
    pub changes: Vec<String>,
    pub running: PathBuf,
    remembered: Vec<Remembered>,
    pub tree: Option<Tree>,
    pub built: Option<PathBuf>,
    pub matches: bool,
}

impl Comparison {
    /// The flake commit of the running system. Finding it reads the whole
    /// history, so it is left to those who show it.
    pub fn commit(&self) -> Option<String> {
        system_commit(
            &self.dir,
            self.tree.as_ref(),
            &self.running,
            &self.remembered,
        )
    }
}

pub(crate) fn pins(lock: &Value) -> Value {
    Value::Object(
        flake::root_inputs(lock)
            .into_iter()
            .map(|name| {
                let rev = flake::input_rev(lock, &name);
                (name, json!(rev))
            })
            .collect(),
    )
}

pub fn compare() -> Result<Comparison, String> {
    let dir = flake::checkout()?;
    let lock = flake::lock(&dir)?;
    let running = nixos::running();
    let remembered = state::remembered();
    let tree = git::clean_tree(&dir);
    let built = tree.as_ref().and_then(|tree| {
        remembered
            .iter()
            .find(|record| record.tree == *tree)
            .map(|record| record.system.clone())
    });
    let running_trees: Vec<Tree> = remembered
        .iter()
        .filter(|record| record.system == running)
        .map(|record| record.tree.clone())
        .collect();
    let matches = built.as_ref() == Some(&running)
        || tree
            .as_ref()
            .is_some_and(|tree| running_trees.contains(tree));
    Ok(Comparison {
        remembered,
        changes: git::changed_files(&dir),
        dir,
        lock,
        running,
        tree,
        built,
        matches,
    })
}

pub struct Options {
    pub json: bool,
    pub inputs: Option<Vec<String>>,
}

/// With `json` only the comparison is printed, and no summary is marked as read.
pub fn report(options: &Options) -> Result<(), String> {
    let pending = crate::machine::transaction::pending().or_else(|e| {
        if crate::platform::env::text(crate::platform::env::MANAGED).is_some() {
            Err(e)
        } else {
            Ok(None)
        }
    })?;
    let status = compare()?;
    let dir = &status.dir;
    let running_commit = status.commit();
    let inputs = options.inputs.as_deref().unwrap_or_default();
    let need_lock = options.inputs.is_some();
    let running_lock: Option<Value> = match running_commit.as_ref().filter(|_| need_lock) {
        Some(commit) => Some(
            serde_json::from_str(&git::show_file(dir, commit, "flake.lock")?)
                .map_err(|err| format!("cannot parse flake.lock of {commit}: {err}"))?,
        ),
        None => None,
    };

    let mut known = flake::root_inputs(&status.lock);
    if let Some(lock) = &running_lock {
        for name in flake::root_inputs(lock) {
            if !known.contains(&name) {
                known.push(name);
            }
        }
    }
    let unknown: Vec<&str> = inputs
        .iter()
        .filter(|name| !known.contains(name))
        .map(String::as_str)
        .collect();
    if !unknown.is_empty() {
        return Err(format!(
            "Unknown input: {}. Inputs are {}.",
            unknown.join(", "),
            known.join(", ")
        ));
    }

    if options.json {
        let mut comparison = json!({
            "checkout": dir,
            "changes": status.changes,
            "inputs": flake::root_inputs(&status.lock),
            "running": status.running,
            "built": status.built,
            "matches": status.matches,
            "revision": running_commit,
            "rebootRequired": nixos::reboot_required(),
            "hold": hold::active().map(|hold| hold.to_json()),
            "bad": status.tree.as_ref().and_then(state::bad),
            "lastUpdate": update_result()
                .ok()
                .flatten()
                .and_then(|latest| latest.update)
                .map(|update| update.to_json()),
        });
        if let Some(trial) = pending {
            comparison["pending"] = trial;
        }
        output::data(&serde_json::to_string_pretty(&comparison).unwrap_or_default());
        return Ok(());
    }

    let confirmed = pending
        .as_ref()
        .and_then(|p| p["previous"]["revision"].as_str())
        .map(str::to_owned)
        .or_else(|| git::head(dir).ok());
    crate::machine::management::Target::default().status(&json!({
        "running":running_commit, "confirmed":confirmed, "pending":pending,
        "dirty":status.tree.is_none(), "rebootRequired":nixos::reboot_required(),
    }));
    if nixos::reboot_required() {
        output::attention("Restart needed: the kernel or initrd changed since the machine booted");
    }
    if let Some(hold) = hold::active() {
        output::attention(&format!(
            "Automatic updates are held: {}",
            plain(&hold.describe())
        ));
    }
    if let Some(reason) = status.tree.as_ref().and_then(state::bad) {
        output::attention(&format!(
            "The checkout failed its health check and is not activated automatically: {}",
            plain(&reason)
        ));
    }

    if options.inputs.is_some() {
        let value = running_lock
            .as_ref()
            .filter(|_| {
                !pending.as_ref().is_some_and(|p| {
                    p["phase"] == "trial" && p["revision"] != json!(running_commit)
                })
            })
            .map(pins);
        crate::client::contexts::matrix(
            std::iter::once((nixos::hostname().as_str(), value.as_ref())),
            inputs,
        );
    } else if pending.is_none() && running_commit.is_none() {
        output::note("No running revision recorded.");
    }
    if pending.is_none() && !status.matches && status.tree.is_some() {
        output::section("Changes when switched", "");
        match &status.built {
            Some(built) => {
                for (label, value) in nixos::changes(&status.running, built)? {
                    output::fact(label, &value);
                }
            }
            None => output::effect(&format!(
                "{} {}",
                output::dim("The checkout has not been built yet:"),
                output::styled("nxf build", Style::Bold)
            )),
        }
    }
    update_summary();
    Ok(())
}
