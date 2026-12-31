# Machine management

Edit a machine’s flake, try an upgrade and recover over the mTLS API.

## Brief

Operators can manage a PC through its direct
[gRPC API](../../proto/machine.proto). Each machine chooses its inputs and
modules. The agent serializes changes. Opening the editor holds no lock.

Local clients also use a named context and client certificate. The systemd
worker socket is private to the service. Group membership grants no API role.

### Set up mutual TLS

Enable the module in the machine configuration before installation.

```nix
services.nxf = {
  enable = true;
  api.listen = "192.0.2.10:7443";
  autoUpdate.enable = true;
};
```

On the operator computer, generate credentials before the API starts.
Use a fresh server directory outside the machine flake and any Git checkout.

```sh
nxf provision pc --server-dir "$HOME/pc-pki"
```

The server DNS name defaults to `localhost` for loopback and SSH tunnels.
For a direct connection add `--dns-name pc.example.org`. The context name
`pc` selects `~/.local/share/nxf/operators/pc/`, where `nxf config add pc`
looks for credentials. Move its signing key `ca-key.pem` offline.

Transfer only `pc-pki` over a trusted channel to the machine as
`/etc/nxf/pki` (root-owned, directory mode 0700, files 0600). Remove the
staging copy after verifying the connection. Generation makes no network
request, registers no context and refuses existing output directories.
For a machine that already has credentials, see [rotation](#rotate-certificates).

From a trusted installer, after installing to a mounted target and before
rebooting, run the following with a new operator directory on separate,
protected storage. Use the DNS name the client will connect to.

```sh
nix run .#provision -- pc.example.org /mnt /media/operator/pc
```

The helper installs `ca.pem`, `server.pem` and `server-key.pem` in
`/mnt/etc/nxf/pki`. It refuses an existing PKI. The operator directory
receives the CA certificate and signing key plus the first administrator
certificate and key. Keep `ca-key.pem` offline. The generated CA lasts ten
years and leaf certificates one year. Replace certificates before expiry.

Existing issuers can instead provision the files named by `api.ca`,
`api.cert` and `api.key`. Use a DNS SAN and serverAuth for the server.
Issue each client a clientAuth certificate with exactly one organizational
unit, `reader` or `admin`. Readers can see revisions, a pending trial and
update outcomes. Admins can read and deploy arbitrary Nix code, including
explicit secret operations. Treat this as root-equivalent access.

### Rotate certificates

When renewing a client certificate under the same CA, the old and new
certificates both work until their respective expiry dates.

For a planned CA rotation, use a PEM bundle containing both public CA
certificates. Keep signing keys offline. Each endpoint still presents
one identity per connection.

1. Keep the existing server certificate. On the PC, replace the file
   configured by `services.nxf.api.ca` atomically. For the default path,
   run these commands as root in `/etc/nxf/pki` with the new CA in `new-ca.pem`.

   ```sh
   cat ca.pem new-ca.pem > next.pem && mv next.pem ca.pem
   ```

2. Give each operator both public CAs in the CA file registered with `nxf config add` and a new
   client certificate and key. Check `nxf status` with each new identity.
   Operators still using only the old CA can connect during this step.
3. Once all clients trust the new CA, install the new server certificate
   and matching key. Verify access with the new CA alone.
4. Remove the old CA from the PC and client bundles. Confirm that an old
   client certificate fails and a new one works. No timer ends the overlap.

During overlap the old CA still grants access. If it is compromised,
remove its trust immediately, even if some operators lose access.

The module watches the CA, certificate and key files and restarts the
listener when they change. A switch can restart or remove it too.
An independent systemd worker finishes each accepted operation. If the
connection closes, check `nxf status` before retrying. Repeating an
upgrade while a trial is pending confirms it.

### Edit configuration and secrets

- `nxf edit` uses `EDITOR` locally. Keep the `-- path#sha --` headers.
  Add a file with `-- path --`. Remove its whole section to delete it.
- Use `nxf read --txtar > flake.txtar` to download editable files and
  `nxf apply -f flake.txtar` to build and activate the edited configuration.
  Use `-f -` to read from stdin. Keep the original SHA headers. Applying an
  archive leaves omitted files in place. Store archives containing secrets
  with private permissions.
- Include a secret with `--secret secrets/key`. Without a SHA an existing
  secret conflicts unless `--force` explicitly allows blind replacement.
  The editor keeps a private copy on failure. Remove it after resolving
  the conflict, especially if it contains secrets.
- The server checks changed files against the latest content. Unchanged
  files preserve other edits. A conflict rejects the whole submission.
  `flake.lock` stays on the PC. Edits use `nix flake lock` to reconcile
  declarations and leave unchanged inputs pinned.
- The first managed change adds `inputs.nxf.url` to a plain flake attribute
  set if missing. Explicit output argument sets must accept `nxf` or
  `...`. The declared and locked sources must both point directly to
  `github:vbargl/nxf` or its Git HTTPS equivalent. Revision pins are fine.
  A different repository, a subdirectory or a `follows` alias is rejected.

Keep `secrets/` outside Git. Use `inputs.nxf.lib.secretPath "key"` to get
the runtime string `/etc/nixos/secrets/key` for the default checkout.
For example, set a service's `serviceConfig.LoadCredential` to
`[ (inputs.nxf.lib.secretCredential "key" "key") ]`. Never evaluate secret
contents with Nix. Restart services that cache credentials when rotating
them. Rollback keeps current secret values.

### Upgrade and recovery

`nxf upgrade --try --timeout 90s` activates a candidate and keeps the
confirmed checkout and boot default. The default window is one minute.
Repeat `nxf upgrade` with the same connection flags and no input names
to confirm exactly that build. `nxf rollback` cancels a trial immediately.
After confirmation rollback uses the previous rooted system and Git revision.
An unchanged upgrade or edit preserves the rollback target. A queued
confirmation fails if its trial changes while it waits for the lock.

Before activation, nxf checks the running system against the clean Git
tree. Rollback also checks the retained Git reference and system root.
When a build record is missing, nxf builds the corresponding checkout
in isolation to verify the store path. A mismatch stops the operation.

The machine keeps the journal in `/var/lib/nxf/transaction.json`.
`nxf-recover.timer` checks once a second. Recovery discards interrupted
preparations, restores unconfirmed activations and finishes a durable
confirmation even past the original deadline. A scheduled upgrade skips a
pending trial. Managed automatic runs respect holds, hooks and input
strategies, build the selected pins together and check health before
confirmation.

Boundaries:

- Direct connections only. No central endpoint or outbound relay.
- A private, clean Git directory on a filesystem supporting atomic
  directory exchange. The checkout cannot be a mount point or linked
  worktree. The service uses sudo to stage and exchange trees under /etc.
- The editor accepts UTF-8 regular files, excluding symlinks, Git internals,
  lockfile and build artifacts. Literal txtar separator lines cannot be
  represented. Requests are limited to 16 MiB including serialization.
- Services may have side effects that system rollback cannot undo.
  Disk migration and partitioning are outside the management API.

## Acceptance scenarios

| ID | Given | When | Then |
| --- | --- | --- | --- |
| M1 | A reader certificate | Request files | The server denies access |
| M2 | An open trial and a newer upstream revision | Confirm | Boot uses the tested pin without a new build |
| M3 | A disconnected client | The trial expires | The timer reactivates the previous system |
| M4 | A stale SHA | Submit multiple changes | The conflicting paths are reported and nothing is published |
| M5 | A saved confirmation with a failed boot step | Recover | The same generation is published |
| M6 | A pending trial | The automatic service starts | Its recorded result is skipped |
| M7 | New source and secret files | Activation fails | Both disappear from the live checkout |
| M8 | A mounted installation | Provision trust | The administrator and server chains validate and the signing key remains outside the target |
| M9 | An upgrade in progress | Rotate the CA with overlap | The upgrade completes, both issuers work during migration and only the new one works afterward |
| M10 | A retained revision without a build record | Roll back to a mismatched system | No activation occurs |
| M11 | A new name and server directory | Run `nxf provision` | Server files validate for localhost, config add finds the admin credentials and a repeat leaves both directories unchanged |
| M12 | An exported, unchanged TXTAR | Apply the archive | The server reports no change and runs no build |
| M13 | A TXTAR with a new source file | Apply the archive | The file is published and the resulting system is activated |

## Existing verification

| IDs | Tests |
| --- | --- |
| M1 | `tests/transport/rpc.rs::roles` |
| M12, M13 | `tests/transport/rpc.rs::roles` |
| M2, M3, M6, M9 | `nix/checks/management.nix` with real TLS, Git, Nix and systemd and mock nh |
| M10 | `tests/machine/transaction.rs::rollback_requires_matching_build` |
| M4 | `tests/machine/edit.rs::conflicts`, `tests/machine/transaction.rs::queued_conflict` and `edit_conflict_and_secret_rollback` |
| M5 | `tests/machine/transaction.rs::recover_confirmation_and_rollback` |
| M7 | `tests/machine/transaction.rs::failed_edit_activation` |
| M8, M11 | Flake check `provision` |
