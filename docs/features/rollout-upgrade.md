# Fleet upgrades over mTLS

Upgrade one context first, then upgrade the remaining machines in batches.

## Brief

`nxf rollout --upgrade --config contexts.toml` selects every context in the
specified file, ordered by name. Each machine needs an admin certificate.
Use a dedicated file to limit the scope. The current context does not
restrict a rollout. Input names apply to every machine.

The first machine runs alone. After it succeeds, each batch runs in
parallel, with one machine per batch by default. A failure lets that batch
finish and stops all later batches. Check each node with `nxf status` before
retrying if the connection closed or timed out.

Boundaries:

- FleetUpgrade is a separate RPC. A pending trial blocks it. A server
  without this method fails the request, with no retry as a plain upgrade.
- The [installation hosts file](../../README.md#the-hosts-file) is used only
  before the API is available. The upgrade client never invokes SSH.
- `--json` returns the per-machine outcomes. Any failure exits nonzero.

## Acceptance scenarios

| ID | Given | When | Then |
| --- | --- | --- | --- |
| U1 | A machine already at the current revision | Upgrade the fleet | Its row says `already up to date` |
| U2 | The first context cannot authenticate | Upgrade the fleet | The others remain unstarted |
| U4 | Six contexts | Use `--batch 2` | Wave sizes are 1, 2, 2 and 1 |
| U14 | A trial awaits confirmation | Upgrade the fleet | The trial remains pending |

## Existing verification

- U1 and U14 run in `nix/checks/management.nix` with real client certificates.
- U2 uses `tests/provision/fleet.rs::failed_canary_stops_following_contexts`.
- U4 uses `tests/provision/fleet.rs::waves`.
