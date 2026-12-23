# nxf

`nxf` manages each NixOS machine's own Git flake in `/etc/nixos`.
The machine owns its pins, activation and recovery. See [the machine flake](#nixos-module) for a minimal configuration.

## Direct management

All management commands use the [machine API](docs/features/machine-management.md)
over gRPC with mutual TLS, including requests to this computer. The default
listener is `127.0.0.1:7443`. The module leaves the firewall unchanged.

1. Prepare credentials on the operator computer. Choose a new private
   directory outside your Git checkout.

   ```sh
   nxf provision pc --server-dir "$HOME/pc-pki"
   ```

2. [Install only the server directory](docs/features/machine-management.md#set-up-mutual-tls)
   as `/etc/nxf/pki` on the machine before enabling `services.nxf.enable`.
   Move `~/.local/share/nxf/operators/pc/ca-key.pem` to offline storage.
3. Register the machine and select it. The default certificate covers
   `localhost` for loopback or an SSH tunnel.

```sh
nxf config add pc --endpoint https://localhost:7443
nxf config use pc
nxf status
```

Without a selected context, pass `--context NAME`. A missing context,
unreachable endpoint or invalid credential stops the request.

| Action | Command |
| --- | --- |
| Inspect editable sources | `nxf read` |
| Edit and deploy | `EDITOR=vim nxf edit` |
| Try an upgrade for one minute | `nxf upgrade --try` |
| See the deadline | `nxf status` |
| Confirm a trial, or upgrade if none is pending | `nxf upgrade` |
| Cancel a trial or restore the previous generation | `nxf rollback` |

Use `nxf upgrade nixpkgs` to update one input. An upgrade without input names
confirms a pending trial using its existing build and lockfile. If the
deadline passes, the machine restores the previous system on its own.

### Migrating an existing machine

Replace `services.nxf.api.enable` and `services.nxf.managed` with
`services.nxf.enable = true;`. Keep your listener and credential paths.
Provision the server and client credentials before switching. Local group
membership no longer grants management access. Select an mTLS context even
on the same machine. Use `nxf edit`, `nxf upgrade` and `nxf rollback` for
changes. The server handles building and activation.

## One configuration

A machine flake holds the configuration of one machine. nxf builds
`nixosConfigurations.default`. When the flake has no configuration of that
name and exactly one of another name, nxf builds that one, so a flake that
names its configuration after the machine also works. Several configurations
without one named `default` are an error: nxf does not choose between them.

## Scripts

Use `--json` with status, upgrade, edit, rollback, install or rollout.
`nxf read` returns JSON. Check the exit status before consuming a result.
A fleet operation can return per-machine failures alongside successes.

## Status

`nxf status` shows the running and confirmed revisions, pending trial and
reboot indicator. `nxf status --json` includes the latest automatic update
outcomes. For the running flake commit alone use `nxf version --system`.
See [build records](docs/features/build-records.md) for revision matching.

## Doctor

`nxf doctor` runs diagnostics on the selected machine as the service user.
An admin certificate is required. `nxf version` prints the client version
even before the first machine is provisioned.

## Install

### Command only

With Nix and flakes enabled, install the package (x86_64 or ARM64 Linux):

```sh
nix profile install github:vbargl/nxf#nxf
nxf version
```

The package includes the runtime tools; this does not enable the NixOS service.

### Prebuilt releases

[GitHub Releases](https://github.com/vbargl/nxf/releases) provides a complete
Nix runtime closure for each supported architecture. On a machine with Nix,
download the matching `.nar.xz`, `.store-path` and `.sha256` files from the
same release, then, for example:

```sh
asset=nxf-v0.19.0-x86_64-linux
sha256sum --check "$asset.sha256"
xz --decompress --stdout "$asset.nar.xz" | sudo nix-store --import
nix profile install "$(cat "$asset.store-path")"
nxf version
```

Replace the version and architecture to match the download. These are Nix
packages, not standalone binaries or `.deb`/`.rpm` packages. Import requires
a trusted Nix user (usually root); it imports unsigned store paths, so only
import releases you trust. Checksums detect corruption, not publisher identity.
The closure includes runtime dependencies and needs no compilation. The
service and system configuration are still enabled through the module below.

### NixOS module

In `/etc/nixos/flake.nix`, use `nxf.lib.mkMachine` to build the machine's
`default` configuration. It imports the nxf module and passes `inputs` to
the machine's own modules. The machine selects its hardware and services.

```nix
{
  inputs.nxf.url = "github:vbargl/nxf";

  outputs = inputs@{ nxf, ... }: {
    nixosConfigurations.default = nxf.lib.mkMachine {
      inherit inputs;
      system = "x86_64-linux";
      modules = [
        ./hardware.nix
        ./configuration.nix
        { services.nxf.enable = true; }
      ];
    };
  };
}
```

The helper uses nxf's nixpkgs input. If the machine pins nixpkgs itself,
set `inputs.nxf.inputs.nixpkgs.follows = "nixpkgs";`. A machine that already
uses `nixpkgs.lib.nixosSystem` can import `nxf.nixosModules.default` directly.
Both forms leave services disabled until the machine enables them.

For the default checkout, `nxf.lib.secretPath "app/key"` returns the string
`/etc/nixos/secrets/app/key`. Use `nxf.lib.secretCredential "key" "app/key"`
as one item in a systemd service's `serviceConfig.LoadCredential`. The library
builds runtime references without reading secret values. See
[the library](nix/lib/default.nix) and [the repository layout](CONTRIBUTING.md#layout).

`services.nxf.enable` installs the command, enables the API and sets
`NXF_FLAKE` to `services.nxf.flake` (default `/etc/nixos`). The service account
owns the private checkout and state under `/var/lib/nxf`. It uses passwordless
sudo for activation. Enabling the automatic updater also enables the API.

The options of the module are not kept compatible between 0.x versions of nxf.

## Several machines

### Named mTLS contexts

Register a machine once. The endpoint must use HTTPS. The command stores
file paths and leaves the selected target unchanged.

```sh
nxf config add laptop --endpoint https://laptop.example.org:7443
nxf config
nxf status --context laptop
nxf status --all --inputs
```

By default, nxf looks for `ca.pem`, `admin.pem` and `admin-key.pem` in
`~/.local/share/nxf/operators/<name>/`. Pass `--ca`, `--cert` and `--key`
to use other files. The client stores contexts in
`$XDG_CONFIG_HOME/nxf/contexts.toml` (default `~/.config/nxf/contexts.toml`).

Use `--config FILE` to select a single TOML file for a command. For example,
`nxf config --config lab.toml use laptop` and `nxf status --config lab.toml`
share the same selection. An explicit file requires a selected context,
`--context NAME` or `status --all`. Relative PEM paths in the file resolve
from its directory.

Selecting a context changes the target of writes. Removing the active
context clears the selection and leaves the credentials on disk.

```sh
nxf config use laptop
nxf status
nxf status --context pc
nxf config remove laptop
```

`nxf status --all` queries all configured machines in
parallel. Failed machines keep their rows and the command exits nonzero.

Add `--inputs` to show a second table with one column per running input.
Use `--inputs nxf,personal` to select columns in that order. This also
works locally and with a named mTLS context.
In the input table, `-` means absent and `?` means unavailable. Remote
input revisions require an updated server and an admin certificate.
A reader certificate can query node status. Asking for input revisions with
it fails. With `--all`, the remaining nodes still report their results.
Use `nxf status --all --json` for one status or error per context.

### The hosts file

```toml
[hosts.node-1.ssh]
address = "10.0.0.11"
user = "root"        # default
port = 22            # default: what ssh decides

[hosts.node-1.k3s]   # not nxf's; ignored
role = "server"
```

nxf knows a list of SSH destinations and nothing about what the machines form
together. It reads `hosts.<name>.ssh` and ignores every other key and section
on every level, so another tool can keep its own data in the same file. A
name is unique by the form of the file. One file is one set of machines;
there are no groups, so another selection is another file. The format follows
the file name: `.toml`, `.json`, `.yaml` or `.yml`.

## Founding a machine flake

```sh
nxf init --template github:example/presets#machine                  # into /etc/nixos
nxf init ./staging/node-7 --template ./presets#machine
nxf init --template github:example/presets#machine --hardware
```

nxf does the mechanics; the template supplies the content. The template is
any flake template, named as for `nix flake init --template`, and its files
have no meaning to nxf. All nxf needs from the result is a flake with a
configuration under `nixosConfigurations`; see [One configuration](#one-configuration).

1. The directory is `NXF_FLAKE` or `/etc/nixos` unless one is given. It must
   be empty or not exist; init never writes into existing content.
2. The template is unpacked.
3. With `--hardware`, `hardware.nix` is written by `nixos-generate-config`,
   without file systems: the flake describes those. Use it on the machine
   itself.
4. With `--files <dir>`, the content of that directory is laid over the
   template: the machine's own values, such as its name or its secrets. nxf
   does not read them. What the template's `.gitignore` names stays out of
   the repository. A `<dir>` that is not a directory fails the command
   before anything is written.
5. `nxf.nix` is added: a module file that sets
   `services.nxf.autoUpdate.enable = true` and shows `services.nxf.flake` and
   the other options of `services.nxf.autoUpdate`, each commented out with its
   default. It comes from the nxf version that runs init. A template that
   brings its own `nxf.nix` keeps it.
6. The directory becomes a Git repository without a remote, the inputs are
   locked, and everything is committed. A repository for which Git has no
   identity gets `nxf`, without an e-mail, as its own.
7. The `tools` check and the checks of `nxf doctor` that concern the checkout
   run. When none of them failed, `module` says whether the configuration
   imports the nxf module.

A flake can be founded on another computer, in any directory, and copied to
the machine later: nothing in it has to match the computer that runs init.

`nxf.nix` only has an effect when the flake imports the nxf module. The
template does that with three lines, and keeping the `nxf` input up to date
is up to the owner of the flake, like every other input:

```nix
{
  inputs.nxf.url = "github:vbargl/nxf";

  outputs = { nixpkgs, nxf, ... }: {
    nixosConfigurations.default = nixpkgs.lib.nixosSystem {
      modules = [
        nxf.nixosModules.default
        ./nxf.nix
        ./configuration.nix
      ];
    };
  };
}
```

A template without these lines is founded all the same; the `module` check
then warns and names the lines to add.

## Installing a machine

### On the machine

For the feature brief and acceptance scenarios, see
[Local installation](docs/features/local-install.md).

```sh
nxf init /tmp/machine --template <flake>#<name> --hardware
nxf install /tmp/machine
```

`nxf install` runs on the machine itself, started from a NixOS installer:

1. It applies the disk layout of the configuration, which the
   [disko](https://github.com/nix-community/disko) module describes: the
   disks are erased, formatted and mounted. With `--mounted` it skips this and
   uses what is mounted at `/mnt`.
2. It copies the flake to `/etc/nixos` of the new system, as the same Git
   repository without a remote, and runs `nixos-install` from it.
3. It makes the SSH host key and prints it, and records the installation in
   `/var/lib/nxf/installed.json` and which system the flake built.

Provision [server credentials](docs/features/machine-management.md#set-up-mutual-tls) before the first boot. Omit `--reboot` if you need to do that by hand.

`--unmount` unmounts the target recursively and exports its ZFS pools once
each. This releases the installer’s ownership before the new host imports
them with its own host ID. A failed unmount or export stops the restart.
`--reboot` implies `--unmount` and restarts into the new system. `--json` prints the host key, the
system and the revision as JSON on standard output, and the text of the steps
on standard error, for scripts; see [Scripts](#scripts). Install needs root:
another user gets `Installing needs root`. It refuses outside an installer (a system that
runs from a disk), on a system that nxf manages (one it installed, or one
whose system has nxf, also when it runs from memory), with uncommitted
changes in the flake, and, with `--mounted`, into a target whose `/etc/nixos`
is not empty. A system runs from memory when the last `/` line of
`/proc/mounts` names a `tmpfs`, a `rootfs` or a `ramfs`. Inputs are fetched
on the machine, so a private input needs its credentials in the installer.

### From another computer

For the feature brief and acceptance scenarios, see
[Fleet installation over SSH](docs/features/rollout-install.md).

```sh
nxf rollout --config hosts.toml --template <flake>#<name> --files ./machines
```

`rollout` brings every machine of a [hosts file](#the-hosts-file) to the
same state: managed by nxf. It asks each machine what it is, and then:

| The machine is | Rollout |
| --- | --- |
| managed: installed by nxf, or with nxf in its system, whatever its root file system is | leaves it alone |
| a NixOS installer | installs it |
| another system, such as Ubuntu | starts a NixOS installer from memory (kexec), then installs it |
| not reachable | reports it and fails |

A machine with nxf only on its `PATH` is left alone too, unless it is a NixOS
installer.

By default, rerunning rollout skips managed machines, so
a second run only installs what the first one could not. Installing erases
disks, so rollout shows the plan and asks before it erases anything; `--yes`
confirms without a question, and without a terminal nothing is erased unless
`--yes` is given. Before the question rollout finds its own package and the
source of the template. A template that cannot be used, or an nxf that does
not run from the Nix store, fails the command: nothing is asked and nothing
is erased.

For each machine it installs, rollout copies this nxf and the template to
the machine, runs `nxf init --hardware` and `nxf install` there, restarts it,
and waits until the new system answers with the host key the installation
made. It waits up to `NXF_ROLLOUT_WAIT` seconds, 600 by default, for the
installer to answer, and as long again for the new system; a machine that
takes longer counts as failed and is named under `Not installed`. The flake
never exists on your computer. `--files <dir>` gives each machine the
content of `<dir>/<name>/`, laid over the template. The upload fails the
machine unless both tar and ssh end well: its row is `Sending the machine's
files failed`, and it is named under `Not installed`. A `<dir>` that is not a
directory is refused before any machine is asked. A machine without
`<dir>/<name>/` gets the template alone.

`--json` prints the machines and the outcome as JSON instead of the text, and
never asks: without `--yes` the machines to erase are not started. See
[Scripts](#scripts). The remote `nxf install` is run with `--json --unmount`, and
rollout reads its host key from that.

The outcome lists the host key of every installed machine as a `known_hosts`
line; `--known-hosts <file>` writes them into that file, replacing the key of
the system that was there before. When the file cannot be written, or the old
key cannot be removed, the machine stays installed and the other machines are
still installed. The row `Its host key was not written:` shows the cause, the
line of the machine is still printed, and the command fails. When the old key
cannot be removed, the new key is not added. `--kexec-url` names another
installer image.

Limits: the SSH user must be root. A machine that another user would install
is a failed row of the plan, `not installed: the SSH user must be root, and
its user id is <id>`. It is not installed, the other machines are, and the
command fails. The machine needs a way to the internet for the installer
image and the inputs. The first connection to a machine nobody has connected
to accepts its host key; a key that differs from one you already know is
refused. `nix copy`, which brings nxf and the template to the machine,
trusts the same keys: rollout writes them into one file and names it in
`NIX_SSHOPTS`. A `known_hosts` of yours that is there and cannot be read
fails the command before any machine is asked. The options of ssh name files
in the temporary directory, so rollout refuses one whose path holds
whitespace, a quote or a backslash, before any machine is asked; its message
calls any whitespace `a space`. It makes a directory of its own there for the
run, for its user alone, under the first of the names `nxf-rollout.<pid>.0`
to `nxf-rollout.<pid>.99` that is free. A directory that is there before is
never used and never changed. When the directory cannot be made, or every
name is taken, rollout fails before any machine is asked; `TMPDIR` names the
directory it is made in. The files in it are named by the place of a machine
in the list, not by its name.

### Reinstall one managed machine

```sh
nxf rollout --config hosts.toml --template ./templates#server --reinstall node-1
```

This **erases the disks selected by the template**. Only the exact inventory
name is probed, even when other machines need installation. The existing
system must be managed by nxf and reachable as root over SSH. Check its
host key, back up data and credentials, and use an address reachable from
the RAM installer without services on the old system.

After confirmation, nxf starts the installer with kexec and waits for it
to answer before running disko. Rollout unmounts the target and exports
its ZFS pools before reboot. If cleanup fails, inspect the installer over
SSH and finish cleanup before restarting. A failed rollout may already
have written the new system.

Use `--json` without `--yes` to see the plan without changing the machine.
Repeating a confirmed `--reinstall` erases the selected machine again.
Omit the flag for normal repeatable installation. If the machine is
already in the installer, use ordinary rollout with a single-host file.

### Upgrading machines

```sh
nxf rollout --upgrade --config contexts.toml --batch 3
nxf rollout --upgrade --config contexts.toml nixpkgs
```

The [fleet upgrade](docs/features/rollout-upgrade.md) targets every context
in this file, in name order. It upgrades the first machine alone, then runs
batches of up to `--batch` machines (default 1). A failure stops subsequent
batches. A fleet request cannot confirm a trial. Installation still uses
the [SSH hosts file](#the-hosts-file) to reach machines before the API exists.
Provision each machine's certificates separately before using the API.

## Automatic updates

Enable `services.nxf.autoUpdate.enable` for the systemd timer. Use
`nxf auto-update` to invoke the same policy over mTLS. A pending trial,
active hold, busy machine or failing check hook skips the run.
The service stages selected inputs, tests a candidate and confirms it after
health checks pass. See [automatic updates](docs/features/automatic-updates.md).

| Option under `services.nxf.autoUpdate` | Default | Meaning |
| --- | --- | --- |
| `schedule` | `*-*-* 00/6:00:00` | systemd calendar expression |
| `randomizedDelay` | `3600` | Seconds after the schedule within which the update starts |
| `fixedDelay` | `true` | Keep the same delay on every run, different for each machine |
| `updateTimeout` | `10800` | Seconds after which the update is stopped |
| `strategy` | `report` | What the update does with an input: `off`, `flag` or `report` |
| `inputs` | none | The strategy of single inputs, by name |
| `health.checks` | none | Scripts that must succeed after a switch |
| `health.timeout` | `300` | Seconds the checks have to pass |
| `health.interval` | `10` | Seconds between two rounds of checks |
| `hooks.check` | none | Script that is asked before an update starts |
| `hooks.failure` | none | Script that runs after a failed update, or an input to report |
| `hooks.timeout` | `60` | Seconds each of the two hooks has to end; the module sets `NXF_HOOK_TIMEOUT` from it, which is 60 when nothing sets it |
| `git.config` | none | Git settings of every task: identity, credential helpers, rewrites |
| `git.configFile` | none | The same as a Git configuration file (`include.path`) |
| `nixConfigFile` | none | nix.conf fragment with tokens for other fetchers |

Every duration is a whole number of seconds.

### Health checks

The configuration supplies the checks; nxf has none of its own. Each entry of
`health.checks` is a shell script, and modules can add their own entries:

```nix
services.nxf.autoUpdate.health.checks = {
  "10-units" = ''test -z "$(systemctl --failed --no-legend)"'';
  "20-k3s" = "systemctl is-active --quiet k3s";
};
```

The scripts become executables in `/etc/nxf/health.d`. After an automatic
switch nxf runs those of the new configuration in name order, and repeats the
round every `health.interval` seconds until all pass or `health.timeout` runs
out. A check that needs time, such as a node that becomes ready after a few
minutes, just fails until then. The two times are those of the new
configuration too: they are in `/etc/nxf/health.conf`, which the switch
replaces together with the scripts.

Each script runs with `set -e`: a check fails when any of its commands does.
Modules can each add lines to one check, and every line must succeed.

If health checks fail, nxf marks the candidate tree as unhealthy, attempts
to reactivate the previous system and records the outcome. A manual upgrade
uses explicit trial confirmation when requested.

### Hooks

The configuration has a say at two points of an automatic update: before it
starts, and after it failed. Each is one shell script. nxf has none of its
own, knows nothing about what they do, and has no other hooks.

```nix
services.nxf.autoUpdate.hooks = {
  check = ''
    test "$(curl --fail --silent https://example.org/rollout)" = open
  '';
  failure = ''
    curl --fail --silent --request POST --data @"$NXF_RESULTS" https://example.org/rollout/pause
  '';
};
```

- `hooks.check` becomes `/etc/nxf/hooks/check` and is asked before the update
  starts. When it fails, the run is skipped: it reports `skipped` with the
  last line the script printed, and nothing is fetched, built or activated.
  The run does not count as failed.
- `hooks.failure` becomes `/etc/nxf/hooks/failure`. It runs after a run in
  which a task failed, such as a switch or the health checks. It runs after
  a run that cannot go on, also when no task ran. It runs after a run that
  could not update an input whose [strategy](#strategies) is `report`. The
  file `$NXF_RESULTS` holds the results of the run, the same JSON as
  `/var/lib/nxf/update.json`. When the hook fails itself, that is reported,
  as the result `hook`.
- A hook fails when any of its commands does. Modules can each add lines to
  a hook, and the lines run in the order of the configuration.
- Each hook has `hooks.timeout` seconds; one that does not end is stopped and
  counts as failed.

### Holding updates

```sh
nxf hold --reason "waiting for the vendor fix"         # until released
nxf hold --reason "release week" --for 3d              # m, h, d or w
nxf hold --reason "release week" --until "2030-01-31 18:00"
nxf release
```

Holds survive restarts. They apply to automatic updates. An administrator
can inspect the reason through `nxf status` and clear it with `nxf release`.

### Strategies

- `off` skips the input during automatic updates.
- `flag` records a fetch failure and keeps the previous pin.
- `report` also triggers the failure hook.

A build failure rejects the entire candidate.

```nix
services.nxf.autoUpdate = {
  strategy = "report"; # every input without an entry below
  inputs = {
    work = "off";
    unstable = "flag";
  };
};
```

### Who runs it, and who may work with it

The API requires a client certificate with the `reader` or `admin` role.
Only the service account can connect to the private systemd worker.
The worker owns the transaction across listener restarts. See
[certificate rotation](docs/features/machine-management.md#rotate-certificates).

A flake that `nxf init` or `nxf install` founds belongs to whoever ran it,
usually root, because the user `nxf` exists only once the configuration is
active. The module hands it over when the machine starts, and after every
switch that changes the module.

Git gets the machine's own settings from `git.config`, or from a file named by
`git.configFile` (for example one committed beside the flake), not both. Every
task has them, by the timer and by hand, and so does every Git input that Nix
fetches for it.

The commits of the update carry the name `nxf` and the e-mail
`nxf@<hostname>.local`: they stay on the machine, and nobody receives mail
there. Set `user.name` and `user.email` for another identity, for example
when the machine flake is pushed to a server that wants an e-mail.

Inputs fetched with Git over HTTPS (`git+https://...`) take their tokens from
a credential helper. A file in the format of
[git-credential-store](https://git-scm.com/docs/git-credential-store), one
line for each server, is the simplest:

```
https://machine:TOKEN@git.example.org
```

```nix
services.nxf.autoUpdate.git.config = {
  "user.email" = "machine@example.org";
  "credential.helper" = "store --file=/run/secrets/nxf-git-credentials";
  # Asked when the file has no line for git.example.org.
  "credential.https://git.example.org.helper" = "/run/current-system/sw/bin/my-helper";
};
```

Git asks the helpers in the order of the settings, which `git.config` sorts by
key, and takes the first answer. `credential.helper` comes before
`credential.https://…`, so a file line for a host wins over that host's own
helper; leave the host out of the file. In `git.configFile` the order is the
file's own.

`github:`, `gitlab:` and tarball inputs are fetched by Nix itself. Give their
tokens in `nixConfigFile`, a nix.conf fragment:

```
access-tokens = github.com=TOKEN
```

Where the token files are is yours to choose: a directory beside the flake
that Git ignores, or secrets committed encrypted that sops-nix or agenix
decrypt. They must be outside the Nix store, the user `nxf` must be able to
read them, and nobody else should. Give each as a string: Nix copies a path
literal into the store.

Inputs over SSH also work. The service runs `ssh` in batch mode, and the user
`nxf` has no `~/.ssh`: its key and the host keys it must trust come from the
SSH configuration of the system, for example `programs.ssh.knownHosts` and a
`Match localuser nxf` block with an `IdentityFile` in
`programs.ssh.extraConfig`.

### Operating it

```sh
systemctl list-timers nxf-auto-update.timer
journalctl -u nxf-auto-update.service
sudo systemctl start nxf-auto-update.service   # update now
sudo systemctl stop nxf-auto-update.timer      # hold until the next boot or activation
nxf status                                     # the latest outcome
journalctl -u nxf-api.service -u 'nxf-worker@*'
```

## Development

The [feature guide](docs/features/README.md) groups acceptance scenarios and tests by task.

```sh
nix develop          # Rust, nh, Git, Nix, OpenSSH, util-linux, just and nixfmt
just test            # all tests
just check           # formatting, lints, tests and the flake checks
```

See [CONTRIBUTING.md](CONTRIBUTING.md) for the rules to follow when changing
nxf.

## License

MIT or Apache-2.0, at your option.
