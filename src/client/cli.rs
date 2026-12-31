//! The command line: commands are declared here and routed to their modules.

use std::path::PathBuf;
use std::process::ExitCode;

use crate::machine::management::{Target, Upgrade};
use clap::{CommandFactory, Parser, Subcommand};
use serde_json::json;

use crate::client::doctor;
use crate::platform::{env, state};
use crate::provision::{fleet, hosts, init, install, rollout};
use crate::terminal::output;

use crate::updates::{auto_update, hold, results::Refusal};

#[derive(Parser)]
#[command(name = "nxf", disable_version_flag = true)]
struct Cli {
    #[command(subcommand)]
    command: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Update inputs, try a generation or confirm a trial.
    Upgrade(Upgrade),
    /// List mTLS contexts or manage the default target.
    Config {
        /// Use this TOML file for all context operations.
        #[arg(long, global = true, value_name = "FILE")]
        config: Option<PathBuf>,
        #[command(subcommand)]
        action: Option<crate::client::contexts::Action>,
    },
    /// Fetch editable files, optionally including named secrets.
    Read {
        #[command(flatten)]
        target: Target,
        #[arg(long = "secret")]
        secrets: Vec<String>,
        /// Write an editable TXTAR archive to stdout.
        #[arg(long)]
        txtar: bool,
    },
    /// Build and activate changes from a TXTAR archive.
    Apply {
        #[command(flatten)]
        target: Target,
        /// Read this archive (use - for stdin).
        #[arg(short, long, value_name = "FILE")]
        file: PathBuf,
        /// Allow replacing an existing secret without its original SHA.
        #[arg(long)]
        force: bool,
        #[arg(long)]
        json: bool,
    },
    /// Edit machine files together and deploy the result.
    Edit {
        #[command(flatten)]
        target: Target,
        #[arg(long = "secret")]
        secrets: Vec<String>,
        #[arg(long)]
        force: bool,
        #[arg(long)]
        json: bool,
    },
    /// Restore the previous confirmed machine generation.
    Rollback {
        #[command(flatten)]
        target: Target,
        #[arg(long)]
        json: bool,
    },
    /// Serve direct machine requests over mutual TLS.
    Api {
        #[arg(long)]
        listen: String,
        #[arg(long)]
        ca: PathBuf,
        #[arg(long)]
        cert: PathBuf,
        #[arg(long)]
        key: PathBuf,
    },

    #[command(hide = true)]
    ApiWorker,
    #[command(hide = true)]
    Recover,
    /// Show node status and optionally compare running flake inputs.
    Status {
        #[command(flatten)]
        target: Target,
        /// Print the comparison as JSON, for scripts.
        #[arg(long)]
        json: bool,
        /// Query every mTLS context in the operator's nxf/contexts.toml.
        #[arg(long, conflicts_with = "context")]
        all: bool,
        /// Show input revisions, optionally limited to a list such as nxf,personal.
        #[arg(long, num_args=0..=1, value_delimiter=',', value_name="NAMES", conflicts_with="json")]
        inputs: Option<Vec<String>>,
    },
    /// Check the selected machine.
    Doctor {
        #[command(flatten)]
        target: Target,
    },
    /// Print the version of nxf, or with --system the running system's flake commit.
    Version {
        /// Print the flake commit of the running system.
        #[arg(long)]
        system: bool,
        #[command(flatten)]
        target: Target,
    },
    /// Found a machine flake from a template, as a Git repository without a remote.
    Init {
        /// Where the flake is founded; NXF_FLAKE or /etc/nixos when not given.
        dir: Option<PathBuf>,
        /// The template, as `<flake>#<name>`, like `nix flake init --template`.
        #[arg(long)]
        template: String,
        /// Write hardware.nix with nixos-generate-config, on the machine itself.
        #[arg(long)]
        hardware: bool,
        /// Lay the content of this directory over the template: the machine's own values.
        #[arg(long, value_name = "DIR")]
        files: Option<PathBuf>,
    },
    /// Generate a CA, server credentials and initial administrator for a new machine.
    Provision {
        /// Context name used by nxf config add.
        name: String,
        /// New directory for the three files to install in /etc/nxf/pki.
        #[arg(long, value_name = "DIR")]
        server_dir: PathBuf,
        /// DNS name used by clients. Use localhost for SSH tunnels.
        #[arg(long, default_value = "localhost")]
        dns_name: String,
    },
    /// Install the machine a flake describes, from a NixOS installer on that machine.
    Install {
        /// The machine flake, as `nxf init` founds it.
        dir: PathBuf,
        /// Do not partition: the target is already mounted at /mnt.
        #[arg(long)]
        mounted: bool,
        /// Restart into the new system when it is installed.
        #[arg(long)]
        reboot: bool,
        /// Print the host key, the system and the revision as JSON, for scripts; the text goes to standard error.
        #[arg(long)]
        json: bool,
    },
    /// Install every machine of a hosts file that nxf has not installed, or with --upgrade upgrade them in waves.
    Rollout {
        /// Hosts file for installation, or contexts file for upgrades.
        #[arg(long, value_name = "FILE")]
        config: PathBuf,
        /// The template of the machine flake, as `<flake>#<name>`.
        #[arg(long, required_unless_present = "upgrade")]
        template: Option<String>,
        /// Run `nxf upgrade` on the machines instead: the first alone, then in waves.
        #[arg(long, conflicts_with_all = ["template", "files", "yes", "kexec_url", "known_hosts"])]
        upgrade: bool,
        /// How many machines upgrade at once after the first; 1 when not given.
        #[arg(long, value_name = "N",
              value_parser = clap::value_parser!(u32).range(1..))]
        batch: Option<u32>,
        /// Upgrade only these flake inputs.
        #[arg(value_name = "INPUT")]
        inputs: Vec<String>,
        /// A directory with one directory of files for each machine, by name.
        #[arg(long, value_name = "DIR")]
        files: Option<PathBuf>,
        /// Erase and install without asking.
        #[arg(long)]
        yes: bool,
        /// The installer image for machines that run another system; `{arch}` is replaced.
        #[arg(long, value_name = "URL")]
        kexec_url: Option<String>,
        /// A known_hosts file that gets the host keys of the installed machines.
        #[arg(long, value_name = "FILE")]
        known_hosts: Option<PathBuf>,
        /// Print the machines and the outcome as JSON, for scripts, and the text to standard error; never asks, so erasing needs --yes.
        #[arg(long)]
        json: bool,
    },
    /// Hold automatic updates back, with a reason, until released or until a time.
    Hold {
        /// Why updates are held; status shows it.
        #[arg(long)]
        reason: String,
        /// When the hold ends, such as 2030-01-31 or "2030-01-31 18:00".
        #[arg(long, conflicts_with = "duration")]
        until: Option<String>,
        /// How long the hold lasts, such as 12h, 3d or 2w.
        #[arg(long = "for", value_name = "DURATION")]
        duration: Option<String>,
        #[command(flatten)]
        target: Target,
    },
    /// Release the hold, so that automatic updates continue.
    Release {
        #[command(flatten)]
        target: Target,
    },
    /// Run the scheduled update policy now.
    AutoUpdate {
        #[command(flatten)]
        target: Target,
    },
    #[command(hide = true)]
    ScheduledUpdate,
}

fn help() -> clap::Command {
    let mut text =
        String::from("Manage NixOS machines and their flakes.\n\nUsage: nxf <command> [options]\n");
    for (group, commands) in [
        (
            "Machine",
            &[
                ("config", "List, add, select or remove mTLS contexts"),
                ("status", "Show running and confirmed revisions"),
                ("read", "Fetch editable files as JSON"),
                ("edit", "Edit and apply the machine configuration"),
                (
                    "upgrade",
                    "Update inputs, try a generation or confirm a trial",
                ),
                (
                    "rollback",
                    "Cancel a trial or restore the previous generation",
                ),
                ("doctor", "Check the selected machine"),
                ("version", "Show the client version or running revision"),
            ][..],
        ),
        (
            "Automation",
            &[
                ("hold", "Pause automatic updates"),
                ("release", "Resume automatic updates"),
                ("auto-update", "Run the scheduled update now"),
            ][..],
        ),
        (
            "Provisioning",
            &[
                ("init", "Create a machine flake from a template"),
                ("provision", "Generate machine and operator certificates"),
                ("install", "Install a local machine"),
                ("rollout", "Install over SSH or upgrade via mTLS"),
                ("api", "Serve the machine API over mutual TLS"),
            ][..],
        ),
    ] {
        text.push_str(&format!("\n{group}:\n"));
        for (command, about) in commands {
            text.push_str(&format!("  {command:<15}{about}\n"));
        }
    }
    text.push_str("\nExamples:\n  nxf status --inputs\n  nxf upgrade --try --timeout 2m\n  nxf upgrade\n  nxf upgrade nixpkgs home-manager\n\nUse nxf <command> --help for command options.");
    Cli::command().override_help(text)
}

/// An error in the shape of every failure: the cause as the one outcome,
/// with what helps to resolve it beneath. With `json` they are also the one
/// JSON object on standard output.
fn fail(error: &str, json: bool) -> ExitCode {
    say(&Refusal::from_text(error), json);
    ExitCode::FAILURE
}

/// Prints a refusal as the one outcome with its lines beneath, and as the one
/// JSON object under `json`.
fn say(refusal: &Refusal, json: bool) {
    output::failure(&refusal.error);
    refusal
        .details
        .iter()
        .for_each(|line| output::effect_err(line));
    if json {
        output::data(&refusal.to_json());
    }
}

/// What clap refused, in the same shape and with clap's exit status of a
/// wrong call. Help that was asked for is printed as it is.
fn refuse(error: clap::Error, json: bool) -> ExitCode {
    if !error.use_stderr() {
        let _ = error.print();
        return ExitCode::SUCCESS;
    }
    let text = error.render().to_string();
    let text = text.trim_start().strip_prefix("error: ").unwrap_or(&text);
    say(&Refusal::from_text(text), json);
    ExitCode::from(2)
}

fn run_command(command: Cmd) -> Result<bool, String> {
    match command {
        Cmd::Upgrade(args) => args.run(),
        Cmd::Provision {
            name,
            server_dir,
            dns_name,
        } => {
            let operator = crate::client::contexts::operator_dir(&name)?;
            crate::platform::process::run(
                std::process::Command::new("nxf-provision")
                    .arg("--server-dir")
                    .arg(dns_name)
                    .arg(&server_dir)
                    .arg(&operator),
            )?;
            output::success("Generated mTLS credentials");
            output::fact("Server", &server_dir.display().to_string());
            output::fact("Operator", &operator.display().to_string());
            output::effect(
                "Move ca-key.pem to offline storage. Install only the server directory.",
            );
            Ok(true)
        }
        Cmd::Config { config, action } => {
            crate::client::contexts::configure(config.as_deref(), action)
        }
        Cmd::Api {
            listen,
            ca,
            cert,
            key,
        } => crate::transport::rpc::serve(&listen, &ca, &cert, &key).map(|()| true),

        Cmd::ApiWorker => crate::transport::rpc::socket_worker(),
        Cmd::Recover => {
            crate::machine::transaction::execute(&json!({"op":"recover"})).map(|_| true)
        }
        Cmd::Read {
            target,
            secrets,
            txtar,
        } => {
            let machine = target.resolve()?;
            let request = json!({"op":"read","secrets":secrets});
            if !txtar {
                return machine.run(request, true);
            }
            let archive = crate::machine::edit::archive(&machine.call(&request)?)?;
            std::io::Write::write_all(&mut std::io::stdout().lock(), archive.as_bytes())
                .map_err(|e| e.to_string())?;
            Ok(true)
        }
        Cmd::Apply {
            target,
            file,
            force,
            json,
        } => {
            let text = if file == std::path::Path::new("-") {
                std::io::read_to_string(std::io::stdin().lock())
            } else {
                std::fs::read_to_string(&file)
            }
            .map_err(|e| format!("{}: {e}", file.display()))?;
            let request = crate::machine::edit::submission(None, &text, force)?;
            target.resolve()?.run(request, json)
        }
        Cmd::Edit {
            target,
            secrets,
            force,
            json,
        } => target.resolve()?.edit(secrets, force, json),
        Cmd::Rollback { target, json } => target.resolve()?.run(json!({"op":"rollback"}), json),
        Cmd::Status {
            target,
            inputs,
            json,
            all,
        } => {
            let selected = inputs.as_deref();
            let names = selected.unwrap_or_default();
            if names
                .iter()
                .enumerate()
                .any(|(i, name)| name.trim().is_empty() || names[..i].contains(name))
            {
                return Err("Supply distinct, non-empty input names".into());
            }
            if all {
                return crate::client::contexts::status(target.config.as_deref(), selected, json);
            }
            target.resolve()?.remote_status(selected, json)
        }
        Cmd::Doctor { target } => {
            let checks = target.resolve()?.call(&json!({"op":"doctor"}))?;
            doctor::report(serde_json::from_value(checks).map_err(|e| e.to_string())?)
                .map(|()| true)
        }
        Cmd::Version { system, target } => {
            if system {
                let value = target.resolve()?.fetch_status(false)?;
                output::line(
                    value["running"]
                        .as_str()
                        .ok_or("Unknown running revision")?,
                );
            } else {
                if target.context.is_some() || target.config.is_some() {
                    return Err("Use --system to query a machine".into());
                }
                output::line(&format!("nxf {}", env!("CARGO_PKG_VERSION")));
            }
            Ok(true)
        }
        Cmd::Init {
            dir,
            template,
            hardware,
            files,
        } => init::run(&init::Options {
            dir,
            template,
            hardware,
            files,
        })
        .map(|()| true),
        Cmd::Install {
            dir,
            mounted,
            reboot,
            json,
        } => install::run(&install::Options {
            dir,
            mounted,
            reboot,
            json,
        })
        .map(|()| true),
        Cmd::Rollout {
            config,
            template,
            upgrade,
            batch,
            inputs,
            files,
            yes,
            kexec_url,
            known_hosts,
            json,
        } => {
            if !upgrade && (batch.is_some() || !inputs.is_empty()) {
                return Err(
                    "Inputs and --batch belong to the upgrade\nAdd --upgrade, or leave them out to install."
                        .to_string(),
                );
            }
            if upgrade {
                return fleet::upgrade(&config, &inputs, batch.unwrap_or(1) as usize, json);
            }
            let machines = hosts::load(&config)?;
            rollout::run(
                &rollout::Options {
                    file: config,
                    template: template.unwrap_or_default(),
                    files,
                    yes,
                    kexec_url,
                    known_hosts,
                    json,
                },
                &machines,
            )
        }
        Cmd::Hold {
            reason,
            until,
            duration,
            target,
        } => {
            let until = hold::end(until, duration)?;
            let result = target
                .resolve()?
                .call(&json!({"op":"hold","reason":reason,"until":until}))?;
            output::line(result["message"].as_str().ok_or("Missing hold response")?);
            Ok(true)
        }
        Cmd::Release { target } => {
            let result = target.resolve()?.call(&json!({"op":"release"}))?;
            output::line(if result["released"] == true {
                "Automatic updates continue."
            } else {
                "No hold is set."
            });
            Ok(true)
        }
        Cmd::AutoUpdate { target } => {
            let result = target.resolve()?.call(&json!({"op":"auto-update"}))?;
            if result["ok"] != true {
                return Err("Automatic update failed".into());
            }
            output::success("Automatic update finished");
            Ok(true)
        }
        Cmd::ScheduledUpdate => auto_update::run(&state::updater_dir()),
    }
}

impl Cmd {
    fn json(&self) -> bool {
        match self {
            Cmd::Upgrade(args) => args.json,
            Cmd::Edit { json, .. }
            | Cmd::Apply { json, .. }
            | Cmd::Rollback { json, .. }
            | Cmd::Status { json, .. }
            | Cmd::Install { json, .. }
            | Cmd::Rollout { json, .. } => *json,
            _ => false,
        }
    }
}

pub fn main() -> ExitCode {
    env::enable_flakes();
    let refused_json = std::env::args().any(|arg| arg == "--json");
    let cli = help();
    let matches = match cli.try_get_matches() {
        Ok(matches) => matches,
        Err(error) => return refuse(error, refused_json),
    };
    let cli = match <Cli as clap::FromArgMatches>::from_arg_matches(&matches) {
        Ok(cli) => cli,
        Err(error) => error.exit(),
    };
    match cli.command {
        Some(command) => {
            let json = command.json();
            match run_command(command) {
                Ok(true) => ExitCode::SUCCESS,
                Ok(false) => ExitCode::FAILURE,
                Err(error) => fail(&error, json),
            }
        }
        None => {
            let _ = help().print_help();
            ExitCode::SUCCESS
        }
    }
}
