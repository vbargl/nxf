//! Reports what the machine runs and how it compares with the checkout.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::platform::state::{Remembered, Tree};
use crate::platform::{flake, git, nixos, state};
use crate::terminal::output::{self, Mark};
use crate::terminal::text::plain;
use crate::updates::results::{Kind, Outcome};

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

/// How the committed checkout relates to the running system.
pub struct Comparison {
    pub dir: PathBuf,
    pub running: PathBuf,
    remembered: Vec<Remembered>,
    pub tree: Option<Tree>,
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
    flake::lock(&dir)?;
    let running = nixos::running();
    let remembered = state::remembered();
    let tree = git::clean_tree(&dir);
    Ok(Comparison {
        remembered,

        dir,

        running,
        tree,
    })
}
