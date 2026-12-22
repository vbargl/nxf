//! Founding a machine flake: nxf does the mechanics, a template supplies the
//! content. The files of the template have no meaning to nxf.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::client::doctor::{self, Check, Level};
use crate::platform::{flake, git, process};
use crate::terminal::output;

/// The module file every founded flake gets. `nix/templates/generate.nix` generates
/// it from the options of the NixOS module, and a flake check compares them.
pub const MODULE: &str = include_str!("../../nix/templates/nxf.nix");
const MODULE_FILE: &str = "nxf.nix";

pub struct Options {
    pub dir: Option<PathBuf>,
    pub template: String,
    pub hardware: bool,
    /// A directory whose content is laid over the unpacked template.
    pub files: Option<PathBuf>,
}

/// A template in a local directory is named relative to where nxf was called.
fn absolute(template: &str) -> String {
    let (flake, name) = match template.split_once('#') {
        Some((flake, name)) => (flake, Some(name)),
        None => (template, None),
    };
    let local = flake == "." || flake.starts_with("./") || flake.starts_with("../");
    let flake = match std::path::absolute(flake) {
        Ok(path) if local => path.to_string_lossy().into_owned(),
        _ => flake.to_string(),
    };
    match name {
        Some(name) => format!("{flake}#{name}"),
        None => flake,
    }
}

fn hardware(dir: &Path) -> Result<(), String> {
    let output = process::run(
        Command::new("nixos-generate-config")
            // The flake describes the file systems; the disks may not be partitioned yet.
            .args(["--show-hardware-config", "--no-filesystems"]),
    )?;
    std::fs::write(dir.join("hardware.nix"), output.stdout)
        .map_err(|err| format!("cannot write hardware.nix: {err}"))
}

/// Whether the configuration imports the nxf module. Keeping the `nxf` input
/// in the flake is up to its owner; this only says whether it is there.
fn module(dir: &Path, host: &str) -> Check {
    match flake::uses_module(dir, host) {
        Ok(true) => doctor::check(
            Level::Ok,
            "module",
            format!("nixosConfigurations.{host} imports the nxf module"),
        ),
        Ok(false) => doctor::check(
            Level::Warn,
            "module",
            format!(
                "nixosConfigurations.{host} does not import the nxf module, so {MODULE_FILE} has no effect; \
                 add `inputs.nxf.url = \"github:vbargl/nxf\";` to flake.nix and \
                 `nxf.nixosModules.default` and `./{MODULE_FILE}` to its modules"
            ),
        ),
        Err(_) => doctor::check(
            Level::Warn,
            "module",
            format!("cannot evaluate nixosConfigurations.{host}, so the nxf module was not looked for"),
        ),
    }
}

/// The directory `nxf init` founds the flake in: the one given, or the checkout
/// nxf would use.
pub fn directory(dir: Option<&Path>) -> Result<PathBuf, String> {
    match dir {
        Some(dir) => std::path::absolute(dir).map_err(|err| format!("{}: {err}", dir.display())),
        None => Ok(flake::location().dir),
    }
}

pub fn run(options: &Options) -> Result<(), String> {
    let dir = directory(options.dir.as_deref())?;
    // Checked before the first write: a failure must leave nothing behind.
    if let Some(files) = options.files.as_ref().filter(|files| !files.is_dir()) {
        return Err(format!("{} is not a directory", files.display()));
    }
    let shown = dir.display();
    let empty = match std::fs::read_dir(&dir) {
        Ok(mut entries) => entries.next().is_none(),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => true,
        Err(err) => return Err(format!("cannot read {shown}: {err}")),
    };
    if !empty {
        return Err(format!(
            "{shown} is not empty; nxf init only founds a new machine flake."
        ));
    }
    std::fs::create_dir_all(&dir).map_err(|err| format!("cannot create {shown}: {err}"))?;

    output::start("Founding the machine flake");
    output::fact("Directory", &dir.to_string_lossy());
    let template = absolute(&options.template);
    flake::unpack(&dir, &template).map_err(|err| {
        format!(
            "cannot unpack the template {template}:\n{}",
            process::cause_first(&err)
        )
    })?;
    output::fact("Template", &template);
    if options.hardware {
        hardware(&dir)?;
        output::fact("Hardware", "hardware.nix from nixos-generate-config");
    }
    if let Some(files) = &options.files {
        // The machine's own values: laid over the template, never read by nxf.
        process::run(
            Command::new("cp")
                .args(["--recursive", "--no-target-directory"])
                .arg(files)
                .arg(&dir),
        )
        .map_err(|err| format!("cannot copy {} into the flake\n{err}", files.display()))?;
        output::fact("Files", &files.to_string_lossy());
    }
    let module_file = dir.join(MODULE_FILE);
    if module_file.exists() {
        output::fact("Module", &format!("{MODULE_FILE} of the template is kept"));
    } else {
        std::fs::write(&module_file, MODULE)
            .map_err(|err| format!("cannot write {}: {err}", module_file.display()))?;
        output::fact("Module", &format!("{MODULE_FILE} with the options of nxf"));
    }

    git::init(&dir)?;
    if git::identity(&dir).is_none() {
        // No e-mail: the commits stay on the machine.
        git::set_identity(&dir, "nxf", "")?;
    }
    // Nix reads only tracked files of a Git flake.
    git::commit_all(&dir, "Found the machine flake")?;
    flake::write_lock(&dir).map_err(|err| {
        format!("cannot lock the inputs; {shown} is kept without a flake.lock, remove it before another try:\n{err}")
    })?;
    if git::clean_tree(&dir).is_none() {
        git::commit_all(&dir, "flake.lock: lock the inputs")?;
    }
    output::fact("Commit", &git::commit_line(&dir, "HEAD"));

    output::section("Checks", "");
    let location = flake::Location {
        dir: dir.clone(),
        source: "nxf init",
    };
    let mut checks = vec![doctor::tools()];
    checks.extend(doctor::checkout(&location));
    if checks.iter().all(|check| check.level != Level::Fail) {
        if let Ok(configuration) = flake::configuration(&dir) {
            checks.push(module(&dir, &configuration));
        }
    }
    doctor::print(&checks);
    // The flake is founded whatever the checks say; they say what is left to do.
    output::success("Machine flake founded");
    match doctor::verdict(&checks) {
        Ok(passed) => output::effect(&format!("{passed}.")),
        Err(failed) => output::attention(&format!("{failed}; fix this before the first build.")),
    }
    Ok(())
}
