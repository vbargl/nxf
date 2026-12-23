//! Bringing every machine of a hosts file to the same state: installed by
//! nxf. A machine that already is stays untouched, so the command can be
//! repeated. Any other machine is started into a NixOS installer and
//! installed there with `nxf init` and `nxf install`.

use std::io::{BufRead, BufReader, IsTerminal, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::platform::{env, process, state};
use crate::provision::hosts::Host;
use crate::provision::ssh::{self, quoted, Link, Trust};
use crate::terminal::output::{self, Mark};
use crate::terminal::text::{last_line, plain};
use crate::updates::results::{self, Installation, Machine, Refusal, State};

/// Where the machine flake is founded on a machine, and where its files are sent.
const MACHINE_DIR: &str = "/tmp/nxf-machine";
const FILES_DIR: &str = "/tmp/nxf-files";

/// The installer image nxf starts on a machine that runs another system.
const KEXEC_URL: &str = "https://github.com/nix-community/nixos-images/releases/download/nixos-25.11/nixos-kexec-installer-noninteractive-{arch}-linux.tar.gz";

pub struct Options {
    pub file: PathBuf,
    pub template: String,
    pub reinstall: Option<String>,
    /// A directory with one directory of files for each machine, by name.
    pub files: Option<PathBuf>,
    pub yes: bool,
    pub kexec_url: Option<String>,
    /// A known_hosts file that gets the host keys of the installed machines.
    pub known_hosts: Option<PathBuf>,
    /// Print the machines and the outcome as JSON on standard output, and the
    /// text on standard error. Nothing is asked, so erasing needs `yes`.
    pub json: bool,
}

/// What a machine is before rollout.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Found {
    /// Installed by nxf, or running nxf: nothing to do.
    Managed,
    /// A NixOS installer, ready to install from.
    Installer,
    /// Another system, with its name. Its disks would be erased.
    Other(String),
    Unreachable(String),
}

/// Says in plain sh what the machine is; sent on standard input, so that no
/// login shell reads it. The installation record or nxf in the system mean
/// managed wherever the root is; nxf on the path alone may be an installer's copy.
const PROBE: &str = r#"
root=$(awk '$2 == "/" { kind = $3 } END { print kind }' /proc/mounts)
installer=no
case $root in tmpfs|rootfs|ramfs) [ -e /etc/NIXOS ] && installer=yes ;; esac
managed=no
if [ -e {record} ] || [ -x /run/current-system/sw/bin/nxf ]; then
    managed=yes
elif [ $installer = no ] && command -v nxf >/dev/null 2>&1; then
    managed=yes
fi
os=$(. /etc/os-release 2>/dev/null; echo "${PRETTY_NAME:-unknown system}")
echo "nxf-probe managed=$managed installer=$installer uid=$(id -u 2>/dev/null || echo unknown) arch=$(uname -m)"
echo "nxf-os $os"
"#;

pub fn probe_script() -> String {
    let record = Path::new(state::UPDATER).join(state::INSTALLED);
    PROBE.replace("{record}", &record.to_string_lossy())
}

pub struct Probe {
    pub found: Found,
    pub arch: String,
    /// The user id the probe ran as, when it told one. Installing needs 0.
    pub user: Option<String>,
}

/// Reads the answer of the probe.
pub fn parse_probe(text: &str) -> Option<Probe> {
    let facts = text
        .lines()
        .find_map(|line| line.strip_prefix("nxf-probe "))?;
    let fact = |name: &str| {
        facts
            .split_whitespace()
            .find_map(|pair| pair.strip_prefix(name)?.strip_prefix('='))
    };
    let os = text
        .lines()
        .find_map(|line| line.strip_prefix("nxf-os "))
        .unwrap_or("unknown system");
    let found = match (fact("managed")?, fact("installer")?) {
        ("yes", _) => Found::Managed,
        (_, "yes") => Found::Installer,
        _ => Found::Other(os.to_string()),
    };
    Some(Probe {
        found,
        arch: fact("arch")?.to_string(),
        user: fact("uid").map(str::to_string),
    })
}

/// Shows the lines of a remote command as they come, and returns them. On a
/// terminal the latest line stays until the next one replaces it; with `echo`
/// every line is kept beneath the heading where there is no terminal.
fn show(reader: impl Read, echo: bool) -> String {
    let mut said = String::new();
    let mut pending = false;
    for line in BufReader::new(reader).lines().map_while(Result::ok) {
        let line = plain(&line);
        if !line.trim().is_empty() {
            output::settle(pending);
            pending = output::pending(line.trim());
            if echo && !pending {
                output::detail(line.trim());
            }
        }
        said.push_str(&line);
        said.push('\n');
    }
    output::settle(pending);
    said
}

/// Runs a remote command and shows its lines. When it fails, its last lines
/// are the error.
fn stream(link: &Link, remote: &str, what: &str, echo: bool) -> Result<String, String> {
    let (mut child, reader) = process::spawn_merged(&mut link.command(remote))?;
    let said = show(reader, echo);
    let status = child.wait().map_err(|err| err.to_string())?;
    if status.success() {
        return Ok(said);
    }
    Err(format!("{what} failed\n{}", process::tail(&said)))
}

/// Runs `nxf install --json` on the machine and reads what it printed on its
/// standard output, while its standard error is shown as it comes. Its
/// refusal is the cause of a failure.
fn installation(link: &Link, remote: &str, echo: bool) -> Result<Installation, String> {
    let (mut child, stdout, stderr) = process::spawn_split(&mut link.command(remote))?;
    let read = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = BufReader::new(stdout).read_to_string(&mut text);
        text
    });
    let said = show(stderr, echo);
    let stdout = read.join().unwrap_or_default();
    let status = child.wait().map_err(|err| err.to_string())?;
    if status.success() {
        return Installation::from_json(&stdout)
            .ok_or_else(|| "The installation did not report the host key".to_string());
    }
    let lines: Vec<String> = match Refusal::from_json(&stdout) {
        Some(refusal) => [refusal.error].into_iter().chain(refusal.details).collect(),
        None => process::tail(&said).lines().map(str::to_string).collect(),
    };
    Err(format!("The installation failed\n{}", lines.join("\n")))
}

fn probe(link: &Link) -> Probe {
    let (ok, stdout, stderr) = link.capture("sh", &probe_script());
    match parse_probe(&stdout) {
        Some(probe) if ok => probe,
        _ => {
            let why = last_line(&plain(&stderr)).unwrap_or_else(|| "no answer".to_string());
            Probe {
                found: Found::Unreachable(why),
                arch: String::new(),
                user: None,
            }
        }
    }
}

/// Waits until the machine is what is expected.
fn wait_for(link: &Link, expected: impl Fn(&Found) -> bool, what: &str) -> Result<(), String> {
    let deadline = Instant::now() + env::seconds(env::ROLLOUT_WAIT, 600);
    loop {
        // Sleeps first: just after the restart the system that was there still answers.
        std::thread::sleep(Duration::from_secs(5));
        let probe = probe(link);
        if expected(&probe.found) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "{what} did not come up in time\nLast seen: {:?}",
                probe.found
            ));
        }
    }
}

/// The package this nxf runs from, which is copied to the machines.
/// NXF_PACKAGE stands in for it when nxf does not run from the store.
fn package() -> Result<PathBuf, String> {
    if let Some(package) = env::var(env::PACKAGE) {
        return Ok(package);
    }
    let exe = std::env::current_exe()
        .and_then(std::fs::canonicalize)
        .map_err(|err| format!("cannot find the nxf program: {err}"))?;
    let mut parts = exe.components();
    let store: PathBuf = parts.by_ref().take(4).collect();
    if store.starts_with("/nix/store") && store.components().count() == 4 {
        Ok(store)
    } else {
        Err(format!(
            "{} is not in the Nix store, so it cannot be copied to the machines\nRun nxf from its package.",
            exe.display()
        ))
    }
}

/// The source of the template as a store path, and the name of the template.
/// The machines get the same source, without a way to the repository.
/// `nix flake prefetch` writes the source to the store; `nix flake metadata`
/// may only name the path it would have there.
pub fn template(reference: &str) -> Result<(PathBuf, String), String> {
    let (flake, name) = reference
        .split_once('#')
        .ok_or("The template must be given as <flake>#<name>")?;
    let output = process::run(Command::new("nix").args(["flake", "prefetch", "--json", flake]))
        .map_err(|err| {
            format!(
                "Cannot read the template {flake}\n{}",
                process::cause_first(&err)
            )
        })?;
    let fetched: Value = serde_json::from_slice(&output.stdout).map_err(|err| err.to_string())?;
    let path = fetched["storePath"]
        .as_str()
        .ok_or("nix flake prefetch gave no store path")?;
    Ok((PathBuf::from(path), name.to_string()))
}

fn copy(link: &Link, paths: &[&Path], stem: &Path) -> Result<(), String> {
    if !matches!(link.trust, Trust::First { .. }) {
        return Err("the machine is already installed".to_string());
    }
    // One file with the keys the link trusts: not every Nix splits NIX_SSHOPTS
    // as a shell does, so no option may need a quote.
    let trusted = stem.with_extension("trusted");
    let mut keys = Vec::new();
    for file in link.trusted() {
        if let Some(known) = ssh::keys_of(&file)? {
            keys.extend(known);
            keys.push(b'\n');
        }
    }
    // For the user alone: it holds a copy of the keys the user knows.
    let mut merged = std::fs::OpenOptions::new();
    merged.write(true).create(true).truncate(true).mode(0o600);
    merged
        .open(&trusted)
        .and_then(|mut file| file.write_all(&keys))
        .map_err(|err| format!("cannot write {}: {err}", trusted.display()))?;
    let mut nix = Command::new("nix");
    nix.args(["copy", "--no-check-sigs", "--to"])
        .arg(format!("ssh-ng://{}", link.host.destination()))
        .args(paths)
        .env("NIX_SSHOPTS", link.options_with(&[trusted]).join(" "));
    output::stream(&mut nix, true, &[])
        .map_err(|err| format!("Copying nxf to the machine failed\n{err}"))
}

/// Sends the files of a machine as a tar stream into a directory there. tar
/// writes into the connection, and the upload fails unless both end well.
fn upload(link: &Link, files: &Path, to: &str) -> Result<(), String> {
    let mut tar_command = Command::new("tar");
    tar_command
        .arg("--create")
        .arg("--directory")
        .arg(files)
        .arg(".")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut tar = tar_command
        .spawn()
        .map_err(|err| process::cannot_run(&tar_command, err))?;
    let archive = tar.stdout.take().ok_or("cannot read from tar")?;
    let mut ssh_command = link.command(&format!(
        "rm -rf {to} && mkdir -p {to} && tar --extract --directory {to}"
    ));
    ssh_command
        .stdin(archive)
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let sent = ssh_command.spawn();
    // The command holds the read end of the archive until it is dropped.
    ssh_command.stdin(Stdio::null());
    let packed = std::thread::spawn(move || tar.wait_with_output());
    let sent = sent.and_then(|child| child.wait_with_output());
    let packed = packed.join().map_err(|_| "cannot wait for tar")?;
    let (packed, sent) = (
        packed.map_err(|err| process::cannot_run(&tar_command, err))?,
        sent.map_err(|err| process::cannot_run(&ssh_command, err))?,
    );
    if !packed.status.success() || !sent.status.success() {
        let said = format!(
            "{}\n{}",
            String::from_utf8_lossy(&packed.stderr).trim(),
            String::from_utf8_lossy(&sent.stderr).trim()
        );
        return Err(format!(
            "Sending the machine's files failed\n{}",
            said.trim()
        ));
    }
    Ok(())
}

struct Installed {
    key: String,
    revision: Option<String>,
}

/// Installs one machine and returns its host key.
fn install(
    host: &Host,
    probe: &Probe,
    options: &Options,
    package: &Path,
    source: &Path,
    name: &str,
    stem: &Path,
) -> Result<Installed, String> {
    let seen = stem.with_extension("seen");
    let link = Link {
        host: host.clone(),
        trust: Trust::First { seen },
    };
    let files = options
        .files
        .as_ref()
        .map(|files| files.join(&host.name))
        .filter(|files| files.is_dir());
    output::line("");
    output::context(&format!("{} · {}", host.name, host.destination()));
    output::phases(0, 4);

    output::start("Starting the installer");
    if probe.found == Found::Installer {
        output::row(Mark::Quiet, "Already in a NixOS installer");
    } else {
        let url = options
            .kexec_url
            .clone()
            .unwrap_or_else(|| KEXEC_URL.to_string())
            .replace("{arch}", &probe.arch);
        let script = format!(
            "set -e\nmkdir -p /root/kexec && cd /root/kexec\nif command -v curl >/dev/null 2>&1; then curl -fsSL {image}; else wget -qO- {image}; fi | tar -xzf -\n{tmpdir}=/root/kexec setsid --wait /root/kexec/kexec/run\n",
            image = quoted(&url),
            tmpdir = env::TMPDIR
        );
        let (ok, stdout, stderr) = link.capture("sh", &script);
        if !ok {
            let said = plain(&format!("{stdout}\n{stderr}"));
            return Err(format!(
                "Starting the installer failed\n{}",
                process::tail(&said)
            ));
        }
        wait_for(&link, |found| *found == Found::Installer, "The installer")?;
        output::row(Mark::Done, "Started from memory");
        output::sub("Image", &url);
    }

    output::start("Founding the machine flake");
    copy(&link, &[package, source], stem)?;
    // What the operator and the file system name is one word each to the machine's shell.
    let nxf = quoted(&format!("{}/bin/nxf", package.display()));
    let template = quoted(&format!("path:{}#{name}", source.display()));
    let mut init = format!(
        "rm -rf {MACHINE_DIR} && {nxf} init {MACHINE_DIR} --template {template} --hardware"
    );
    if let Some(files) = &files {
        upload(&link, files, FILES_DIR)?;
        init.push_str(&format!(" --files {FILES_DIR}"));
    }
    stream(&link, &init, "Founding the machine flake", options.json)?;
    output::row(Mark::Done, "Founded on the machine");

    output::start("Installing");
    let key = installation(
        &link,
        &format!("{nxf} install {MACHINE_DIR} --json --unmount"),
        options.json,
    )?
    .host_key;
    output::row(Mark::Done, "Installed");

    output::start("Starting the system");
    let _ = link.capture("systemctl reboot", "");
    let known = stem.with_extension("known");
    std::fs::write(&known, format!("{}\n", known_hosts_line(host, &key)))
        .map_err(|err| format!("cannot write {}: {err}", known.display()))?;
    let started = Link {
        host: host.clone(),
        trust: Trust::Made { known },
    };
    wait_for(
        &started,
        |found| *found == Found::Managed,
        "The installed system",
    )?;
    let (_, status, _) = started.capture("nxf status --json", "");
    let revision = serde_json::from_str::<Value>(&status)
        .ok()
        .and_then(|status| status["revision"].as_str().map(str::to_string));
    output::row(
        Mark::Done,
        "Started, and its host key is the one it was given",
    );
    Ok(Installed { key, revision })
}

/// The line that makes ssh know the machine.
pub fn known_hosts_line(host: &Host, key: &str) -> String {
    format!("{} {key}", ssh::known_name(host))
}

fn remember(file: &Path, host: &Host, key: &str) -> Result<(), String> {
    let name = ssh::known_name(host);
    // Drop the key of the system that was there before: it must not stay trusted.
    if file.exists() {
        let removed = process::capture(
            Command::new("ssh-keygen")
                .args(["-R", &name, "-f"])
                .arg(file),
        )?;
        if !removed.status.success() {
            let said = plain(&String::from_utf8_lossy(&removed.stderr));
            let why = last_line(&said)
                .unwrap_or_else(|| process::failure("ssh-keygen", removed.status, ""));
            return Err(format!(
                "cannot remove the old key of {name} from {}: {why}",
                file.display()
            ));
        }
    }
    let mut known = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)
        .map_err(|err| format!("cannot write {}: {err}", file.display()))?;
    writeln!(known, "{}", known_hosts_line(host, key))
        .map_err(|err| format!("cannot write {}: {err}", file.display()))
}

/// The outcome when machines were left out: how many of all, and which of
/// them were not installed. The silent ones have their rows in the plan.
fn not_rolled_out(failed: &[&str], silent: usize, all: usize) {
    output::failure(&format!(
        "{} of {} not rolled out",
        failed.len() + silent,
        output::machines(all)
    ));
    if !failed.is_empty() {
        output::effect_err(&format!("Not installed: {}.", failed.join(", ")));
    }
}

/// How many names a run tries for its scratch directory.
pub const SCRATCH_NAMES: usize = 100;

/// Makes the scratch directory of this run in `temp`, under the first name
/// that is free. One that is there is never used: it may be another user's,
/// with links that lead the writes of this run elsewhere.
fn make_scratch(temp: &Path) -> Result<PathBuf, String> {
    let named = |n: usize| temp.join(format!("nxf-rollout.{}.{n}", std::process::id()));
    for scratch in (0..SCRATCH_NAMES).map(named) {
        // For the user alone, and only when this call makes it.
        match std::fs::DirBuilder::new().mode(0o700).create(&scratch) {
            Ok(()) => return Ok(scratch),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => {
                return Err(format!(
                    "cannot create {}: {err}\nrollout keeps the keys of a run there. {} names the directory it is made in.",
                    scratch.display(),
                    env::TMPDIR
                ))
            }
        }
    }
    Err(format!(
        "{} to {} are all there already\nrollout keeps the keys of a run in a directory it makes itself. Remove them, or set {} to another directory.",
        named(0).display(),
        named(SCRATCH_NAMES - 1).display(),
        env::TMPDIR
    ))
}

pub fn run(options: &Options, hosts: &[Host]) -> Result<bool, String> {
    // Select before probing. A reinstall must never also install other hosts.
    let hosts = if let Some(name) = &options.reinstall {
        let host = hosts
            .iter()
            .find(|host| &host.name == name)
            .ok_or_else(|| format!("No host named {name} in {}", options.file.display()))?;
        std::slice::from_ref(host)
    } else {
        hosts
    };
    // Before any machine is asked: without its files a machine would be
    // erased and installed from the template alone.
    if let Some(files) = options.files.as_ref().filter(|files| !files.is_dir()) {
        return Err(format!(
            "{} is not a directory\n--files takes a directory that holds one directory of files for each machine, by name.",
            files.display()
        ));
    }
    // Before any machine is asked too: nix copy reads these keys only after a
    // machine that ran another system was started into the installer.
    if let Some(file) = ssh::user_known_hosts() {
        ssh::keys_of(&file).map_err(|err| {
            format!("{err}\nrollout checks the host key of a machine against the keys in this file before it installs it. Make it a file that can be read, or move it away.")
        })?;
    }
    let temp = env::temp_dir();
    // ssh and Nix split their options at spaces, and files under it are named in them.
    let splits = |ch: char| ch.is_whitespace() || "'\"\\".contains(ch);
    if temp.to_string_lossy().contains(splits) {
        return Err(format!(
            "The temporary directory {} has a space, a quote or a backslash in its path\nThe options of ssh cannot name a file there. Set {} to a directory without one.",
            temp.display(),
            env::TMPDIR
        ));
    }
    let scratch = make_scratch(&temp)?;
    if options.json {
        output::divert();
    }
    let mut machines = Vec::new();
    let result = rollout(options, hosts, &scratch, &mut machines);
    let _ = std::fs::remove_dir_all(&scratch);
    if let (true, Ok(ok)) = (options.json, &result) {
        output::data(&results::machines_json(*ok, &machines));
    }
    result
}

/// Rolls the machines out, and says in `machines` how each one ended, in the
/// order of the hosts.
fn rollout(
    options: &Options,
    hosts: &[Host],
    scratch: &Path,
    machines: &mut Vec<Machine>,
) -> Result<bool, String> {
    // The scratch files of a machine extend a stem named by its place in the list:
    // ssh splits the options that name them, and a host's name may hold a space.
    let stem = |index: usize| scratch.join(index.to_string());
    // Every machine is asked what it is, all at once.
    let probes: Vec<Probe> = std::thread::scope(|scope| {
        let asked: Vec<_> = hosts
            .iter()
            .enumerate()
            .map(|(index, host)| {
                let link = Link {
                    host: host.clone(),
                    trust: Trust::First {
                        seen: stem(index).with_extension("seen"),
                    },
                };
                scope.spawn(move || probe(&link))
            })
            .collect();
        asked
            .into_iter()
            .map(|asked| {
                asked.join().unwrap_or(Probe {
                    found: Found::Unreachable("no answer".to_string()),
                    arch: String::new(),
                    user: None,
                })
            })
            .collect()
    });

    output::context(&format!(
        "{} · {}",
        options.file.display(),
        output::machines(hosts.len())
    ));
    output::line("");
    let width = output::widened(hosts.iter().map(|host| host.name.as_str()));
    let mut to_install = Vec::new();
    let mut failed = Vec::new();
    let mut silent = 0;
    for (index, (host, probe)) in hosts.iter().zip(&probes).enumerate() {
        let name = &host.name;
        let (what, erased) = match &probe.found {
            Found::Managed if options.reinstall.is_some() => {
                ("managed by nxf", "its disks will be erased")
            }
            Found::Managed => {
                output::row(Mark::Done, &format!("{name:<width$}installed by nxf"));
                machines.push(Machine::new(name, State::Managed));
                continue;
            }
            Found::Unreachable(why) => {
                silent += 1;
                output::row(Mark::Failed, &format!("{name:<width$}unreachable: {why}"));
                machines.push(Machine::went_wrong(
                    name,
                    State::Failed,
                    &format!("unreachable: {why}"),
                ));
                continue;
            }
            _ if options.reinstall.is_some() => {
                let reason = "not installed: --reinstall requires a managed machine";
                output::row(Mark::Failed, &format!("{name:<width$}{reason}"));
                machines.push(Machine::went_wrong(name, State::Failed, reason));
                failed.push(host.name.as_str());
                continue;
            }
            Found::Installer => ("NixOS installer", "its disks will be erased"),
            Found::Other(os) => (os.as_str(), "it will be erased"),
        };
        // Refused here, before anything is erased: only root can install.
        let user = probe
            .user
            .as_deref()
            .or(options.reinstall.as_ref().map(|_| "unknown"));
        if let Some(user) = user.filter(|user| *user != "0") {
            failed.push(host.name.as_str());
            let refused = format!(
                "{what}; not installed: the SSH user must be root, and its user id is {user}"
            );
            output::row(Mark::Failed, &format!("{name:<width$}{refused}"));
            machines.push(Machine::went_wrong(name, State::Failed, &refused));
            continue;
        }
        to_install.push((index, host, probe));
        output::row(Mark::Attention, &format!("{name:<width$}{what}; {erased}"));
        machines.push(Machine::went_wrong(
            name,
            State::NotStarted,
            &format!("{what}; {erased}"),
        ));
    }
    if to_install.is_empty() {
        if !failed.is_empty() {
            not_rolled_out(&failed, silent, hosts.len());
            return Ok(false);
        }
        if silent > 0 {
            output::failure(&format!(
                "{silent} of {} gave no answer",
                output::machines(hosts.len())
            ));
            return Ok(false);
        }
        output::success(&format!(
            "{} installed by nxf",
            output::machines(hosts.len())
        ));
        return Ok(true);
    }

    let names: Vec<&str> = to_install
        .iter()
        .map(|(_, host, _)| host.name.as_str())
        .collect();
    if !options.yes && (options.json || !std::io::stdin().is_terminal()) {
        output::failure(&format!(
            "{} would be erased; nothing was changed",
            output::machines(to_install.len())
        ));
        output::effect_err(&format!(
            "Add --yes to erase and install {}.",
            names.join(", ")
        ));
        return Ok(false);
    }
    // Before the question: nobody confirms an installation that cannot start.
    let package = package()?;
    let (source, name) = template(&options.template)?;
    if !options.yes {
        output::line("");
        output::effect(&format!(
            "Erase the disks of {} and install NixOS? Type yes:",
            names.join(", ")
        ));
        let mut answer = String::new();
        std::io::stdin()
            .read_line(&mut answer)
            .map_err(|err| err.to_string())?;
        if answer.trim() != "yes" {
            output::failure("Nothing was changed");
            return Ok(false);
        }
    }

    let mut installed = Vec::new();
    let mut unwritten = Vec::new();
    for (index, host, probe) in &to_install {
        match install(
            host,
            probe,
            options,
            &package,
            &source,
            &name,
            &stem(*index),
        ) {
            Ok(done) => {
                // The machine is installed whatever becomes of the file.
                let written = options
                    .known_hosts
                    .as_ref()
                    .map_or(Ok(()), |file| remember(file, host, &done.key));
                let mut machine = Machine::new(&host.name, State::Installed);
                machine.revision = done.revision.clone();
                machine.host_key = Some(done.key.clone());
                if let Err(error) = written {
                    let row = format!("Its host key was not written: {error}");
                    output::row(Mark::Failed, &row);
                    machine.error = Some(row);
                    unwritten.push(host.name.as_str());
                }
                machines[*index] = machine;
                installed.push((*host, done));
            }
            Err(error) => {
                let error = process::cause_first(&error);
                let mut lines = error.lines();
                output::row(Mark::Failed, lines.next().unwrap_or("Failed"));
                for line in lines {
                    output::detail(line);
                }
                machines[*index] = Machine::went_wrong(&host.name, State::Failed, &error);
                failed.push(host.name.as_str());
            }
        }
    }

    if !failed.is_empty() || silent > 0 {
        not_rolled_out(&failed, silent, hosts.len());
    } else if !unwritten.is_empty() {
        output::failure(&format!(
            "{} installed, but not every host key was written",
            output::machines(installed.len())
        ));
    } else {
        output::success(&format!("{} installed", output::machines(installed.len())));
    }
    if let (Some(file), false) = (&options.known_hosts, unwritten.is_empty()) {
        output::effect_err(&format!(
            "Not written to {}: {}.",
            file.display(),
            unwritten.join(", ")
        ));
    }
    for (host, done) in &installed {
        let revision = done
            .revision
            .as_deref()
            .map(output::revision)
            .unwrap_or_default();
        output::fact_in(width, &host.name, &revision);
        output::note(&known_hosts_line(host, &done.key));
    }
    if !unwritten.is_empty() {
        output::note("Add the muted lines of those machines to known_hosts yourself.");
    } else if !installed.is_empty() && options.known_hosts.is_none() {
        output::note("Add the muted lines to known_hosts, or give --known-hosts <file>.");
    }
    Ok(failed.is_empty() && silent == 0 && unwritten.is_empty())
}
