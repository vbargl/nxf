# ADR-3 — Trial upgrades revert on the machine

**Accepted.** nxf exposes upgrade and rollback. Activation modes are internal. A trial upgrade lets an operator check a running candidate before making it the boot default.

1. Before trying candidate B, retain the previous confirmed generation A and its flake. Arrange the timeout on the target machine so loss of the CLI connection cannot prevent a rollback.
2. Activate B with NixOS `test`. The confirmation window defaults to one minute after successful trial activation. `nxf upgrade --try --timeout <duration>` overrides it. A remains the boot default and its flake remains confirmed.
3. Keep the pending trial on the target machine, including B's exact system store path, flake revision and deadline. Before updating any inputs, `nxf upgrade` without `--try` checks for this trial. If it is pending and unexpired, confirm B: set the retained system as the boot default with `boot` and record its corresponding flake. This path does not run `nix flake update`, fetch newer inputs or rebuild B.
4. On timeout, automatically reactivate the retained A with `test` and discard the candidate flake. Report a failed reactivation as a failure. A reboot during an unconfirmed trial already selects A.

A rollback after B was confirmed also restores A as the boot default and restores its flake, including its lockfile. A trial timeout only needs to undo the live activation.

During the trial, `/etc/nixos` continues to expose confirmed revision A while B runs. After trial activation, `nxf upgrade --try` reports that B is running and requires confirmation. While confirmation is pending, `nxf status` also identifies B and the confirmed revision A. Both outputs show the deadline, how to confirm with `nxf upgrade`, and that expiry triggers a return to A.

Only an explicit operator invocation of `nxf upgrade` confirms a pending trial. If an automatic upgrade finds a pending trial, it records the run as skipped with the reason "waiting for trial confirmation". It leaves the trial and its deadline intact and waits for the next scheduled run without queuing a retry.

Confirmation and timeout must be mutually exclusive. If a request encounters an expired trial awaiting rollback, report expiry instead of starting a fresh upgrade in that request. With no pending trial, plain `nxf upgrade` retains its ordinary meaning.

### Recovery during confirmation

The agent durably records the decision to confirm the unexpired trial on the target machine before changing the boot default or publishing B's flake in `/etc/nixos`. This record determines recovery after a crash:

- Before the record is durable, the original deadline still applies. On recovery, resume the pending trial or restore A if the deadline has passed.
- Once the record is durable, finish confirming the exact retained B even if the original deadline passes. Recovery completes any outstanding boot or flake update using B's saved generation and flake, without fetching inputs or rebuilding.

The CLI reports confirmation success only after both the boot default and `/etc/nixos` correspond to B.
