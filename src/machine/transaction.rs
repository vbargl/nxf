//! Serialized publication of machine flakes and recovery of trial activations.
use std::fs::{self, File};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{json, Value};

use crate::machine::edit;
use crate::platform::{flake, git, nixos, process, state, time};
use crate::updates::{health, hold};

const JOURNAL: &str = "transaction.json";
const PREVIOUS: &str = "previous.json";

fn io(err: std::io::Error) -> String {
    err.to_string()
}

fn load(name: &str) -> Result<Option<Value>, String> {
    match fs::read(state::updater_dir().join(name)) {
        Ok(data) => serde_json::from_slice(&data)
            .map(Some)
            .map_err(|e| format!("{name}: {e}")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io(e)),
    }
}

fn save(name: &str, data: &Value) -> Result<(), String> {
    let dir = state::updater_dir();
    let file = dir.join(name);
    let temp = dir.join(format!("{name}.new"));
    let mut output = File::options()
        .create(true)
        .truncate(true)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&temp)
        .map_err(io)?;
    serde_json::to_writer(&mut output, data).map_err(|e| e.to_string())?;
    output.sync_all().map_err(io)?;
    fs::rename(temp, file).map_err(io)?;
    File::open(dir).and_then(|d| d.sync_all()).map_err(io)
}

fn field<'a>(data: &'a Value, key: &str) -> Result<&'a str, String> {
    data[key]
        .as_str()
        .ok_or_else(|| format!("Missing or invalid {key}"))
}

fn report(data: &Value) -> Value {
    let message = if data["phase"] == "trial" {
        let deadline = data["deadline"].as_u64().unwrap_or_default();
        format!("Testing {}. Run nxf upgrade before {}:{:02} to confirm or the previous system will be restored.",
            data["revision"].as_str().unwrap_or_default(),time::shown(deadline),deadline % 60)
    } else {
        "Machine operation in progress".to_owned()
    };
    json!({"phase":data["phase"], "path":data["path"], "revision":data["revision"],
        "previous":data["previous"], "deadline":data["deadline"], "message":message})
}

pub fn pending() -> Result<Option<Value>, String> {
    Ok(load(JOURNAL)?.as_ref().map(report))
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let result = process::run(Command::new("git").current_dir(dir).args(args))?;
    Ok(String::from_utf8_lossy(&result.stdout).trim().to_owned())
}

fn check_secrets(dir: &Path, revision: &str) -> Result<(), String> {
    if !git(dir, &["ls-tree", revision, "--", "secrets"])?.is_empty() {
        return Err("Move secrets outside Git before managing this flake".into());
    }
    Ok(())
}

fn verify_checkout(dir: &Path, generation: &Value) -> Result<state::Tree, String> {
    let tree = git::clean_tree(dir).ok_or("The retained checkout has uncommitted changes")?;
    if git::head(dir)? != field(generation, "revision")? {
        return Err("The retained checkout no longer matches the recorded revision".into());
    }
    Ok(tree)
}

fn verify_root(generation: &Value) -> Result<(), String> {
    let name = field(generation, "root")?;
    if !matches!(name, "retained-a" | "retained-b" | "trial-system")
        || fs::canonicalize(state::updater_dir().join(name)).map_err(io)?
            != Path::new(field(generation, "path")?)
    {
        return Err("Retained system root does not match the recorded generation".into());
    }
    Ok(())
}

/// Reconstruct an unknown generation only in the isolated copy.
fn verify_build(dir: &Path, generation: &Value) -> Result<bool, String> {
    let tree = verify_checkout(dir, generation)?;
    let system = Path::new(field(generation, "path")?);
    let recorded = state::remembered().into_iter().find(|r| r.tree == tree);
    let built = match recorded {
        Some(record) => record.system,
        None => {
            let built = nixos::build(dir, &flake::configuration(dir)?)?;
            verify_checkout(dir, generation)?;
            if built == system {
                state::remember(&tree, system);
            }
            built
        }
    };
    Ok(built == system)
}

fn verify_original(dir: &Path, generation: &Value) -> Result<(), String> {
    if !verify_build(dir, generation)? || nixos::running() != Path::new(field(generation, "path")?)
    {
        return Err("The running system does not match the confirmed checkout".into());
    }
    Ok(())
}

fn root(name: &str, path: &Path) -> Result<(), String> {
    if !path.starts_with("/nix/store") || !path.is_dir() {
        return Err(format!("Invalid system path {}", path.display()));
    }
    process::run(
        Command::new("nix")
            .arg("build")
            .arg(path)
            .arg("--out-link")
            .arg(state::updater_dir().join(name)),
    )?;
    Ok(())
}

fn boot_id() -> Result<String, String> {
    fs::read_to_string("/proc/sys/kernel/random/boot_id").map_err(io)
}

struct Checkout {
    live: PathBuf,
    parent: PathBuf,
    elevated: bool,
}

impl Checkout {
    fn open() -> Result<Self, String> {
        let live = flake::checkout()?;
        if !live.is_absolute()
            || live.is_symlink()
            || !live.join(".git").is_dir()
            || live.join(".git").is_symlink()
        {
            return Err(
                "A managed flake needs its own Git directory and an absolute checkout path".into(),
            );
        }
        let parent = live.parent().ok_or("Missing checkout parent")?.to_owned();
        let elevated = !state::writable_directory(&parent);
        Ok(Self {
            live,
            parent,
            elevated,
        })
    }

    fn command(&self, name: &str) -> Command {
        if self.elevated {
            let mut cmd = Command::new("sudo");
            cmd.args(["-n", "--", name]);
            cmd
        } else {
            Command::new(name)
        }
    }

    fn stage(&self, data: &Value) -> Result<PathBuf, String> {
        let name = field(data, "stage")?;
        if data["checkout"] != self.live.to_string_lossy().as_ref()
            || !name.starts_with("nxf-stage.")
            || name.contains('/')
        {
            return Err("Transaction belongs to another checkout".into());
        }
        Ok(self.parent.join(name))
    }

    fn cleanup(&self, data: &Value) -> Result<(), String> {
        let stage = self.stage(data)?;
        // After this point recovery must not depend on either temporary root.
        if data["phase"] != "cleaning" {
            let mut finalizing = data.clone();
            finalizing["phase"] = json!("cleaning");
            save(JOURNAL, &finalizing)?;
        }
        process::run(
            self.command("rm")
                .args(["-rf", "--one-file-system", "--"])
                .arg(stage),
        )?;
        let dir = state::updater_dir();
        let previous = load(PREVIOUS)?.unwrap_or_default();
        for name in ["trial-system", "retained-a", "retained-b"] {
            if previous["root"] == name {
                continue;
            }
            match fs::remove_file(dir.join(name)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(io(e)),
                _ => {}
            }
        }
        fs::remove_file(dir.join(JOURNAL)).map_err(io)?;
        File::open(dir).and_then(|d| d.sync_all()).map_err(io)
    }

    fn prepare(&self) -> Result<Value, String> {
        if git::clean_tree(&self.live).is_none() {
            return Err("The checkout has uncommitted changes".into());
        }
        let revision = git(&self.live, &["rev-parse", "HEAD"])?;
        check_secrets(&self.live, &revision)?;
        let system = nixos::running();
        // Keep the earlier rollback target rooted until its replacement is durable.
        let slot = if load(PREVIOUS)?.unwrap_or_default()["root"] == "retained-a" {
            "retained-b"
        } else {
            "retained-a"
        };
        let boot = boot_id()?;
        let output = process::run(
            self.command("mktemp")
                .current_dir(&self.parent)
                .args(["-d", "nxf-stage.XXXXXXXXXX"]),
        )?;
        let name = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        let data = json!({"phase":"preparing","stage":name,"checkout":self.live,
            "boot":boot,"previous":{"path":system,"revision":revision,"root":slot}});
        save(JOURNAL, &data)?;
        Ok(data)
    }

    fn build(
        &self,
        data: &mut Value,
        request: &Value,
        failures: Option<&mut Vec<Value>>,
    ) -> Result<Option<String>, String> {
        let automatic = failures.is_some();
        let stage = self.stage(data)?;
        if self.elevated {
            process::run(
                self.command("chown")
                    .arg("--reference")
                    .arg(&self.live)
                    .arg(&stage),
            )?;
        }
        let dir = stage.join("flake");
        process::run(
            self.command("cp")
                .args(["-a", "--"])
                .arg(&self.live)
                .arg(&dir),
        )?;
        if Path::new(&git(&dir, &["rev-parse", "--show-toplevel"])?) != dir {
            return Err("The staged Git repository points outside the candidate".into());
        }
        root(
            field(&data["previous"], "root")?,
            Path::new(field(&data["previous"], "path")?),
        )?;
        verify_original(&dir, &data["previous"])?;
        let mut secret_change = false;
        let system = match field(request, "op")? {
            "rollback" => {
                let previous = load(PREVIOUS)?.ok_or("No confirmed generation to roll back to")?;
                let revision = field(&previous, "revision")?;
                verify_root(&previous)?;
                if git(&dir, &["rev-parse", "refs/nxf/previous"])? != revision {
                    return Err(
                        "Retained rollback revision does not match its Git reference".into(),
                    );
                }
                check_secrets(&dir, revision)?;
                git(&dir, &["reset", "--hard", revision])?;
                if !verify_build(&dir, &previous)? {
                    return Err("Rollback revision and system disagree".into());
                }
                PathBuf::from(field(&previous, "path")?)
            }
            op => {
                if op == "edit" {
                    secret_change = edit::apply(&dir, request)?;
                } else {
                    edit::ensure_input(&dir)?;
                    let inputs: Vec<String> = serde_json::from_value(
                        request.get("inputs").cloned().unwrap_or_else(|| json!([])),
                    )
                    .map_err(|e| e.to_string())?;
                    if inputs
                        .iter()
                        .any(|name| name.starts_with('-') || name.is_empty())
                    {
                        return Err("Invalid input name".into());
                    }
                    if let Some(failures) = failures {
                        let lock = dir.join("flake.lock");
                        for input in inputs {
                            let before = fs::read_to_string(&lock).map_err(io)?;
                            if let Err(reason) =
                                flake::update(&dir, std::slice::from_ref(&input), false)
                            {
                                process::write_atomic(&lock, &before).map_err(io)?;
                                failures.push(json!({"input":input,"reason":reason}));
                            }
                        }
                    } else {
                        flake::update(&dir, &inputs, false)?;
                    }
                    edit::verify_input(&dir)?;
                }
                git(&dir, &["add", "--", "flake.lock"])?;
                if !git(&dir, &["ls-files", "--", "secrets"])?.is_empty() {
                    return Err("Secrets must stay outside Git".into());
                }
                if !git(&dir, &["diff", "--cached", "--name-only"])?.is_empty() {
                    git(&dir, &["commit", "--quiet", "-m", &format!("nxf {op}")])?;
                }
                if !secret_change && git::head(&dir)? == field(&data["previous"], "revision")? {
                    return Ok(Some("the confirmed revision is already running".into()));
                }
                if automatic {
                    let tree = git::clean_tree(&dir).ok_or("Candidate is dirty")?;
                    if let Some(reason) = state::bad(&tree) {
                        return Ok(Some(format!("this revision failed its health check ({reason}); waiting for a newer one")));
                    }
                }
                let configuration = flake::configuration(&dir)?;
                nixos::build(&dir, &configuration)?
            }
        };
        root("trial-system", &system)?;
        if git::clean_tree(&dir).is_none() {
            return Err("Candidate changed during build".into());
        }
        data["path"] = json!(system);
        data["root"] = json!("trial-system");
        data["revision"] = json!(git::head(&dir)?);
        if data["revision"] != data["previous"]["revision"] {
            git(
                &dir,
                &[
                    "update-ref",
                    "refs/nxf/previous",
                    field(&data["previous"], "revision")?,
                ],
            )?;
        }
        data["inode"] = json!(fs::metadata(&dir).map_err(io)?.ino());
        process::run(Command::new("sync").arg("-f").arg(&dir))?;
        Ok(None)
    }

    fn publish(&self, data: &Value, candidate: bool) -> Result<(), String> {
        let stage = self.stage(data)?.join("flake");
        let live_is_candidate = data["inode"] == fs::metadata(&self.live).map_err(io)?.ino();
        if live_is_candidate != candidate {
            if candidate && data["inode"] != fs::metadata(&stage).map_err(io)?.ino() {
                return Err("The retained candidate is missing".into());
            }
            process::run(
                self.command("mv")
                    .args(["--exchange", "--no-copy", "-T", "--"])
                    .arg(&stage)
                    .arg(&self.live),
            )?;
        }
        process::run(Command::new("sync").arg("-f").arg(&self.live))?;
        Ok(())
    }

    fn confirm(&self, data: &mut Value) -> Result<Value, String> {
        let system = Path::new(field(data, "path")?).to_owned();
        let stage = self.stage(data)?.join("flake");
        let published = data["inode"] == fs::metadata(&self.live).map_err(io)?.ino();
        let candidate = if published { &self.live } else { &stage };
        if data["inode"] != fs::metadata(candidate).map_err(io)?.ino() {
            return Err("The retained candidate was replaced".into());
        }
        verify_checkout(candidate, data)?;
        verify_root(data)?;
        if !published {
            verify_checkout(&self.live, &data["previous"])?;
        }
        if data["phase"] != "confirming" && nixos::running() != system {
            return Err("The tested candidate is no longer running".into());
        }
        data["phase"] = json!("confirming");
        save(JOURNAL, data)?;
        // The decision survives reboot even if the boot default had not changed.
        if nixos::running() != system {
            nixos::activate("test", &system)?;
            if nixos::running() != system {
                return Err("Failed to reactivate the retained system".into());
            }
        }
        nixos::activate("boot", &system)?;
        self.publish(data, true)?;
        let tree = verify_checkout(&self.live, data)?;
        state::remember(&tree, &system);
        if data["revision"] != data["previous"]["revision"] {
            save(PREVIOUS, &data["previous"])?;
        }
        self.cleanup(data)?;
        Ok(json!({"confirmed":true,"path":system,"revision":data["revision"]}))
    }

    fn revert(&self, data: &Value) -> Result<Value, String> {
        verify_root(&data["previous"])?;
        if data["edit"] == true {
            self.publish(data, false)?;
        }
        if data["boot"] == boot_id()? {
            nixos::activate("test", Path::new(field(&data["previous"], "path")?))?;
        }
        verify_checkout(&self.live, &data["previous"])?;
        if nixos::running() != Path::new(field(&data["previous"], "path")?) {
            return Err("The previous system is not running".into());
        }
        self.cleanup(data)?;
        Ok(json!({"reverted":true,"revision":data["previous"]["revision"]}))
    }
}

fn plain_upgrade(request: &Value) -> bool {
    request["op"] == "upgrade"
        && request["fleet"] != true
        && request["timeout"].is_null()
        && (request.get("inputs").is_none()
            || request["inputs"].as_array().is_some_and(Vec::is_empty))
}

fn locked(request: &Value, failures: Option<&mut Vec<Value>>) -> Result<Value, String> {
    let automatic = failures.is_some();
    let op = field(request, "op")?;
    let journal = load(JOURNAL)?;
    if op == "recover" && journal.is_none() {
        return Ok(json!({"idle":true}));
    }
    let checkout = Checkout::open()?;
    let confirmation = plain_upgrade(request) && !automatic;
    if let Some(mut data) = journal {
        checkout.stage(&data)?;
        match field(&data, "phase")? {
            "confirming" => {
                let result = checkout.confirm(&mut data)?;
                if op == "recover" || confirmation {
                    return Ok(result);
                }
            }
            "cleaning" => {
                checkout.cleanup(&data)?;
                return if op == "recover" {
                    Ok(json!({"cleaned":true}))
                } else {
                    Err("Finished interrupted cleanup. Check nxf status and retry.".into())
                };
            }
            "preparing" => {
                checkout.cleanup(&data)?;
                return if op == "recover" {
                    Ok(json!({"discarded":true}))
                } else {
                    Err("Discarded interrupted preparation. Retry the request.".into())
                };
            }
            "testing" => {
                let restored = checkout.revert(&data)?;
                return if op == "recover" {
                    Ok(restored)
                } else {
                    Err("Reverted interrupted activation. Retry the request.".into())
                };
            }
            "trial" => {
                let expired =
                    time::now() >= data["deadline"].as_u64().ok_or("Invalid trial deadline")?;
                if expired || data["boot"] != boot_id()? {
                    let restored = checkout.revert(&data)?;
                    return if op == "recover" {
                        Ok(restored)
                    } else {
                        Err("Trial expired. Restored the previous generation.".into())
                    };
                }
                return match op {
                    "recover" => Ok(report(&data)),
                    "rollback" => checkout.revert(&data),
                    "upgrade" if confirmation => checkout.confirm(&mut data),
                    "read" => edit::read(&checkout.live, request),
                    _ => Err("Waiting for trial confirmation".into()),
                };
            }
            _ => return Err("Invalid transaction phase".into()),
        }
    }
    match op {
        "read" => return edit::read(&checkout.live, request),
        "upgrade" | "edit" | "rollback" => {}
        _ => return Err(format!("Unknown operation {op}")),
    }
    let timeout = match &request["timeout"] {
        Value::Null => None,
        value if op == "upgrade" => Some(
            value
                .as_u64()
                .filter(|s| *s > 0 && *s <= u32::MAX as u64)
                .ok_or("Invalid trial timeout")?,
        ),
        _ => return Err("Only upgrades support a trial".into()),
    };
    let mut data = checkout.prepare()?;
    match checkout.build(&mut data, request, failures) {
        Ok(None) => {}
        other => {
            checkout.cleanup(&data)?;
            return other.map(|reason| {
                if automatic {
                    json!({"skipped":reason})
                } else {
                    json!({"unchanged":true,"revision":data["previous"]["revision"],"message":reason})
                }
            });
        }
    }
    data["phase"] = json!("testing");
    data["edit"] = json!(op == "edit");
    save(JOURNAL, &data)?;
    // Services starting during activation must see the submitted runtime secrets.
    if op == "edit" {
        if let Err(error) = checkout.publish(&data, true) {
            checkout.revert(&data)?;
            return Err(error);
        }
    }
    if let Err(error) = nixos::activate("test", Path::new(field(&data, "path")?)) {
        checkout
            .revert(&data)
            .map_err(|why| format!("{error}\nReactivation failed: {why}"))?;
        return Err(error);
    }
    if nixos::running() != Path::new(field(&data, "path")?) {
        checkout.revert(&data)?;
        return Err("The tested candidate did not become the running system".into());
    }
    if automatic {
        match health::check() {
            health::Health::Unchecked => {}
            health::Health::Healthy => {
                let mut result = checkout.confirm(&mut data)?;
                result["health"] = json!("done");
                return Ok(result);
            }
            health::Health::Unhealthy(reason) => {
                let mut details = vec![reason.clone()];
                let tree = git::clean_tree(&checkout.stage(&data)?.join("flake"));
                if let Err(err) = tree
                    .ok_or("Cannot identify the unhealthy tree".to_string())
                    .and_then(|tree| state::mark_bad(&tree, &reason))
                {
                    details.push(err);
                }
                details.push(match checkout.revert(&data) {
                    Ok(_) => "Returned to the previous system.".into(),
                    Err(err) => format!("Reactivation failed: {err}"),
                });
                return Ok(json!({"health":"failed","details":details}));
            }
        }
    }
    if let Some(seconds) = timeout {
        data["phase"] = json!("trial");
        data["deadline"] = json!(time::now() + seconds);
        save(JOURNAL, &data)?;
        Ok(report(&data))
    } else {
        checkout.confirm(&mut data)
    }
}

/// A queued writer validates its submitted base only after taking the machine lock.
pub fn execute(request: &Value) -> Result<Value, String> {
    let observed = if plain_upgrade(request) {
        observed_trial()?
    } else {
        None
    };
    let _lock = state::wait_lock()?;
    if plain_upgrade(request) && observed != observed_trial()? {
        return Err("The pending trial changed while waiting. Check nxf status.".into());
    }
    locked(request, None)
}

fn observed_trial() -> Result<Option<String>, String> {
    load(JOURNAL)?
        .filter(|data| data["phase"] == "trial" || data["phase"] == "confirming")
        .map(|data| field(&data, "stage").map(str::to_owned))
        .transpose()
}

pub fn automatic(inputs: Option<Vec<String>>) -> Result<Value, String> {
    let Some(_lock) = state::run_lock()? else {
        return Ok(json!({"skipped":"another run is going on"}));
    };
    automatic_locked(inputs)
}

/// The caller holds the machine lock across strategy selection and execution.
pub fn automatic_locked(inputs: Option<Vec<String>>) -> Result<Value, String> {
    if pending()?.is_some() {
        return Ok(json!({"skipped":"waiting for trial confirmation"}));
    }
    if let Some(hold) = hold::active() {
        return Ok(json!({"skipped":hold.describe()}));
    }
    if inputs.as_ref().is_some_and(Vec::is_empty) {
        return Ok(json!({"skipped":"no inputs selected"}));
    }
    let inputs = match inputs {
        Some(names) => names,
        None => flake::root_inputs(&flake::lock(&flake::checkout()?)?),
    };
    let mut failures = Vec::new();
    let mut result = locked(
        &json!({"op":"upgrade","inputs":inputs}),
        Some(&mut failures),
    )?;
    result["failures"] = Value::Array(failures);
    Ok(result)
}
