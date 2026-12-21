# Feature guide

Choose a task to find its behavior, acceptance scenarios and test coverage.
For command examples, see the [operator guide](../../README.md).

## Install machines

**[Local installation](local-install.md)**<br>
Run `nxf install` from a NixOS installer to install one machine from its flake.

**[Fleet installation over SSH](rollout-install.md)**<br>
Use `nxf rollout` to install unmanaged machines from a shared template.

## Manage changes

**[Fleet upgrades over SSH](rollout-upgrade.md)**<br>
`nxf rollout --upgrade` upgrades one machine first, then the rest in batches.

**[Machine management](machine-management.md)**<br>
Edit a machine’s flake, try an upgrade and recover over the local socket or mTLS API.

**[Automatic updates](automatic-updates.md)**<br>
The timer updates a machine and restores its previous system if health checks fail.

**[Refreshing flake inputs](input-refresh.md)**<br>
In standalone mode, use `--refresh` to check upstream sources before the Nix fetcher cache expires.

## Understand local state and permissions

**[Shared build records](build-records.md)**<br>
Map a checkout’s Git tree to the NixOS system it produced, across users and the updater.

**[Local task socket](task-socket.md)**<br>
The Unix socket runs local requests as the service user `nxf`.
