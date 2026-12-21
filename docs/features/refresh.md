Refresh input sources on demand during a manual update.

## Brief

An operator updating inputs may need upstream changes immediately instead of
waiting for Nix's fetcher cache to expire. `nxf update --refresh` and
`nxf upgrade --refresh` pass Nix's `--refresh` to each selected input update.
The flag can appear before or after task names and works through the task socket.

Boundaries:

- Without the flag, Nix's normal caching applies; unattended updates are unchanged.
- Named inputs still limit which inputs are updated.
- This uses Nix refresh semantics; it neither deletes store paths nor forces
  unchanged inputs to build again.
- The flag affects only input updates, not other tasks.
- Dry runs never update inputs.

## Acceptance scenarios

| ID | Given | When | Then |
| --- | --- | --- | --- |
| R1 | A flake with two inputs | Run `nxf update --refresh` | Both Nix input-update calls include `--refresh` |
| R2 | A flake with two inputs | Run `nxf --refresh update b` | Only input b is updated, with `--refresh` |
| R3 | A flake with two inputs | Run `nxf update` | Neither input-update call includes `--refresh` |
| R4 | A flake with two inputs | Run `nxf upgrade a --refresh --json` | Input a's update includes `--refresh` and the run succeeds |
| R5 | A flake with two inputs | Run `nxf update --refresh --dry-run` | No input update or build runs |
| R6 | A machine using the task socket | Run `nxf update a --refresh --json` | The server's Nix input-update call includes `--refresh` |

## Existing verification

- R1–R4: `tests/updates/tasks.rs::refresh`.
- R5: `tests/updates/tasks.rs::refresh_dry_run`.
- R6: `tests/transport/socket.rs::refresh`.
