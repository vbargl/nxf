//! Whole-file edits on an isolated candidate checkout. Only the client uses txtar.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::platform::{env, flake, process};

fn sha(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

fn validate(name: &str) -> Result<(), String> {
    if name.chars().any(char::is_control)
        || name.contains('#')
        || name.trim() != name
        || name
            .split('/')
            .any(|p| matches!(p, "" | "." | ".." | ".git"))
        || matches!(name, "secrets" | "flake.lock" | "result")
        || name.starts_with("result-")
        || name.starts_with("result/")
        || name.starts_with("flake.lock/")
    {
        return Err(format!("Invalid edit path {name:?}"));
    }
    Ok(())
}

/// The candidate is exclusively owned by this transaction.
fn checked(dir: &Path, name: &str) -> Result<PathBuf, String> {
    validate(name)?;
    let mut path = dir.to_owned();
    for part in name.split('/') {
        path.push(part);
        match path.symlink_metadata() {
            Ok(meta) if meta.is_symlink() => return Err(format!("Refusing symlink {name}")),
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(format!("{name}: {e}")),
            _ => {}
        }
    }
    Ok(path)
}

fn tracked(dir: &Path) -> Result<BTreeSet<String>, String> {
    let output = process::run(
        Command::new("git")
            .current_dir(dir)
            .args(["ls-files", "-z"]),
    )?;
    let names = String::from_utf8(output.stdout).map_err(|e| e.to_string())?;
    let mut paths = BTreeSet::new();
    for name in names.split_terminator('\0') {
        if name.starts_with("secrets/") || name == "secrets" {
            return Err("Remove secrets/ from the Git index before managing this flake".into());
        }
        if name != "flake.lock" {
            paths.insert(name.to_owned());
        }
    }
    Ok(paths)
}

/// Return source files and only the individual secrets requested by name.
pub fn read(dir: &Path, request: &Value) -> Result<Value, String> {
    let mut names = tracked(dir)?;
    if let Some(secrets) = request.get("secrets") {
        for secret in secrets
            .as_array()
            .ok_or("Expected a list of secret paths")?
        {
            let name = secret.as_str().ok_or("Expected a secret path")?;
            if !name.starts_with("secrets/") {
                return Err("Secret paths must start with secrets/".into());
            }
            names.insert(name.to_owned());
        }
    }
    let mut files = Vec::new();
    for name in names {
        let path = checked(dir, &name)?;
        if !path.is_file() {
            return Err(format!("Expected a regular file at {name}"));
        }
        let content = fs::read_to_string(path).map_err(|e| format!("{name}: {e}"))?;
        files.push(json!({"path":name,"sha":sha(&content),"content":content}));
    }
    Ok(json!({"files":files}))
}

fn stage(dir: &Path, name: &str) -> Result<(), String> {
    process::run(Command::new("git").current_dir(dir).args([
        "--literal-pathspecs",
        "add",
        "--",
        name,
    ]))
    .map(drop)
}

fn managed(dir: &Path) -> Result<bool, String> {
    Ok(flake::root_inputs(&flake::lock(dir)?)
        .iter()
        .any(|n| n == "nxf"))
}

fn input_url() -> String {
    env::text(env::NXF_INPUT).unwrap_or_else(|| "github:vbargl/nxf".into())
}

fn matches_source(source: &Value, expected: &str) -> bool {
    if source.get("dir").is_some() {
        return false;
    }
    if source["type"] == "git" {
        return match expected {
            "github:vbargl/nxf" => matches!(
                source["url"].as_str(),
                Some("https://github.com/vbargl/nxf" | "https://github.com/vbargl/nxf.git")
            ),
            url if url.starts_with("git+file:///") => source["url"] == url[4..],
            _ => false,
        };
    }
    if let Some(path) = expected.strip_prefix("path:") {
        return !path.is_empty() && source["type"] == "path" && source["path"] == path;
    }
    expected == "github:vbargl/nxf"
        && source["type"] == "github"
        && source.get("url").is_none()
        && source["owner"] == "vbargl"
        && source["repo"] == "nxf"
        && source.get("host").is_none_or(|host| host == "github.com")
}

/// Check the root's direct input and both sides of its lock, allowing revisions.
pub fn verify_input(dir: &Path) -> Result<(), String> {
    let lock = flake::lock(dir)?;
    let nodes = &lock["nodes"];
    let root = lock["root"].as_str().ok_or("Missing root in flake.lock")?;
    let key = nodes[root]["inputs"]["nxf"]
        .as_str()
        .ok_or("A direct nxf flake input is required")?;
    let node = &nodes[key];
    let expected = input_url();
    if node.get("flake").is_some_and(|flake| flake != true)
        || !matches_source(&node["original"], &expected)
        || !matches_source(&node["locked"], &expected)
    {
        return Err(format!("The nxf flake input must refer to {expected}"));
    }
    Ok(())
}

fn reconcile(dir: &Path) -> Result<(), String> {
    flake::write_lock(dir)?;
    verify_input(dir)?;
    stage(dir, "flake.lock")
}

fn nonce() -> u64 {
    std::hash::BuildHasher::hash_one(&std::hash::RandomState::new(), std::process::id())
}

fn replace(path: &Path, text: &str, mode: u32) -> std::io::Result<()> {
    let parent = path.parent().unwrap();
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(parent)?;
    let temp = parent.join(format!("nxf-write-{:x}", nonce()));
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(&temp)?
        .write_all(text.as_bytes())?;
    fs::rename(temp, path)
}

/// Bootstrap a previously unmanaged flake on the candidate only.
pub fn ensure_input(dir: &Path) -> Result<(), String> {
    tracked(dir)?;
    let file = checked(dir, "flake.nix")?;
    if dir.join("flake.lock").is_symlink() {
        return Err("Refusing symlink flake.lock".into());
    }
    exclude_secrets(dir)?;
    if managed(dir)? {
        return verify_input(dir);
    }
    flake::write_lock(dir)?;
    if managed(dir)? {
        verify_input(dir)?;
        return stage(dir, "flake.lock");
    }
    let mut text = fs::read_to_string(&file).map_err(|e| e.to_string())?;
    insert_input(&mut text)?;
    replace(&file, &text, 0o600).map_err(|e| e.to_string())?;
    stage(dir, "flake.nix")?;
    reconcile(dir)
}

fn exclude_secrets(dir: &Path) -> Result<(), String> {
    let exclude = dir.join(".git/info/exclude");
    if [".git", ".git/info", ".git/info/exclude"]
        .iter()
        .any(|p| dir.join(p).is_symlink())
    {
        return Err("Refusing symlink in Git metadata".into());
    }
    if !fs::read_to_string(&exclude)
        .unwrap_or_default()
        .lines()
        .any(|l| l == "/secrets/")
    {
        fs::create_dir_all(dir.join(".git/info")).map_err(|e| e.to_string())?;
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(exclude)
            .and_then(|mut f| writeln!(f, "\n/secrets/"))
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn insert_input(text: &mut String) -> Result<(), String> {
    let mut start = text.trim_start();
    loop {
        if start.starts_with('#') {
            start = start
                .split_once('\n')
                .ok_or("Missing flake body")?
                .1
                .trim_start();
        } else if start.starts_with("/*") {
            start = start
                .split_once("*/")
                .ok_or("Unclosed flake comment")?
                .1
                .trim_start();
        } else {
            break;
        }
    }
    if !start.starts_with('{') {
        return Err("Cannot insert the nxf input into this flake expression".into());
    }
    text.insert_str(
        text.len() - start.len() + 1,
        &format!("\n  inputs.nxf.url = {};\n", json!(input_url())),
    );
    Ok(())
}

fn header(line: &str) -> Option<&str> {
    line.strip_prefix("-- ")?.strip_suffix(" --")
}

pub(crate) fn archive(response: &Value) -> Result<String, String> {
    let mut text = String::new();
    for file in files(response)? {
        let name = file["path"].as_str().ok_or("Missing path")?;
        validate(name)?;
        let content = file["content"].as_str().ok_or("Missing content")?;
        if content.lines().any(|l| header(l).is_some()) {
            return Err(format!("{name} contains a txtar separator"));
        }
        text.push_str(&format!("-- {name}#{} --\n", sha(content)));
        text.push_str(content);
        if !content.ends_with('\n') && !content.is_empty() {
            text.push('\n');
        }
    }
    Ok(text)
}

pub(crate) fn submission(
    response: Option<&Value>,
    text: &str,
    force: bool,
) -> Result<Value, String> {
    let mut original = BTreeMap::new();
    if let Some(response) = response {
        for file in files(response)? {
            original.insert(file["path"].as_str().ok_or("Missing path")?, file);
        }
    }
    let mut sections = Vec::new();
    let mut body = String::new();
    let mut title = None;
    for line in text.split_inclusive('\n') {
        if let Some(next) = header(line.trim_end_matches(['\r', '\n'])) {
            if let Some(prev) = title.replace(next) {
                sections.push((prev, std::mem::take(&mut body)));
            } else if !body.trim().is_empty() {
                return Err("Unexpected text before the first file".into());
            }
            body.clear();
        } else {
            body.push_str(line);
        }
    }
    sections.push((title.ok_or("Empty edit")?, body));
    let mut changes = Vec::new();
    for (title, mut content) in sections {
        let (name, hash) = title
            .split_once('#')
            .map_or((title, None), |(path, hash)| (path, Some(hash)));
        validate(name)?;
        let base = original.remove(name);
        if response.is_some() {
            let expected = base.and_then(|file| file["sha"].as_str());
            if hash != expected {
                return Err(format!("Keep the original SHA for {name}"));
            }
        }
        if let (Some(hash), Some(unpadded)) = (hash, content.strip_suffix('\n')) {
            if !unpadded.ends_with('\n') && sha(unpadded) == hash {
                content.pop();
            }
        }
        changes.push(json!({"path":name,"sha":hash,"content":content}));
    }
    for (name, file) in original {
        changes.push(json!({"path":name,"sha":file["sha"],"content":null}));
    }
    Ok(json!({"op":"edit","files":changes,"force":force}))
}

/// Keep the private document on failure so a conflicting edit is recoverable.
pub fn interactive(
    secrets: Vec<String>,
    force: bool,
    call: impl Fn(&Value) -> Result<Value, String>,
) -> Result<Value, String> {
    let response = call(&json!({"op":"read","secrets":secrets}))?;
    let text = archive(&response)?;
    let editor = env::text(env::EDITOR)
        .filter(|s| !s.is_empty())
        .ok_or("Set EDITOR to edit the machine flake")?;
    let dir = env::temp_dir().join(format!("nxf-edit-{:x}", nonce()));
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&dir)
        .map_err(|e| e.to_string())?;
    let path = dir.join("flake.txtar");
    let edit = || {
        fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&path)
            .and_then(|mut f| f.write_all(text.as_bytes()))
            .map_err(|e| e.to_string())?;
        process::interactive(
            Command::new("sh")
                .arg("-c")
                .arg(format!("exec {editor} \"$1\""))
                .arg("nxf-edit")
                .arg(&path),
        )?;
        let edited = fs::read_to_string(&path).map_err(|e| e.to_string())?;
        if edited == text {
            return Ok(json!({"changed":false}));
        }
        call(&submission(Some(&response), &edited, force)?)
    };
    let result = edit().map_err(|e| format!("{e}\nEdit kept at {}", path.display()))?;
    fs::remove_dir_all(&dir).map_err(|e| format!("Remove {}: {e}", dir.display()))?;
    Ok(result)
}

fn files(request: &Value) -> Result<&Vec<Value>, String> {
    request["files"]
        .as_array()
        .ok_or_else(|| "Expected a list of files".into())
}

/// Check the entire request before modifying the private candidate.
pub fn apply(dir: &Path, request: &Value) -> Result<bool, String> {
    let known = tracked(dir)?;
    if dir.join("flake.lock").is_symlink() {
        return Err("Refusing symlink flake.lock".into());
    }
    let mut seen = BTreeSet::new();
    let mut conflicts = Vec::new();
    let mut changes = Vec::new();
    for file in files(request)? {
        let name = file["path"].as_str().ok_or("Missing file path")?;
        let path = checked(dir, name)?;
        if !seen.insert(name) {
            return Err(format!("Duplicate path {name}"));
        }
        let secret = name.starts_with("secrets/");
        let base = match &file["sha"] {
            Value::Null => None,
            Value::String(s) if s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()) => {
                Some(s.as_str())
            }
            _ => return Err(format!("Invalid SHA for {name}")),
        };
        let content = match file.get("content") {
            Some(Value::String(s)) => Some(s.as_str()),
            Some(Value::Null) if base.is_some() && name != "flake.nix" => None,
            _ => return Err(format!("Invalid content for {name}")),
        };
        let exists = path.try_exists().map_err(|e| e.to_string())?;
        if exists && (!path.is_file() || (!secret && !known.contains(name))) {
            return Err(format!("Cannot edit unmanaged path {name}"));
        }
        if let Some(base) = base {
            if content.is_some_and(|s| sha(s) == base) {
                continue;
            }
            let current = if exists {
                Some(fs::read_to_string(&path).map_err(|e| format!("{name}: {e}"))?)
            } else {
                None
            };
            if current.as_deref() == content {
                continue;
            }
            if !current.is_some_and(|s| sha(&s) == base) {
                conflicts.push(name);
                continue;
            }
        } else if exists && !(secret && request["force"] == true) {
            if !secret && fs::read_to_string(&path).ok().as_deref() == content {
                continue;
            }
            conflicts.push(name);
            continue;
        }
        changes.push((name, path, content, secret, exists));
    }
    if !conflicts.is_empty() {
        return Err(format!("Edit conflict: {}", conflicts.join(", ")));
    }
    let secrets_changed = changes.iter().any(|change| change.3);
    for (name, path, content, secret, exists) in changes {
        let write = || -> std::io::Result<()> {
            let mode = if secret || !exists {
                0o600
            } else {
                path.metadata()?.permissions().mode() & 0o777
            };
            if let Some(text) = content {
                replace(&path, text, mode)?;
            } else {
                fs::remove_file(&path)?;
            }
            Ok(())
        };
        write().map_err(|e| format!("{name}: {e}"))?;
        if !secret {
            stage(dir, name)?;
        }
    }
    if managed(dir)? {
        exclude_secrets(dir)?;
        reconcile(dir)?;
    } else {
        ensure_input(dir)?;
    }
    Ok(secrets_changed)
}
