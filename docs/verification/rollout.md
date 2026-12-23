# Manual rollout checks

These historical runs used SSH. Current fleet upgrades use mTLS. The SSH upgrade results below do not verify the current API.

## Installation

[Fleet installation over SSH scenarios](../features/rollout-install.md#acceptance-scenarios)

What a machine holds after an installation needs real machines with kexec,
disko, `nixos-install` and a restart.

### 0.23.0 · Managed NixOS to ZFS

The x86_64 package built from the sources in 6ed08f2 ran against an Incus
UEFI VM through a separate SSH jump host. The starting system was NixOS
on Btrfs, installed with nxf 0.22.0. Its installation record identified it
as managed. The fixture did not enable the management service.

- I31. With `--reinstall fxlab --json` the plan warned about disk erasure
  and stopped. Adding `--yes` started the nixos-images 25.11 kexec archive
  from a local file on the target. Rollout reconnected to the RAM installer,
  applied the template, restarted and verified the new SSH host key.
- N17. After reboot, rpool/root mounted at / and swift-current/host mounted
  at /mnt/fast/swift-current. Both pools were online and systemd reported
  running. The installed host used a different ZFS host ID from the installer.
  A separate 10 GiB read-only ext4 disk and its test file retained their
  original SHA-256 digests.
- I1. A second rollout without `--reinstall` reported one managed machine
  and zero installations.

This run covered the successful export path. The failed-export test uses
stand-ins. The live test did not cover SSH as a non-root user or ARM64.

### 0.13.0 · Three machines

I1 and I4 to I8 were run by hand against three Incus Ubuntu 24.04 VMs with
the default installer image, a template with a disko layout and the nxf
module, and SSH as root:

- The first run installed node-2 and node-3 from Ubuntu (I5). node-2 had its
  own files and node-3 the template alone (I6). The `--known-hosts` file had
  their Ubuntu keys replaced by the new ones (I7). node-1's files failed an
  assertion, so its installation failed after disko had erased its disks;
  the others were still installed and the command named node-1 (I8).
- The second run, with node-1's files fixed, found node-1 still in the
  installer and installed it from there (I4). A third run only probed the
  three machines (I1).

That run is recorded in commit 69bb112, where nxf is 0.13.0 and `src/` is
that of commit eb6f355. The record does not name the commit the nxf that ran
was built from, and it keeps none of the output. The run is not repeatable
in CI.

### 0.13.0 · Mock SSH

I10 and I11 were run by hand with nxf 0.13.0, built from commit 1905cce,
through a mock ssh that answers the probe. No machine was touched:

- I10, in a pseudo-terminal with the answer `no`: the outcome was
  `Nothing was changed`, the exit status was 1, and ssh had run only the
  probe on each machine.
- I11, with `--yes`, one machine that answered as a NixOS installer and one
  unreachable, both under addresses that do not resolve: the installation of
  the first was started and failed at `Copying nxf to the machine failed`.
  The outcome was `2 of 2 machines not rolled out` with
  `Not installed: node-1.`, and the exit status was 1. This shows that the
  unreachable machine is counted and not named. It does not show a completed
  installation beside it.

### 0.13.1 · Host keys and files

I1, I2 and I5 to I7 were run by hand with nxf 0.13.1, built from commit
0226ab0 of the branch of pull request #9 (squashed into commit e3d896f, whose
`src/` differs from it), against one Incus Ubuntu 24.04 VM with SSH as root, and with
`--files` and `--known-hosts`:

- Without `--yes` and without a terminal, rollout showed the plan and failed
  (I2, with one machine to erase).
- With `--yes` it started the installer from memory, founded the flake,
  installed, restarted the machine, and got the reported host key back (I5,
  and I6 for a machine with its own files). The Ubuntu key in the
  `--known-hosts` file was replaced, and the line of another machine was
  kept (I7).
- A second run only probed the machine and ended with
  `1 machine installed by nxf` (I1).

None of the output of that run is kept. The run is not repeatable in CI.

### 0.13.1 · Unattended installation

I1 and I5 to I7 were run by hand again with nxf 0.13.1, built from commit
306eb61 of the branch of pull request #9 (its `src/` is that of commit
e3d896f on `main`), against one Incus Ubuntu 24.04 VM with SSH as root, with `--files`,
`--known-hosts` and `--yes`:

- The plan row was `Ubuntu 24.04.5 LTS; it will be erased`. The rows of the
  phases were `Started from memory`, `Founded on the machine`, `Installed`
  and `Started, and its host key is the one it was given`. The outcome was
  `1 machine installed` (I5).
- The installed machine had its own files, the installation record and nxf
  0.13.1 (I6).
- The Ubuntu key in the `--known-hosts` file was replaced by the reported
  one, and the line of another machine was kept (I7).
- During the run the directory of the run was `nxf-rollout.<pid>.0` with the
  mode 700, and the file that `nix copy` got had the mode 600 and held the
  accepted key and the line of the user's `known_hosts`. Afterwards no
  directory of the run was left.
- A second run only probed the machine: its row was `installed by nxf` and
  the outcome was `1 machine installed by nxf` (I1).

The run is not repeatable in CI.

### 0.14.1 · Isolated home and temporary files

I1 and I5 to I7 were run by hand again with nxf 0.14.1, built from commit
336a4bb of the branch of pull request #12 (its `src/` is that of the head of
that branch), against one Incus Ubuntu 24.04 VM with SSH as root, with
`--files`, `--known-hosts` and `--yes`, a scratch `HOME` and `TMPDIR`, and a
template with a disko layout and the nxf module, pinned to that commit:

- The plan row was `Ubuntu 24.04.5 LTS; it will be erased`. The rows of the
  phases were `Started from memory`, `Founded on the machine`, `Installed`
  and `Started, and its host key is the one it was given`. The outcome was
  `1 machine installed`, with the revision `b28716fd9774` of the machine
  beside its name (I5).
- The installed machine had the file of its own in `/etc/nixos`, the
  installation record and nxf 0.14.1, and the commit of the flake that its
  `nxf status` named was the revision the run reported (I6).
- The Ubuntu key in the `--known-hosts` file was replaced by the key the
  machine answers with, and the line of another machine was kept. The
  `known_hosts` file of the scratch `HOME` was not changed, and the scratch
  `TMPDIR` was empty afterwards (I7).
- A second run only probed the machine: its row was `installed by nxf` and
  the outcome was `1 machine installed by nxf` (I1).
- `status`, `version`, `version --system`, `doctor`, `hold --for 1h` and
  `release` with `--config` each gave one row for the machine and an outcome
  that named the one machine.

The run is not repeatable in CI.

### 0.15.0 · Template overrides

I1, I4 to I7 and I26 were run by hand with nxf 0.15.0, built with
`nix build github:vbargl/nxf/1ea2dfffc8631e8796fff2130fae5567f1566fb6`,
against one Incus Ubuntu 24.04 VM with SSH as root. The template had a disko
layout, the nxf module pinned to that commit and an `identity.nix` that
`--files` replaced. The key pair was a throwaway one behind an `ssh` wrapper on
`PATH`, and `HOME` and `TMPDIR` were scratch directories. Both runs were
`nxf rollout --config hosts.toml --template path:<template> --files <dir>
--known-hosts <file> --yes --json`:

- Run 1 installed the machine in 2 minutes and 36 seconds. Standard output
  held only the JSON object, with `ok` true and the machine `installed`, with
  its `revision` and its `hostKey`. Standard error held the plan, the phases
  and the lines of the remote installation, written while it ran (I26, I5).
  The machine had the `identity.nix` and the `MARKER` file of its own in
  `/etc/nixos`, nxf 0.15.0, and a `status --json` that named the revision of
  the run (I4, I6). The Ubuntu key in the `--known-hosts` file was replaced by
  the key the machine answers with, and the line of another machine was kept.
  The `known_hosts` file of the scratch `HOME` was not changed, and `TMPDIR`
  was empty afterwards (I7).
- Run 2 only probed the machine. Standard output was the object with `ok` true
  and the machine `managed`. Standard error was the row `installed by nxf` and
  the outcome `1 machine installed by nxf`. The `--known-hosts` file was not
  changed (I1).
- `status --json --config` printed the `status --json` of the machine under
  its name, with the revision of the run.

The run is not repeatable in CI.

### 0.16.0 · Machine files

I1 and I5 to I7 were run by hand again with nxf 0.16.0, built with
`nix build github:vbargl/nxf/64ee1e62811e6d072944d034c1618641dcaed804`,
whose `src/` is that of the head of the branch, against one Incus Ubuntu 24.04 VM
with SSH as root. The template had a disko
layout and the nxf module pinned to that commit, and `--files` held a
`host.nix` for the machine. The key pair was a throwaway one behind an `ssh`
wrapper on `PATH`, and `HOME` and `TMPDIR` were scratch directories. Both runs
were `nxf rollout --config hosts.toml --template path:<template>#machine
--files <dir> --known-hosts <file> --yes`:

- Run 1 installed the machine in 3 minutes and 16 seconds. The plan row was
  `Ubuntu 24.04.5 LTS; it will be erased`. The rows of the phases were
  `Started from memory`, `Founded on the machine`, `Installed` and `Started,
  and its host key is the one it was given`. The outcome was `1 machine
  installed`, with the revision `cf7a8af34d25` (I5). `/etc/nixos` on the
  machine held the `host.nix` of its own, `/etc/machine-marker` had its text,
  the installation record was there, nxf was 0.16.0, and its `status --json`
  named the revision of the run, with `matches` true (I6). The Ubuntu key in
  the `--known-hosts` file was replaced by the key the machine answers with,
  and the line of another machine was kept. The `known_hosts` file of the
  scratch `HOME` was not changed, and `TMPDIR` was empty afterwards (I7).
- Run 2 only probed the machine. Its row was `installed by nxf`, the outcome
  was `1 machine installed by nxf`, and the `--known-hosts` file was not
  changed (I1).

The run is not repeatable in CI.

## Upgrades

[Fleet upgrades over SSH scenarios](../features/rollout-upgrade.md#acceptance-scenarios)

U1 to U5 and U7 were also run by hand against three Incus NixOS VMs, each
with its own machine flake, a local Git input changed per machine and SSH as
root; a broken input made the build fail through an assertion of the
configuration. That run is recorded in commit eb6f355, where nxf is 0.13.0.
The record does not name the commit the nxf that ran was built from, and it
keeps none of the output. The run is not repeatable in CI.

The exit statuses and texts of U6 were seen by hand with nxf 0.13.0, built
from commit 1905cce, through a mock ssh that was not called.
