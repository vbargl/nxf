# ADR-6 — Managed machine flakes include the nxf input

**Accepted.** nxf automatically adds its own flake as the required `nxf` input of each managed machine flake. A managed edit that removes the input must fail before publication. This requirement also applies when the edit uses `--force`.

The nxf flake exports `lib` so machine configurations can use shared helpers, including helpers for consuming machine secrets. A secret reference resolves to a runtime file path. Evaluation and builds must neither read the secret value nor copy the secret file into the Nix store. The consuming service reads the file at runtime. Secret values are stored outside Git.

Rolling back a system generation restores its reference and leaves the current secret value in place. The exact helper names and runtime storage paths remain open. Explicit reads through the management API follow [ADR-4](adr-4-edit-the-whole-flake.md).

The operator continues to choose the machine's other inputs and modules as described in [ADR-1](adr-1-machine-flakes.md).
