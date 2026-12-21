//! The command line: commands are declared here and routed to their modules.

use std::path::PathBuf;
use std::process::ExitCode;

use crate::management::{Target, Upgrade};
use clap::{CommandFactory, Parser, Subcommand};
use serde_json::json;

use crate::results::{Outcome, Refusal};
use crate::{
    auto_update, doctor, env, flake, fleet, forward, hold, hosts, init, install, output, results,
    rollout, serve, state, status, tasks,
};

/// Manage the machine's flake: NXF_FLAKE, or /etc/nixos.
///
/// Tasks run in the order they are defined, whatever order they are given in.
/// Name flake inputs next to update or upgrade to update only those:
/// nxf update nixpkgs home-manager
#[derive(Parser)]
#[command(
    name = "nxf",
    disable_version_flag = true,
    subcommand_negates_reqs = true
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Cmd>,

    #[command(flatten)]
    run: RunArgs,
}

#[derive(Parser)]
#[command(name = "nxf")]
struct TaskCli {
    #[command(flatten)]
    run: RunArgs,
}

#[derive(clap::Args)]
struct RunArgs {
    /// A rollout must never confirm an operator's trial.
    #[arg(long, hide = true, requires = "json")]
    fleet: bool,
    /// Print the tasks without running them.
    #[arg(long)]
    dry_run: bool,

    /// Refresh input sources instead of using the fetcher cache during update.
    #[arg(long)]
    refresh: bool,

    /// Print each task's result as JSON, for scripts.
    #[arg(long)]
    json: bool,

    /// Tasks, or flake input names; run without arguments to list tasks.
    #[arg(value_name = "TASK")]
    words: Vec<String>,
}

/// The machines a command runs on instead of this one.
#[derive(clap::Args)]
struct Machines {
    /// Run on every machine of this hosts file, over ssh, instead of here.
    #[arg(long, value_name = "FILE")]
    config: Option<PathBuf>,
}

#[derive(Subcommand)]
enum Cmd {
    /// List mTLS contexts or manage the default target.
    Config {
        /// Use this TOML file for all context operations.
        #[arg(long, global = true, value_name = "FILE")]
        config: Option<PathBuf>,
        #[command(subcommand)]
        action: Option<crate::contexts::Action>,
    },
    /// Fetch editable files, optionally including named secrets.
    Read {
        #[command(flatten)]
        target: Target,
        #[arg(long = "secret")]
        secrets: Vec<String>,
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
    MachineRequest,
    #[command(hide = true)]
    ApiWorker,
    #[command(hide = true)]
    Recover,
    /// Show node status and optionally compare running flake inputs.
    Status {
        #[command(flatten)]
        target: Target,
        /// Show the checkout's revisions instead of the running system's.
        #[arg(long)]
        checkedout: bool,
        /// Show both, and the full package diff.
        #[arg(long)]
        detailed: bool,
        /// Print the comparison as JSON, for scripts.
        #[arg(long)]
        json: bool,
        /// Query every mTLS context in the operator's nxf/contexts.toml.
        #[arg(long, conflicts_with_all=["context","endpoint","local"])]
        all: bool,
        /// Show input revisions, optionally limited to a list such as nxf,personal.
        #[arg(long, num_args=0..=1, value_delimiter=',', value_name="NAMES", conflicts_with="json")]
        inputs: Option<Vec<String>>,
    },
    /// Check that nxf can work on this machine.
    Doctor {
        #[command(flatten)]
        machines: Machines,
    },
    /// Print the version of nxf, or with --system the running system's flake commit.
    Version {
        /// Print the flake commit of the running system.
        #[arg(long)]
        system: bool,
        #[command(flatten)]
        machines: Machines,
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
        /// The hosts file.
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
        machines: Machines,
    },
    /// Release the hold, so that automatic updates continue.
    Release {
        #[command(flatten)]
        machines: Machines,
    },
    /// Update unattended: update inputs, switch if needed, save the results.
    AutoUpdate {
        /// Where the results are saved.
        #[arg(long)]
        state: Option<PathBuf>,
    },
    /// Run the task of one connection of the socket; systemd starts it as the user nxf.
    #[command(hide = true)]
    Serve,
}

/// The names of the commands in the order they are declared, without `help`.
pub fn commands() -> Vec<String> {
    Cli::command()
        .get_subcommands()
        .map(|command| command.get_name().to_string())
        .collect()
}

fn help() -> clap::Command {
    let mut text = String::from("Manage NixOS machines and their flakes.\n\nUsage: nxf <command> [options]\n       nxf [options] <task>...\n");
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
                ("doctor", "Check the local installation"),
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
                ("install", "Install a local machine"),
                ("rollout", "Install or upgrade a fleet over SSH"),
                ("api", "Serve the machine API over mutual TLS"),
            ][..],
        ),
    ] {
        text.push_str(&format!("\n{group}:\n"));
        for (command, about) in commands {
            text.push_str(&format!("  {command:<15}{about}\n"));
        }
    }
    text.push_str("\nExamples:\n  nxf status --detailed\n  nxf upgrade --try --timeout 2m\n  nxf upgrade\n  nxf update nixpkgs home-manager\n\n");
    text.push_str(&task_list());
    text.push_str(
        "  Standalone upgrade runs update and switch. Managed upgrades support trials.\n",
    );
    text.push_str(
        "\nOptions: --json   --dry-run   --refresh\nUse nxf <command> --help for command options.",
    );
    Cli::command().override_help(text)
}

fn task_list() -> String {
    let mut list = String::from("Standalone Tasks:\n");
    for task in tasks::defined().into_iter().filter(|task| !task.shortcut) {
        list.push_str(&format!(
            "  {:<width$}{}\n",
            task.name,
            task.description
                .split(". ")
                .next()
                .unwrap_or_default()
                .trim_end_matches('.'),
            width = output::LABEL
        ));
    }
    list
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

fn forward_request(json: bool) -> Option<ExitCode> {
    let socket = forward::socket()?;
    let given: Vec<String> = std::env::args().skip(1).collect();
    Some(match forward::run(&socket, &given) {
        Ok(code) => ExitCode::from(code.clamp(0, 255) as u8),
        Err(error) => fail(&error, json),
    })
}

fn run_tasks(args: RunArgs) -> ExitCode {
    let upgrade = args.words.first().is_some_and(|s| s == "upgrade");
    if args.fleet && !upgrade {
        return fail("Fleet mode requires upgrade", args.json);
    }
    if args.words.is_empty() {
        let mut help = help();
        let _ = help.print_help();
        return ExitCode::SUCCESS;
    }
    if args.dry_run {
        return match tasks::dry_run(&args.words, &commands()) {
            Ok(lines) => {
                lines.iter().for_each(|line| output::line(line));
                ExitCode::SUCCESS
            }
            Err(error) => fail(&error, args.json),
        };
    }
    if upgrade && !args.fleet {
        match crate::contexts::current(None) {
            Err(e) => return fail(&e, args.json),
            Ok(Some(name)) => {
                if args.refresh {
                    return fail("Managed upgrades do not accept --refresh", args.json);
                }
                return match crate::contexts::named(None, &name).and_then(|target| {
                    target.run(json!({"op":"upgrade","inputs":&args.words[1..]}), args.json)
                }) {
                    Ok(_) => ExitCode::SUCCESS,
                    Err(e) => fail(&e, args.json),
                };
            }
            Ok(None) => (),
        }
    }
    if let Some(code) = forward_request(args.json) {
        return code;
    }
    if upgrade && (managed() || crate::transaction::pending().ok().flatten().is_some()) {
        if args.refresh {
            return fail("Managed upgrades do not accept --refresh", args.json);
        }
        return match Target::default().run(
            json!({"op":"upgrade","inputs":&args.words[1..],"fleet":args.fleet}),
            args.json,
        ) {
            Ok(_) => ExitCode::SUCCESS,
            Err(error) => fail(&error, args.json),
        };
    }
    share_checkout();
    match tasks::run(&args.words, args.json, args.refresh, &commands()) {
        Ok(outcomes) => {
            if args.json {
                output::data(&results::outcomes_json(&outcomes));
            }
            if outcomes.iter().any(Outcome::failed) {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            }
        }
        Err(error) => fail(&error, args.json),
    }
}

fn run_command(command: Cmd) -> Result<bool, String> {
    match command {
        Cmd::Config { config, action } => crate::contexts::configure(config.as_deref(), action),
        Cmd::Api {
            listen,
            ca,
            cert,
            key,
        } => crate::rpc::serve(&listen, &ca, &cert, &key).map(|()| true),
        Cmd::MachineRequest => crate::management::worker(),
        Cmd::ApiWorker => crate::rpc::socket_worker(),
        Cmd::Recover => crate::transaction::execute(&json!({"op":"recover"})).map(|_| true),
        Cmd::Read { target, secrets } => target
            .resolve()?
            .run(json!({"op":"read","secrets":secrets}), true),
        Cmd::Edit {
            target,
            secrets,
            force,
            json,
        } => target.resolve()?.edit(secrets, force, json),
        Cmd::Rollback { target, json } => target.resolve()?.run(json!({"op":"rollback"}), json),
        Cmd::Status {
            target,
            checkedout,
            detailed,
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
            if all || target.context.is_some() || target.endpoint.is_some() {
                if checkedout || detailed {
                    return Err("Remote status accepts --inputs or --json".into());
                }
                if target.endpoint.is_some() {
                    return target.remote_status(selected, json);
                }
                return crate::contexts::status(
                    target.config.as_deref(),
                    target.context.as_deref(),
                    selected,
                    json,
                );
            }
            status::report(&status::Options {
                checkedout,
                detailed,
                json,
                inputs,
            })
            .map(|()| true)
        }
        Cmd::Doctor { machines } => match machines.config {
            Some(file) => fleet::each(&file, &["doctor"], "Checks passed", "Checks failed"),
            None => doctor::report().map(|()| true),
        },
        Cmd::Version { system, machines } => match machines.config {
            Some(file) if system => {
                fleet::each(&file, &["version", "--system"], "Answered", "No answer")
            }
            Some(file) => fleet::each(&file, &["version"], "Answered", "No answer"),
            None if system => {
                output::line(&status::running_commit()?);
                Ok(true)
            }
            None => {
                output::line(&format!("nxf {}", env!("CARGO_PKG_VERSION")));
                Ok(true)
            }
        },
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
            let machines = hosts::load(&config)?;
            if upgrade {
                return Ok(fleet::upgrade(
                    &config,
                    &machines,
                    &inputs,
                    batch.unwrap_or(1) as usize,
                    json,
                ));
            }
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
            machines,
        } => {
            let until = hold::end(until, duration)?;
            if let Some(file) = machines.config {
                return fleet::hold(&file, &reason, until);
            }
            let hold = hold::set(&reason, until)?;
            output::line(&format!("Automatic updates are held: {}", hold.describe()));
            Ok(true)
        }
        Cmd::Release { machines } => {
            if let Some(file) = machines.config {
                return fleet::each(
                    &file,
                    &["release"],
                    "Automatic updates continue",
                    "Not released",
                );
            }
            output::line(if hold::clear()? {
                "Automatic updates continue."
            } else {
                "No hold is set."
            });
            Ok(true)
        }
        Cmd::AutoUpdate { state } => auto_update::run(&state.unwrap_or_else(state::updater_dir)),
        Cmd::Serve => serve::run(),
    }
}

impl Cmd {
    fn via_socket(&self) -> bool {
        match self {
            Cmd::MachineRequest => true,
            Cmd::Status { target, all, .. } => {
                !all && target.config.is_none()
                    && target.context.is_none()
                    && target.endpoint.is_none()
            }
            Cmd::Doctor { machines }
            | Cmd::Version {
                system: true,
                machines,
            }
            | Cmd::Hold { machines, .. }
            | Cmd::Release { machines } => machines.config.is_none(),
            _ => false,
        }
    }

    /// Whether the command was given `--json`.
    fn json(&self) -> bool {
        match self {
            Cmd::Edit { json, .. }
            | Cmd::Rollback { json, .. }
            | Cmd::Status { json, .. }
            | Cmd::Install { json, .. }
            | Cmd::Rollout { json, .. } => *json,
            _ => false,
        }
    }

    /// Whether the command works on the checkout of this machine's flake,
    /// which the group of the machine may share.
    fn on_checkout(&self) -> bool {
        match self {
            Cmd::Status { .. } => self.via_socket(),
            Cmd::Doctor { machines } => machines.config.is_none(),
            Cmd::Version { system, machines } => *system && machines.config.is_none(),
            Cmd::Init { dir, .. } => {
                init::directory(dir.as_deref()).is_ok_and(|dir| dir == flake::location().dir)
            }
            Cmd::AutoUpdate { .. } => true,
            Cmd::Config { .. }
            | Cmd::Api { .. }
            | Cmd::ApiWorker
            | Cmd::MachineRequest
            | Cmd::Recover
            | Cmd::Edit { .. }
            | Cmd::Read { .. }
            | Cmd::Rollback { .. }
            | Cmd::Serve
            | Cmd::Install { .. }
            | Cmd::Rollout { .. }
            | Cmd::Hold { .. }
            | Cmd::Release { .. } => false,
        }
    }
}

/// Shares what a run makes in the checkout of the machine flake, when the group may write it.
fn share_checkout() {
    state::share_with_group(&flake::location().dir);
}

fn wants_command(first: &str) -> bool {
    commands().iter().any(|name| name == first) || matches!(first, "help" | "-h" | "--help")
}

pub(crate) enum SocketRun {
    Tasks,
    Command,
}

fn managed() -> bool {
    env::text(env::MANAGED).as_deref() == Some("1")
}

/// Validate the same arguments the child will see, including fleet options.
pub(crate) fn socket_run(args: &[String]) -> Result<SocketRun, String> {
    let first = args.first().ok_or("No task is given")?;
    let argv = std::iter::once("nxf").chain(args.iter().map(String::as_str));
    if wants_command(first) {
        if let Ok(Cli {
            command: Some(cmd), ..
        }) = Cli::try_parse_from(argv)
        {
            if matches!(cmd, Cmd::MachineRequest) && !managed() {
                return Err("Machine operations require services.nxf.managed".into());
            }
            if cmd.via_socket() {
                return Ok(SocketRun::Command);
            }
        }
    } else if let Ok(cli) = TaskCli::try_parse_from(argv) {
        if managed() {
            if cli.run.words.first().is_some_and(|word| word == "upgrade") {
                return Ok(SocketRun::Command);
            }
            return Err("Use nxf upgrade, edit or rollback on a managed machine.".into());
        }
        if !cli.run.words.is_empty() {
            return Ok(SocketRun::Tasks);
        }
    }
    Err(format!(
        "{first} with these arguments is not allowed on the socket"
    ))
}

pub fn main() -> ExitCode {
    env::enable_flakes();
    // A command is recognised only in first place, so that `nxf test status`
    // is an unknown task instead of a status report.
    let first = std::env::args().nth(1).unwrap_or_default();
    // A command line that clap refuses has no parsed flag: look for the word.
    let refused_json = std::env::args().any(|arg| arg == "--json");
    if first == "help" && std::env::args().nth(2).as_deref() == Some("upgrade") {
        let _ = Upgrade::command().print_help();
        return ExitCode::SUCCESS;
    }
    if first == "upgrade" && crate::management::use_upgrade() {
        let args = match Upgrade::try_parse_from(std::env::args().skip(1)) {
            Ok(args) => args,
            Err(error) => return refuse(error, refused_json),
        };
        let json = args.json;
        return match args.run() {
            Ok(_) => ExitCode::SUCCESS,
            Err(error) => fail(&error, json),
        };
    }
    if !wants_command(&first) {
        return match TaskCli::try_parse() {
            Ok(cli) => run_tasks(cli.run),
            Err(error) => refuse(error, refused_json),
        };
    }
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
        Some(mut command) => {
            let json = command.json();
            if let Cmd::Status {
                target, all: false, ..
            } = &mut command
            {
                if let Err(e) = target.select() {
                    return fail(&e, json);
                }
            }
            if command.via_socket() {
                if let Some(code) = forward_request(json) {
                    return code;
                }
            }
            if command.on_checkout() {
                share_checkout();
            }
            match run_command(command) {
                Ok(true) => ExitCode::SUCCESS,
                Ok(false) => ExitCode::FAILURE,
                Err(error) => fail(&error, json),
            }
        }
        None => run_tasks(cli.run),
    }
}
