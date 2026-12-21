//! Building and activating NixOS systems with nh.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::platform::{env, state};
use crate::terminal::output;

fn expand(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// The running system. NXF_SYSTEM stands in for it in tests.
pub fn running() -> PathBuf {
    expand(&env::path(env::SYSTEM, "/run/current-system"))
}

/// The system the machine booted. NXF_BOOTED stands in for it in tests.
fn booted() -> PathBuf {
    env::path(env::BOOTED, "/run/booted-system")
}

/// Whether the running system has another kernel, initrd or kernel modules
/// than the booted one, which only a reboot brings into use.
pub fn reboot_required() -> bool {
    let (booted, running) = (booted(), running());
    ["kernel", "initrd", "kernel-modules"].iter().any(|part| {
        match (
            std::fs::canonicalize(booted.join(part)),
            std::fs::canonicalize(running.join(part)),
        ) {
            (Ok(before), Ok(now)) => before != now,
            _ => false,
        }
    })
}

/// The name of this machine, shown as the context of a run.
pub fn hostname() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .map(|name| name.trim().to_string())
        .unwrap_or_default()
}

pub fn is_root() -> bool {
    // SAFETY: geteuid takes no argument and cannot fail.
    unsafe { libc::geteuid() == 0 }
}

/// Runs nh on a flake installable or an already built store path.
fn nh(action: &str, installable: &[&str]) -> Result<PathBuf, String> {
    let state = state::dir();
    std::fs::create_dir_all(&state)
        .map_err(|err| format!("cannot create {}: {err}", state.display()))?;
    let result = state::result_link();
    let mut nh = Command::new("nh");
    // nxf reads progress itself, from the JSON log
    // of Nix; the out-link is what the build leaves for the activation.
    nh.args(["os", action])
        .args(installable)
        .args(["--no-nom", "--diff", "never", "--quiet"])
        .args(["--log-format", "internal-json", "--print-build-logs"])
        .arg("--out-link")
        .arg(&result);
    if is_root() {
        // nh elevates by itself and refuses root unless told otherwise.
        nh.env("NH_BYPASS_ROOT_CHECK", "true")
            .env("NH_ELEVATION_STRATEGY", "none");
    }
    output::stream(&mut nh, true, &[])?;
    Ok(expand(&result))
}

/// Builds the flake. The `#` distinguishes its directory from a store path.
pub fn build(flake: &Path, configuration: &str) -> Result<PathBuf, String> {
    nh(
        "build",
        &[
            &format!("{}#", flake.display()),
            "--hostname",
            configuration,
        ],
    )
}

/// Runs test, boot or switch on a built system.
pub fn activate(action: &str, system: &Path) -> Result<PathBuf, String> {
    nh(action, &[&system.to_string_lossy()])
}

/// The command of systemd. NXF_SYSTEMCTL stands in for it in tests.
pub fn systemctl() -> PathBuf {
    env::path(env::SYSTEMCTL, "systemctl")
}
