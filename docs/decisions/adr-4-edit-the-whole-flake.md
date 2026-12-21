# ADR-4 — Edit machine flake files together

**Accepted.** The client downloads the editable source files of the target PC's flake, including `flake.nix` and its local modules, and submits whole files after editing.

Submitting an edit requests immediate deployment. As soon as the edit reaches its turn under [ADR-5](adr-5-atomic-machine-changes.md), the agent builds the edited configuration and activates it on the target machine. The edit reports success only after activation succeeds. A build or activation error is reported to the operator. Deployment requires no separate `upgrade` command.

For local editing only, the client opens one temporary `txtar` document with one named section per editable file. The machine retains its own `flake.lock`; the edit operation excludes it from both download and submission.

`edit` builds against the machine's existing pins and does not run `nix flake update`. If the operator changes an input URL in `flake.nix`, for example by replacing an explicitly pinned commit A with commit B, `edit` uses B and reconciles the lockfile as required. Unrelated inputs keep their pins. Refreshing inputs whose declarations are unchanged belongs to `upgrade`.

Files under the flake's `secrets/` directory are excluded from the default download. An operator must explicitly request a secret file to receive its contents. Secrets omitted from the submission remain unchanged.

A secret submitted without a base SHA is a create request. When the edit reaches its turn, an existing path causes the whole edit to fail with a conflict. An authorized writer may explicitly use `--force` to replace the submitted secret without reading it first. This override applies only to the blind write. It grants no read access. An ordinary edit of a previously read secret uses its original file SHA to detect concurrent changes.

Additions and removals apply within the edit's scope. Absence of the lockfile or an unrequested secret in a submission never means deletion. Repository internals and build artifacts are outside this scope.
