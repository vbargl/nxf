# ADR-5 — Apply machine changes atomically and in sequence

**Accepted.** Each machine accepts submitted edits while an upgrade is running and accepts upgrades while an edit is being applied. Accepted operations wait their turn. Only one operation at a time may publish a change to the managed flake, regardless of how the request reached the machine.

Readers see the complete configuration before or after a change. A failed operation cannot publish a partially updated tree. An operator editing a local copy does not hold the machine's turn.

A queued edit carries the original SHA for each downloaded file, including files the operator deleted. As soon as the edit gets its turn, the agent checks the affected paths against the current tree under the operation lock, before building or publishing anything.

- Preserve the current contents of paths the operator left unchanged. Changes to different files can both succeed.
- Apply an edit or deletion when the current file matches its original SHA. If both editors reached the same result, including deletion, the requested change is already satisfied.
- Divergent edits to the same file, including an edit versus a deletion, conflict. Report the conflicting paths immediately and reject the entire submission. The CLI retains the operator's edits for resolution. Conflicts are resolved at file granularity without automatic line merging.

Secret creation and explicit blind replacement follow [ADR-4](adr-4-edit-the-whole-flake.md).
