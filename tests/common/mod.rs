//! Shared test fixtures: a throwaway machine flake with two local inputs
//! behind NXF_FLAKE, a mock nh, fake built systems, and helpers to run nxf
//! against them. Nothing here touches the machine.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;

pub const NXF: &str = env!("CARGO_BIN_EXE_nxf");

/// Git without the configuration of the user and of the system, and with a
/// fixed identity: for the Git calls of the fixtures and for nxf.
const GIT_ENV: [(&str, &str); 6] = [
    ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ("GIT_CONFIG_NOSYSTEM", "1"),
    ("GIT_AUTHOR_NAME", "test"),
    ("GIT_AUTHOR_EMAIL", "test@example.invalid"),
    ("GIT_COMMITTER_NAME", "test"),
    ("GIT_COMMITTER_EMAIL", "test@example.invalid"),
];

/// The variables that src/ reads, apart from HOME and PATH, which the fixture
/// sets, and USER and TMPDIR, which nxf gets from the caller. The caller's
/// values of these are removed before the fixture's own are set.
const INHERITED: [&str; 26] = [
    "NXF_INPUT",
    "NXF_API_SOCKET",
    "NXF_BOOTED",
    "NXF_HOOKS_DIR",
    "NXF_HOOK_TIMEOUT",
    "NXF_HEALTH_DIR",
    "NO_COLOR",
    "CLICOLOR",
    "CLICOLOR_FORCE",
    "NXF_FLAKE",
    "NXF_STATE",
    "NXF_SYSTEM",
    "NXF_UPDATER_STATE",
    "NXF_SYSTEMCTL",
    "XDG_STATE_HOME",
    "NXF_SSH",
    "NXF_SSH_TIMEOUT",
    "NXF_SSH_CONNECT_TIMEOUT",
    "NXF_UPGRADE_TIMEOUT",
    "NXF_ROLLOUT_WAIT",
    "NXF_PACKAGE",
    "NXF_INSTALL_ROOT",
    "NXF_INSTALLER",
    "NXF_DISKO",
    "NIX_CONFIG",
    "TERM",
];

pub struct Ran {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl Ran {
    fn from(output: Output) -> Self {
        Ran {
            code: output.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        }
    }

    pub fn ok(&self) -> &Self {
        assert_eq!(
            self.code, 0,
            "stdout:\n{}\nstderr:\n{}",
            self.stdout, self.stderr
        );
        self
    }
}

/// Removes the caller's `GIT_*` variables from a command. They say where and
/// as whom Git works: with the `GIT_DIR` of a hook, the commits of a fixture
/// would land in the developer's repository.
fn forget_git(command: &mut Command) -> &mut Command {
    for (name, _) in std::env::vars_os() {
        if name.as_encoded_bytes().starts_with(b"GIT_") {
            command.env_remove(name);
        }
    }
    command
}

pub fn sh(program: &str, args: &[&str]) -> String {
    let output = forget_git(&mut Command::new(program))
        .args(args)
        .envs(GIT_ENV)
        .stdin(Stdio::null())
        .output()
        .unwrap_or_else(|err| panic!("cannot run {program}: {err}"));
    assert!(
        output.status.success(),
        "{program} {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

pub fn git(dir: &Path, args: &[&str]) -> String {
    let mut all = vec!["-C", dir.to_str().unwrap()];
    all.extend(args);
    sh("git", &all)
}

pub fn commit(dir: &Path, message: &str) {
    git(dir, &["add", "--all"]);
    git(dir, &["commit", "--quiet", "--message", message]);
}

pub fn temp_dir(label: &str) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "nxf-{label}.{}.{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

pub fn hostname() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .unwrap()
        .trim()
        .to_string()
}

pub fn write_script(path: &Path, text: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, text).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

pub fn append(path: &Path, text: &str) {
    let mut content = std::fs::read_to_string(path).unwrap();
    content.push_str(text);
    std::fs::write(path, content).unwrap();
}

/// A machine flake with two local non-flake inputs, a and b, as NXF_FLAKE,
/// plus a mock nh that records its calls and links its out-link to
/// $NXF_TEST_BUILD.
pub struct Fixture {
    pub dir: PathBuf,
    pub checkout: PathBuf,
    pub log: PathBuf,
    pub state: PathBuf,
    pub updater: PathBuf,
    pub systemctl: PathBuf,
    pub env: BTreeMap<String, String>,
    unset: Vec<String>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = Command::new("chmod")
            .args(["-R", "u+w"])
            .arg(&self.dir)
            .status();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Makes a fixture: the inputs and the flake as Git repositories with one
/// commit each and a lockfile, the mocks in `bin/` at the front of PATH, and
/// an environment that keeps nxf away from the machine and from the user.
///
/// The mock nh logs each call with the commit of the checkout and links its
/// out-link to a system. A test steers it through the environment:
/// - `NXF_TEST_BUILD`: the system it links; a path that does not exist otherwise.
/// - `NXF_TEST_NH_STDOUT`, `NXF_TEST_NH_STDERR`: what it prints first.
/// - `NXF_TEST_NH_WAIT`: a file it then waits for, for 30 s at most.
/// - `NXF_TEST_NH_ENV`: a file it writes its environment to.
/// - `NXF_TEST_NH_PIDS`: a file with its pid and its child’s pid. The child writes `<path>.term` on SIGTERM.
/// - `NXF_TEST_NH_STUBBORN`: with it, that child ignores SIGTERM and has to be killed.
/// - `NXF_TEST_NH_STDIN`: a file it copies the standard input of the nxf that started it to, until its end.
/// - `NXF_TEST_NH_TTY`: a path; to `<path>.start` it writes the size of its terminal, then reads
///   five characters from the terminal, with no end of line needed, into `<path>.typed`, then the size again into `<path>.end`.
/// - `NXF_TEST_NH_STATUS`: the status every call ends with.
/// - `NXF_TEST_NH_FAIL_ACTION`: the action, such as `switch`, that ends with 3.
pub fn fixture() -> Fixture {
    let dir = temp_dir("test");
    for input in ["a", "b"] {
        let repo = dir.join(input);
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("v"), "1").unwrap();
        git(&repo, &["init", "--quiet", "--initial-branch", "main"]);
        commit(&repo, "1");
    }
    let checkout = dir.join("flake");
    std::fs::create_dir_all(&checkout).unwrap();
    let root = dir.display();
    std::fs::write(
        checkout.join("flake.nix"),
        format!(
            "{{\n  inputs.a = {{ url = \"git+file://{root}/a\"; flake = false; }};\n  inputs.b = {{ url = \"git+file://{root}/b\"; flake = false; }};\n  outputs = _: {{ nixosConfigurations.\"{}\" = {{ }}; }};\n}}\n",
            hostname()
        ),
    )
    .unwrap();
    git(&checkout, &["init", "--quiet", "--initial-branch", "main"]);
    git(&checkout, &["add", "flake.nix"]);
    sh(
        "nix",
        &[
            "flake",
            "lock",
            &format!("git+file://{}", checkout.display()),
        ],
    );
    commit(&checkout, "init");

    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let log = dir.join("nh.log");
    write_script(
        &bin.join("nh"),
        &format!(
            r#"#!/usr/bin/env bash
echo "$* @ $(git -C '{checkout}' rev-parse --short HEAD)" >> '{log}'
[[ -z ${{NXF_TEST_NH_STDOUT:-}} ]] || printf '%s\n' "$NXF_TEST_NH_STDOUT"
[[ -z ${{NXF_TEST_NH_STDERR:-}} ]] || printf '%s\n' "$NXF_TEST_NH_STDERR" >&2
[[ -z ${{NXF_TEST_NH_ENV:-}} ]] || env > "$NXF_TEST_NH_ENV"
if [[ -n ${{NXF_TEST_NH_PIDS:-}} ]]; then
    (
        if [[ -n ${{NXF_TEST_NH_STUBBORN:-}} ]]; then trap '' TERM; else trap 'echo TERM > "$NXF_TEST_NH_PIDS.term"; exit' TERM; fi
        echo "$$ $BASHPID" > "$NXF_TEST_NH_PIDS"
        sleep 300 &
        wait
    ) &
fi
[[ -z ${{NXF_TEST_NH_STDIN:-}} ]] || cat "/proc/$PPID/fd/0" > "$NXF_TEST_NH_STDIN"
if [[ -n ${{NXF_TEST_NH_TTY:-}} ]]; then
    stty size < /dev/tty > "$NXF_TEST_NH_TTY.start"
    IFS= read -r -n 5 typed < /dev/tty
    printf '%s' "$typed" > "$NXF_TEST_NH_TTY.typed"
    stty size < /dev/tty > "$NXF_TEST_NH_TTY.end"
fi
if [[ -n ${{NXF_TEST_NH_WAIT:-}} ]]; then
    for _ in $(seq 3000); do [[ -e $NXF_TEST_NH_WAIT ]] && break; sleep 0.01; done
fi
[[ ${{NXF_TEST_NH_STATUS:-0}} == 0 ]] || exit "$NXF_TEST_NH_STATUS"
[[ $2 != ${{NXF_TEST_NH_FAIL_ACTION:-}} ]] || exit 3
ln -sfn "${{NXF_TEST_BUILD:-{root}/system}}" "${{@: -1}}"
"#,
            checkout = checkout.display(),
            log = log.display(),
        ),
    );
    let systemctl = bin.join("systemctl");
    write_script(&systemctl, "#!/bin/sh\nexit 0\n");
    // Status asks nixos-version about a system that no build record names.
    write_script(
        &bin.join("nixos-version"),
        "#!/bin/sh\n[ \"$1\" = --configuration-revision ] && echo mock-revision\n",
    );

    let state = dir.join("state");
    let updater = dir.join("updater");
    // A home of its own keeps the user's Nix cache and settings out of a run.
    let home = dir.join("home");
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let mut env: BTreeMap<String, String> = GIT_ENV
        .iter()
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect();
    for (name, value) in [
        ("NXF_FLAKE", checkout.display().to_string()),
        ("XDG_STATE_HOME", state.display().to_string()),
        ("NXF_SYSTEM", dir.join("no-system").display().to_string()),
        ("NXF_UPDATER_STATE", updater.display().to_string()),
        ("NXF_SYSTEMCTL", systemctl.display().to_string()),
        (
            "NXF_BOOTED",
            dir.join("no-booted-system").display().to_string(),
        ),
        (
            "NXF_HEALTH_DIR",
            dir.join("no-health-checks").display().to_string(),
        ),
        ("NXF_HOOKS_DIR", dir.join("no-hooks").display().to_string()),
        ("NO_COLOR", "1".to_string()),
        // Empty: tasks run here, also on a machine that has the socket of the module.
        ("HOME", home.display().to_string()),
        ("XDG_CACHE_HOME", home.join(".cache").display().to_string()),
        (
            "XDG_CONFIG_HOME",
            home.join(".config").display().to_string(),
        ),
        (
            "XDG_DATA_HOME",
            home.join(".local/share").display().to_string(),
        ),
        ("LC_ALL", "C".to_string()),
        ("TZ", "UTC".to_string()),
        ("PATH", path),
    ] {
        env.insert(name.to_string(), value);
    }
    Fixture {
        dir,
        checkout,
        log,
        state,
        updater,
        systemctl,
        env,
        unset: Vec::new(),
    }
}

impl Fixture {
    /// Adds environment for nxf, such as NXF_SYSTEM.
    pub fn with(mut self, name: &str, value: impl AsRef<Path>) -> Self {
        self.set(name, value);
        self
    }

    pub fn set(&mut self, name: &str, value: impl AsRef<Path>) {
        self.env
            .insert(name.to_string(), value.as_ref().display().to_string());
    }

    /// Takes a variable away from nxf, also when the caller has it.
    pub fn unset(&mut self, name: &str) {
        self.env.remove(name);
        self.unset.push(name.to_string());
    }

    /// Sets the fixture's variables on a command, after it removed those of
    /// the caller that would change what nxf or Git does, and the unset ones.
    fn environment(&self, command: &mut Command) {
        for name in INHERITED {
            command.env_remove(name);
        }
        forget_git(command);
        for name in &self.unset {
            command.env_remove(name);
        }
        command.envs(&self.env);
    }

    pub fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(NXF);
        command.args(args).stdin(Stdio::null());
        self.environment(&mut command);
        command
    }

    pub fn run(&self, args: &[&str]) -> Ran {
        Ran::from(self.command(args).output().unwrap())
    }

    /// nxf in a pseudo-terminal of the given width; stderr joins stdout.
    pub fn terminal_command(&self, width: usize, args: &[&str]) -> Command {
        let mut script = Command::new("script");
        script
            .args(["--quiet", "--return", "--command"])
            .arg(format!(
                "stty cols {width} rows 24; exec '{NXF}' {}",
                args.join(" ")
            ))
            .arg("/dev/null")
            .stdin(Stdio::null());
        self.environment(&mut script);
        script
    }

    /// Runs nxf in that pseudo-terminal to its end.
    pub fn terminal(&self, width: usize, args: &[&str]) -> Ran {
        Ran::from(self.terminal_command(width, args).output().unwrap())
    }

    pub fn locked(&self, input: &str) -> String {
        let lock: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(self.checkout.join("flake.lock")).unwrap(),
        )
        .unwrap();
        lock["nodes"][input]["locked"]["rev"]
            .as_str()
            .unwrap()
            .to_string()
    }

    pub fn short(&self, input: &str) -> String {
        self.locked(input)[..12].to_string()
    }

    /// Bumps the given inputs to a new commit.
    pub fn bump(&self, inputs: &[&str]) {
        for input in inputs {
            let repo = self.dir.join(input);
            let version: u32 = std::fs::read_to_string(repo.join("v"))
                .unwrap()
                .parse()
                .unwrap();
            std::fs::write(repo.join("v"), (version + 1).to_string()).unwrap();
            commit(&repo, "bump");
        }
    }

    pub fn head(&self) -> String {
        git(&self.checkout, &["rev-parse", "HEAD"])
    }

    pub fn short_head(&self) -> String {
        git(&self.checkout, &["rev-parse", "--short", "HEAD"])
    }

    pub fn tree(&self) -> String {
        git(&self.checkout, &["rev-parse", "HEAD^{tree}"])
    }

    pub fn porcelain(&self) -> String {
        git(&self.checkout, &["status", "--porcelain"])
    }

    pub fn nh_calls(&self) -> Vec<String> {
        std::fs::read_to_string(&self.log)
            .map(|log| log.lines().map(str::to_string).collect())
            .unwrap_or_default()
    }

    /// The nh action of every call, such as `build`.
    pub fn nh_actions(&self) -> Vec<String> {
        self.nh_calls()
            .iter()
            .map(|call| call.split(' ').nth(1).unwrap_or("").to_string())
            .collect()
    }

    pub fn systems(&self) -> PathBuf {
        self.state.join("nxf/systems")
    }

    /// Records that the checkout's current tree built the given system.
    pub fn record_build(&self, system: &Path) {
        let systems = self.systems();
        std::fs::create_dir_all(&systems).unwrap();
        let link = systems.join(self.tree());
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(system, link).unwrap();
    }

    pub fn save_update(&self, report: serde_json::Value) {
        std::fs::create_dir_all(&self.updater).unwrap();
        std::fs::write(self.updater.join("update.json"), report.to_string()).unwrap();
    }
}

pub struct Systems {
    pub one: PathBuf,
    pub two: PathBuf,
}

/// Two distinct store paths standing in for built systems.
pub fn fake_systems() -> &'static Systems {
    static SYSTEMS: OnceLock<Systems> = OnceLock::new();
    SYSTEMS.get_or_init(|| {
        let dir = temp_dir("systems");
        let add = |name: &str, content: String| {
            let path = dir.join(name);
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(path.join("file"), content).unwrap();
            PathBuf::from(sh("nix-store", &["--add", path.to_str().unwrap()]))
        };
        // Kilobytes: a NAR pads small files, so a few bytes more would not
        // make the closure of `two` larger than that of `one`.
        let numbers: Vec<String> = (1..=2000).map(|number| number.to_string()).collect();
        let systems = Systems {
            one: add("one", "one".to_string()),
            two: add("two", numbers.join(" ")),
        };
        let _ = std::fs::remove_dir_all(&dir);
        systems
    })
}

/// The versions of the input sources kept as roots in the state, sorted.
/// Each root leads into the Nix store.
pub fn kept_sources(fx: &Fixture) -> Vec<String> {
    let mut versions: Vec<String> = std::fs::read_dir(fx.state.join("nxf/sources"))
        .map(|entries| {
            entries
                .map(|entry| {
                    let source = std::fs::canonicalize(entry.unwrap().path()).unwrap();
                    assert!(source.starts_with("/nix/store"), "{}", source.display());
                    std::fs::read_to_string(source.join("v")).unwrap()
                })
                .collect()
        })
        .unwrap_or_default();
    versions.sort();
    versions
}

/// Internal-json lines as Nix prints them.
pub fn events(records: &[serde_json::Value]) -> String {
    records
        .iter()
        .map(|record| format!("@nix {record}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Puts a program in front of the real one on PATH that logs the arguments of
/// each call, one line a call, and returns that log. A fixture's mock nh runs
/// `git rev-parse --short`, which counts as a call of the spy on git.
pub fn spy(fx: &Fixture, program: &str) -> PathBuf {
    let path = std::env::var("PATH").unwrap();
    let real = path
        .split(':')
        .map(|dir| Path::new(dir).join(program))
        .find(|candidate| candidate.is_file())
        .unwrap_or_else(|| panic!("no {program} on PATH"));
    let log = fx.dir.join(format!("{program}.calls"));
    write_script(
        &fx.dir.join("bin").join(program),
        &format!(
            "#!/bin/sh\necho \"$*\" >> '{}'\nexec '{}' \"$@\"\n",
            log.display(),
            real.display()
        ),
    );
    log
}

/// The calls a spy logged so far.
pub fn calls(log: &Path) -> Vec<String> {
    std::fs::read_to_string(log)
        .map(|text| text.lines().map(str::to_string).collect())
        .unwrap_or_default()
}

/// Gives the flake in the checkout these configurations, each a name and
/// the Nix text of its body, and commits: nxf reads what is committed.
#[track_caller]
pub fn configurations(fx: &Fixture, configurations: &[(&str, &str)], message: &str) {
    let file = fx.checkout.join("flake.nix");
    let text = std::fs::read_to_string(&file).unwrap();
    let outputs: String = configurations
        .iter()
        .map(|(name, body)| format!("nixosConfigurations.\"{name}\" = {{ {body} }}; "))
        .collect();
    let (before, rest) = text.split_once("  outputs = ").expect("an outputs line");
    let (_, after) = rest.split_once('\n').expect("the end of the outputs line");
    std::fs::write(
        &file,
        format!("{before}  outputs = _: {{ {outputs}}};\n{after}"),
    )
    .unwrap();
    commit(&fx.checkout, message);
}

/// Sets `services.nxf.autoUpdate` of the configuration in the checkout: nxf
/// reads the strategies from what is committed.
#[track_caller]
pub fn strategies(fx: &Fixture, settings: &str) {
    let body = format!("config.services.nxf.autoUpdate = {settings};");
    configurations(fx, &[(&hostname(), &body)], "strategies");
}

/// What the automatic update saved last.
pub fn saved(fx: &Fixture) -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(fx.updater.join("update.json")).unwrap()).unwrap()
}

/// The task and the outcome of each result in a saved report, in order.
pub fn outcomes(report: &serde_json::Value) -> Vec<(String, String)> {
    report["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|result| {
            pair(
                result["task"].as_str().unwrap(),
                result["outcome"].as_str().unwrap(),
            )
        })
        .collect()
}

/// Runs a command whose standard error shows `line` while it is held back:
/// asserts that the line is there before `release` exists, then makes the
/// file, and returns what the command printed.
#[track_caller]
pub fn run_held(mut command: Command, line: &str, release: &Path) -> Ran {
    use std::io::{BufRead, BufReader, Read};
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let out = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stdout.read_to_string(&mut text);
        text
    });
    let (sender, lines) = std::sync::mpsc::channel();
    let stderr = child.stderr.take().unwrap();
    let err = std::thread::spawn(move || {
        let mut text = String::new();
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            text.push_str(&line);
            text.push('\n');
            let _ = sender.send(line);
        }
        text
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let mut seen = Vec::new();
    while !seen.iter().any(|said: &String| said.contains(line)) {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        match lines.recv_timeout(left) {
            Ok(said) => seen.push(said),
            Err(_) => {
                let _ = child.kill();
                panic!("<{line}> was not said before the release; saw {seen:?}");
            }
        }
    }
    std::fs::write(release, "").unwrap();
    let status = child.wait().unwrap();
    Ran {
        code: status.code().unwrap_or(-1),
        stdout: out.join().unwrap(),
        stderr: err.join().unwrap(),
    }
}

/// The details of a result: what the task said, one entry for each line.
pub fn details(result: &serde_json::Value) -> Vec<String> {
    result["details"]
        .as_array()
        .unwrap()
        .iter()
        .map(|line| line.as_str().unwrap().to_string())
        .collect()
}

/// Asserts that some detail of a result holds the text.
#[track_caller]
pub fn assert_detail(result: &serde_json::Value, part: &str) {
    let lines = details(result);
    assert!(
        lines.iter().any(|line| line.contains(part)),
        "expected <{part}> in {lines:?}"
    );
}

pub fn pair(task: &str, outcome: &str) -> (String, String) {
    (task.to_string(), outcome.to_string())
}

/// The status of a check in the doctor's output.
pub fn status_of(output: &str, check: &str) -> Option<&'static str> {
    output.lines().find_map(|line| {
        let mut columns = line.split_whitespace();
        let first = columns.next()?;
        if first == check {
            return match columns.next()? {
                "ok" => Some("ok"),
                "warn" => Some("warn"),
                "failed" => Some("fail"),
                _ => None,
            };
        }
        let status = match first {
            "✓" => "ok",
            "!" => "warn",
            "✗" => "fail",
            _ => return None,
        };
        (columns.next()? == check).then_some(status)
    })
}

/// Owned names from literals, such as those of inputs.
pub fn names(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

/// Takes away where an input comes from: its update cannot be fetched.
pub fn lose(fx: &Fixture, input: &str) {
    std::fs::rename(fx.dir.join(input), fx.dir.join(format!("{input}.gone"))).unwrap();
}

#[track_caller]
pub fn assert_contains(text: &str, part: &str) {
    assert!(text.contains(part), "expected <{part}> in:\n{text}");
}

#[track_caller]
pub fn assert_lacks(text: &str, part: &str) {
    assert!(!text.contains(part), "unexpected <{part}> in:\n{text}");
}

pub mod api;
pub fn machine() -> Fixture {
    let systems = fake_systems();
    let mut fx = fixture()
        .with("NXF_INPUT", "path:./nxf")
        .with("NXF_TEST_BUILD", &systems.two);
    let running = fx.dir.join("running");
    std::os::unix::fs::symlink(&systems.one, &running).unwrap();
    fx.set("NXF_SYSTEM", running);
    append(
        &fx.dir.join("bin/nh"),
        "\nif [[ $2 == test ]]; then ln -sfn \"$3\" \"$NXF_SYSTEM\"; fi\n",
    );
    let path = fx.checkout.join("flake.nix");
    let source = std::fs::read_to_string(&path).unwrap().replacen(
        "{\n",
        "{\n  inputs.nxf.url = \"path:./nxf\";\n",
        1,
    );
    std::fs::write(path, source).unwrap();
    std::fs::create_dir(fx.checkout.join("nxf")).unwrap();
    std::fs::write(fx.checkout.join("nxf/flake.nix"), "{outputs = _: {};}").unwrap();
    git(&fx.checkout, &["add", "."]);
    sh("nix", &["flake", "lock", fx.checkout.to_str().unwrap()]);
    commit(&fx.checkout, "managed");
    fx.record_build(&systems.one);
    fx
}
