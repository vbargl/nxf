# ADR-1 — Each PC can define its own flake

**Accepted.** Each PC can define its own `flake.nix`, select its flake inputs, and import the NixOS modules its users need.

Two PCs can reuse the same module while pinning different revisions in their respective `flake.lock` files. Either PC can add another input independently.

A single fleet flake with one output per host makes coordinated updates easier, but requiring it would couple every host to the same input graph. Per-PC flakes allow configurations to diverge intentionally. Common modules can still be shared as inputs.

This decision applies equally to locally managed and centrally delivered configurations. Storage, transport, update scheduling and rollback remain open.
