# Machine build records

Match the running system to a committed flake before changing the machine.

## Brief

The service records a Git tree and its built system in
`/var/lib/nxf/systems/<tree>`. A checkout with the same tracked content
has the same tree. The server uses this mapping to identify the running
revision for [status](../../README.md#status). It reports the candidate
during an active trial and keeps the previous revision as confirmed.

Boundaries:

- Records are symlinks. The transaction retains separate GC roots for the
  trial and rollback systems. A dangling record cannot prove a match.
- A missing record can require a verification build. A mismatch stops the
  change. Rollback checks both the retained revision and the system path.
- Operators use the API. The service account owns the records and checkout.

## Acceptance scenarios

| ID | Given | When | Then |
| --- | --- | --- | --- |
| B1 | A record for another running system | Upgrade | Activation stops before the candidate build |
| B2 | No trustworthy record | Upgrade | The machine checks the build against the actual running path |
| B3 | A rollback target with a mismatched build | Roll back | The machine refuses the target |
| B4 | A user in the nxf group | Try to remove a record directly | Access is denied |

## Existing verification

- B1–B3 use `mismatched_running`, `unknown_running` and
  `rollback_requires_matching_build` in [transaction tests](../../tests/machine/transaction.rs).
- B4 runs in [the permissions VM](../../nix/checks/shared-records.nix).
