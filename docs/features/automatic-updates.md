# Automatic updates

The timer and `nxf auto-update` use the same machine transaction and health policy.

## Brief

The systemd timer starts a private service on the machine. An operator can
request the same policy through the API with an admin certificate.

1. Skip the run if the lock is busy, a trial is pending, a hold applies or
   the check hook refuses the run.
2. Stage updates to eligible inputs. Keep each failed fetch at its previous
   pin. Record failures according to the [input strategy](../../README.md#strategies).
3. Build the combined candidate and activate it for testing. Skip an
   unchanged revision or a candidate previously marked unhealthy.
4. Confirm a healthy system for boot. On health failure, mark the tree
   and reactivate the previous system.
5. Save outcomes in `/var/lib/nxf/update.json`. Run the failure hook for
   failed operations and reported inputs. The API exposes outcome names in
   `nxf status --json` without raw logs.

Boundaries:

- A scheduled run never confirms an operator's trial.
- Build failure rejects the entire candidate. A dirty checkout stops the run.
- Manual upgrades ignore scheduling policy. Use `nxf upgrade --try` for an
  operator-confirmed trial. Neither path reboots the machine.

## Acceptance scenarios

| ID | Given | When | Then |
| --- | --- | --- | --- |
| A1 | A pending trial | The timer fires | A skip is recorded and the trial remains open |
| A2 | One unavailable input and another with a new revision | Run automatic updates | The first pin stays and the other advances |
| A3 | The candidate fails to build | Run automatic updates | The committed checkout remains unchanged |
| A4 | A health check fails | Run automatic updates twice | The machine returns to the previous system and skips the bad tree |
| A5 | An administrator sets a hold | Request an automatic update | The service skips it until release or expiry |
| A6 | A reported fetch failure | Run automatic updates | The failure hook receives the saved results |

## Existing verification

- A1–A3 use `busy_managed_update_skips_before_reading_inputs`,
  `independent_inputs` and `failed_build_is_restored` in
  [automatic update tests](../../tests/updates/auto_update.rs).
- A4 uses `tests/updates/health.rs::unhealthy_returns_and_marks`.
- A5 uses `tests/updates/hold.rs::hold_and_release` for manual release.
- A6 uses `tests/updates/hooks.rs::failure_sees_results`.
