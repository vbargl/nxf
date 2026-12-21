# ADR-7 — Provision management trust at installation

**Accepted.** Following the Talos model, provisioning installs the trusted management CA certificate on the PC. The first administrator receives a client certificate signed by that CA. The PC can authenticate the administrator on the first management connection.

Additional operators receive individual client certificates. The issuer assigns a role and an expiry at issuance. The agent validates the certificate and authorizes the requested operation according to its role. This trust model applies to both [management connection modes](adr-2-management-connections.md).

During a planned CA rotation, the machine accepts client certificates from both issuers until operators have migrated. Clients can also trust both issuers while the server changes its certificate. The operator explicitly removes the old CA to end the overlap. See [the rotation procedure](../features/machine-management.md#rotate-certificates).

Client access normally expires with the certificate. If a credential is compromised, removing trust in its issuing CA after rotation invalidates all certificates from that CA on the updated machines. This accepts the cost of replacing other operators' credentials rather than maintaining per-certificate revocation state. Revisit this choice if individual immediate revocation becomes a requirement.

### API roles in the first implementation

The agent checks the client certificate's role on every API method before returning data or performing an action.

- `reader` may read operational status: running and confirmed revisions, operation outcome, and any pending trial and its confirmation deadline. This role grants no access to raw logs, flake contents, or secret values.
- `admin` has full management access, including status, flake reads and edits, upgrades, trial confirmation, rollback, and explicit secret reads and writes. The `--force` flag changes the overwrite condition only after the agent has authorized the write.

Certificate lifetimes and the provisioning interface remain open.
