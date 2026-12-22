# Contributing to nxf

Rules agreed while building nxf and its predecessor glue. Keep to them, or
change them here first.

## Scope

nxf manages independent NixOS machine flakes. Keep deployment-specific policy
in the machine's modules. Follow [ADR-1](docs/decisions/adr-1-machine-flakes.md)
through [ADR-7](docs/decisions/adr-7-management-trust.md).

## Management boundary

- Every operator request uses a named mTLS context, including loopback.
  Enforce roles for every RPC. Keep credentials and the editor on the client.
- The service owns the private checkout, state and worker socket. Serialize
  changes on the machine and keep recovery independent of the listener.
- Reserve SSH for initial installation. Fleet upgrades use a dedicated RPC
  so a pending trial cannot be confirmed by automation.
- Keep installations repeatable and ask before erasing disks. Only an
  installation may reboot the machine.

## Layout

| Path | Responsibility |
| --- | --- |
| `flake.nix`, [nix/default.nix](nix/default.nix) | Flake inputs and public outputs |
| [nix/packages/](nix/packages/) | The wrapped Rust executable, installer provisioning tool and generated init module |
| [nix/lib/](nix/lib/) | Machine flake helpers for NixOS and runtime secret references |
| [nix/modules/nxf/](nix/modules/nxf/) | Service options, private worker, mTLS API, permissions and automatic updates |
| [nix/templates/](nix/templates/) | Generator and committed `nxf.nix` included in the executable by `nxf init` |
| [nix/checks/](nix/checks/) | Flake checks and NixOS VM tests |
| `src/main.rs`, `src/lib.rs` | Executable entry point and Rust module tree |
| [src/client/](src/client/) | Command routing, operator contexts, status and diagnostics |
| [src/machine/](src/machine/) | Editable files, machine requests, activation, rollback and recovery |
| [src/platform/](src/platform/) | Git, NixOS, lockfiles, environment, processes, state and time |
| [src/provision/](src/provision/) | Machine initialization, installation, SSH hosts and rollout |
| [src/terminal/](src/terminal/) | Text, progress and terminal output |
| [src/transport/](src/transport/) | Machine API and mTLS transport |
| [src/updates/](src/updates/) | Automatic updates, policies, hooks, health and results |
| `proto/machine.proto`, `build.rs` | Wire protocol and code generation |
| [tests/](tests/) | Integration tests grouped like `src/`, with shared fixtures in `common/` |
| [docs/decisions/](docs/decisions/), [feature guide](docs/features/README.md) | Architecture decisions, behavior and acceptance scenarios |
| [scripts/](scripts/), [.github/workflows/](.github/workflows/) | Release tooling, its tests and CI |

- The version lives in `Cargo.toml`; the package reads it. Releases bump the
  patch version automatically. Set a higher minor or major version explicitly
  for changes that need one; see [Releases](#releases).
- `git.rs`, `flake.rs` and `nixos.rs` each wrap one tool and do not use each
  other. They may use `output.rs` for progress and failure diagnostics, and
  `env.rs`, `process.rs` and `state.rs`, which uses none of the three modules. The
  tasks and the status report wire them together.
- The output of a streamed tool is never kept whole: `output::stream` keeps
  the last lines of it, as many as a failure shows, and reads a line longer
  than 64 KiB in pieces; an event of the tool that long is dropped. A run
  evaluates its configuration once, and a command reads the history of Git
  only to show it.
- Every variable of the environment that nxf reads is named in `env.rs` and read through it.
  Keep process execution in `process.rs` and installer SSH calls in `ssh.rs`.
- A failure of a program has the shape `<program> exited with status N.` with
  the last eight lines the program said beneath it; an outcome prints those
  lines first and the exit line after them. A failure of a step of the remote
  installation names the step and not a program: it has the shape
  `<step> failed`, with the last lines beneath.
- nxf calls the `git`, `nix` and `nh` programs. It does not link their
  libraries, so hooks, identities and configuration behave as on the command
  line. The installer uses OpenSSH, tar and the NixOS installation tools.

## Feature descriptions

Start with the [feature guide](docs/features/README.md) and link new briefs there.

- Keep a short brief for each new or changed feature in
  `docs/features/<feature>.md`, and keep it current when the behaviour
  changes.
- A brief holds, in this order: a one-line summary; `Brief`, with the problem
  and who has it, the resulting behaviour and a `Boundaries:` list;
  `Acceptance scenarios`; `Existing verification`.
- `Acceptance scenarios` is a table of ID, Given, When and Then, a template
  for acceptance tests. A When is one action. A Then can be observed: the
  text of a row or of the outcome, the exit status, a state that a command
  shows, or what a stand-in program was asked to run.
- `Existing verification` maps every scenario ID to the test that covers it,
  by name, or says that no automated test covers it. A run by hand is
  recorded with the nxf version and the commit it ran on, and with what was
  seen. Keep detailed [rollout records](docs/verification/rollout.md) separate
  and link them from the relevant brief.

## Commands and RPCs

Define commands in `src/client/cli.rs` and typed machine operations in
`proto/machine.proto`. Resolve targets on the client. Validate the RPC and
authorize it in `src/transport/rpc.rs` before dispatch. The service accepts
fixed operations only. The systemd timer and recovery worker are internal
entry points. Cover authorization and transaction behavior in tests.

## Output

- For status, diagnostics and machine operations use `output::table`.
  Put the target first, use uppercase headers and spell out the state.
  Keep JSON independent of terminal formatting. Preserve the target when
  offering commands to confirm or cancel a remote trial.

- Four levels, each with one indentation and one style: the outcome (column
  0, bold and coloured, once, last), phase and section headings (column 0,
  bold), facts (indented by 2, plain), and support (muted). Use the functions
  of `src/terminal/output.rs`; do not print with other indentation or styles.
- What matters most is plain or stronger; what merely accompanies it is muted.
  The cause of a failure is never muted.
- One run has one outcome line. Do not repeat it as a phase result.
- Labels are capitalised words without a colon, padded to `output::LABEL`.
  Names that sit in the label column, such as inputs, widen it together.
- State is a mark, and colour only repeats the mark. The output must read the
  same with `NO_COLOR`.
- A row says what happened to one thing. Do not announce work that a row will
  report; show it with `output::pending` while it runs.
- Reformat what other tools print into facts; do not pass their layout on.
- Errors of the command line have the shape of every failure: the cause as
  the outcome, then facts that help to resolve it. What clap refuses is
  printed in that shape too and exits with status 2. Help that is asked for
  is printed as clap prints it. With `--json` the same cause and facts are
  also the one object `{"error", "details"}` on standard output.
- A command with `--json` that shows progress keeps standard output for its
  one JSON document (`output::data`) and sends the rest, as it comes, to
  standard error (`output::divert`). A test holds a tool back and asserts its
  line before releasing it.

## Tests

- `just test` runs all tests; `just check` also checks the format of the Rust
  and the Nix sources and runs the lints and the flake checks. CI runs
  `just check`.
- Each `tests/<area>/main.rs` is a Cargo integration test target. Run one
  area with `just test --test transport` or one module with
  `just test --test transport rpc::`. Tests that change the process
  environment are in `tests/environment.rs`; they hold one lock and start no
  nxf process. Peak memory checks run in a separate binary from
  `tests/stream_memory.rs` because they measure the entire process.
  Shared fixtures are in `tests/common/mod.rs`.
- Give a test a short name that does not repeat the file name, and a doc
  comment that says what must hold.
- Add or update tests with every change of behaviour.
- The installation of a real machine cannot be a test here. After a change to
  `install.rs` or `rollout.rs`, run `nxf rollout` against a virtual
  machine that starts as another system, and run it a second time.
- `tests/provision/rollout.rs` plays an installation without a machine. Its mock ssh
  keeps the files it is sent, reports a host key as the JSON of `nxf install
  --json` and answers as a managed machine from then on. A mock `nix` names
  the source of the template and does nothing on `nix copy`; a test that looks
  at what `nix copy` is given puts a `nix` of its own in its place that
  records it. This does not replace the run against a virtual machine.
- Tests never touch the machine. End-to-end tests use the throwaway flake and
  the mock nh, and variables of the environment stand in for what belongs to
  the machine. The shipped program reads them too.

  | Stand-in | Stands in for |
  | --- | --- |
  | `NXF_SYSTEM` | The running system, `/run/current-system` |
  | `NXF_BOOTED` | The booted system, `/run/booted-system` |
  | `NXF_UPDATER_STATE` | The updater's state, `/var/lib/nxf` |
  | `NXF_SYSTEMCTL` | The `systemctl` used for trial recovery checks and `install --reboot` |
  | `NXF_HEALTH_DIR` | The directory of the health checks, `/etc/nxf/health.d`; `health.conf` is read beside it |
  | `NXF_HOOKS_DIR` | The directory of the two hooks, `/etc/nxf/hooks` |
  | `NXF_SSH` | The `ssh` program |
  | `NXF_INSTALL_ROOT` | Where the new system is mounted, `/mnt`; when it is set, install does not require root |
  | `NXF_INSTALLER` | The answer whether the system runs from memory: `yes`, anything else is no |
  | `NXF_DISKO` | The script of the disk layout |
  | `NXF_PACKAGE` | The package that rollout copies to the machines, for an nxf that does not run from the Nix store; `tests/provision/rollout.rs` sets it |

- These variables are settings, for an operator or the module:

  | Setting | Default | Sets |
  | --- | --- | --- |
  | `NXF_FLAKE` | `/etc/nixos` | The checkout of the machine flake |
  | `NXF_STATE` | `$XDG_STATE_HOME/nxf`, then `~/.local/state/nxf` | The per-user state |
  | `NXF_HOOK_TIMEOUT` | 60 | Seconds each hook has to end; the module sets it from `hooks.timeout` |
  | `NXF_SSH_CONNECT_TIMEOUT` | 10 | Seconds ssh has to connect to a machine |
  | `NXF_SSH_TIMEOUT` | 120 | SSH timeout for installation |
  | `NXF_UPGRADE_TIMEOUT` | 10800 | Seconds a machine has for `rollout --upgrade` |
  | `NXF_ROLLOUT_WAIT` | 600 | Seconds rollout waits for the installer, and then for the installed system, to answer |

  nxf sets `NXF_RESULTS` for the failure hook and does not read it.
- Use the disposable mTLS fixtures and a mock nh for activation tests. Keep live machines out of the test suite.

## Done

A change of behaviour is done when all of this holds:

- The version is bumped; see [Layout](#layout).
- Tests are added or updated, and `just check` passes; see [Tests](#tests).
- A change to `install.rs` or `rollout.rs` ran against a virtual machine;
  see [Tests](#tests).
- The brief of the feature is current; see
  [Feature descriptions](#feature-descriptions).
- The [README](README.md) describes the behaviour.
- `nix/templates/nxf.nix` is renewed when the options of the module changed; see
  [Layout](#layout).

## Releases

Every push to `main` automatically releases the checked revision. No manual
version bump, tag push, release PR, publishing token or release-page editing
is needed. Pull requests run checks without publishing.

The workflow runs the existing checks and release-automation tests, then
chooses a stable version:

- If `Cargo.toml` is newer than every existing stable version tag, use it.
- Otherwise increment the patch component of the highest stable tag.
- To choose a new minor or major release, update `Cargo.toml` and nxf's entry
  in `Cargo.lock` before merging. Prerelease versions are not automated.

When an automatic bump is needed, the workflow creates a release commit
containing only the two version changes, directly above the checked revision.
The release commit uses the Medusa GitHub identity, scoped to
that CI step without changing contributor Git configuration.
It pushes a `v<version>` tag, **not a commit back to `main`**. Thus `main` may
retain an older version; the tag is the authoritative released source.
Branch protection does not need a bot-push exception. Tag rules must permit
the workflow's `GITHUB_TOKEN` to create `v*` tags.

The same workflow continues directly after pushing the tag: tags pushed with
`GITHUB_TOKEN` do not start another Actions run. Native x86_64 and ARM64 Linux
runners check out the exact tagged commit, build the Nix package, check its
version, and export the complete runtime closure, its store path and SHA-256
checksums. Only after both uploads succeed is the draft published as latest.

All releases share one concurrency group: runs never publish simultaneously.
GitHub may replace pending runs during rapid pushes; the newest revision
includes those earlier changes. A failed build leaves an unpublished draft;
rerun failed jobs to finish it. A full rerun reuses the source revision's tag
and draft, and an already published release is left unchanged.

Manual matching `v<version>` tag pushes remain supported and run the same
checks and packaging. Do not move or delete published tags. The install
instructions in the README cover both flake and closure installs.
