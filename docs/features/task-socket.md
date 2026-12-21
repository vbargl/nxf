# Task Socket

A task that a person starts runs as the user `nxf`, in the environment of the
service, whoever the person is.

## Brief

A machine has one way to update, build and switch: the one the timer uses,
as the user `nxf`, with that user's cache, credentials, SSH configuration,
Git identity and flake. A task started by a person used to run under their own
account, so the same `nxf update` gave a different result for each person,
for root and for the timer: it asked for credentials only the service holds,
or failed where the service succeeds, or the other way round. The group `nxf`
has no sudo and cannot become the user `nxf` through group membership.

The task list below applies to legacy mode. Only managed mode allows
machine requests over this socket. On a managed PC the group can deploy
arbitrary Nix code and read secrets. Treat members as administrators.
Individual build and activation tasks are disabled there. See
[Direct management](management.md).

The module opens the socket `/run/nxf/nxf.sock`, owned by root and the group
`nxf`, mode `0660`. Each connection starts `nxf@.service`, which runs
`nxf serve` as the user `nxf` with the environment of the timer's unit. `nxf`
hands a task on the command line to that socket and relays the output, the
keys and the exit status. With a terminal on standard output the task gets a
terminal of its own, with the size of the client's, so it looks and behaves as
at a keyboard; without one the standard output and the standard error stay
apart, so `--json` is unchanged.

Tasks and automatic updates share one run lock. Local `status`, `doctor`,
`version --system`, `hold` and `release` can still run through the socket
while that lock is held. The server takes from the client only the arguments, and `TERM`,
`NO_COLOR`, `CLICOLOR` and `CLICOLOR_FORCE`.

Boundaries:

- The server parses commands before starting a child. It rejects fleet
  arguments and all commands outside the list above. The client handles
  `--config`, plain `version`, help, dry runs and the task list.
- Only root and the group `nxf` reach the socket. For anyone else the task is
  refused; it is never run under their own account instead. An unreachable
  socket is an error, not a reason to run the task here.
- The server and the client speak protocol 1 and refuse a peer that speaks
  another. The server of a machine and the `nxf` of a user differ for a while
  after a switch.
- `NXF_SOCKET` names another socket; empty, it runs tasks where they are
  typed. A machine without the module has no socket and runs them there.
- The service owns the private checkout and state. It records unread
  summaries by the UID reported by the kernel for the connection.
- Socket permissions control who can connect. The server logs the client's
  kernel user ID and escaped arguments on one line of at most about
  2 KiB, so that journald never splits it into records; a longer request
  says how many arguments were cut.
- The server closes a connection that has yet to send a complete request
  after ten seconds. A request can carry at most 64 arguments, with at
  most 4096 bytes per argument.
- The relay uses bounded buffers. When a client stops reading and the
  output buffer fills, the server pauses reading from the task. After
  60 seconds without write progress, the server stops the task and closes
  the connection. A task that stops reading stdin cannot block the relay.
- A disconnect or relay error sends `SIGTERM` to the whole task group,
  followed by `SIGKILL` if the group is still present ten seconds later.
  The server waits until no process of the group is left, also when the
  leader ended first or the task ended normally and left something running,
  and only then releases the run lock. A process that cannot be killed yet
  keeps the lock, and the server says so in the journal.

## Acceptance scenarios

| ID | Given | When | Then |
| --- | --- | --- | --- |
| S1: A task through the socket | A server and a client with the socket | `nxf build` runs | nh is called once by the server; the client prints what the task printed; the exit status is 0 |
| S2: Not the caller's environment | A client with another `NXF_FLAKE`, `XDG_STATE_HOME` and `HOME` | `nxf build` runs | The flake and the state are the server's; nothing is created in the client's |
| S3: A failure | A task that fails | `nxf build` runs | The exit status is that of the task, and what it said on standard error is on the client's standard error |
| S4: JSON | Any | `nxf --json build` runs | The results are the one JSON document on standard output |
| S5: Dry run | A socket nobody listens on | `nxf --dry-run build` runs | The tasks are printed, and the exit status is 0 |
| S6: No server | A socket nobody listens on | `nxf build` runs | The exit status is 1 with `cannot reach <socket>`; nh is not called |
| S7: Command boundary | A request for a fleet operation, an unsupported command or nothing | The server receives it | The server refuses the request before spawning a child |
| S8: Another protocol | A client of another protocol | It sends its request | It is refused with `talks protocol` |
| S9: A terminal | A client with a terminal | `nxf build` runs | The exit status is 0 and the task has run as at a keyboard |
| S10: One at a time | A task that runs | A second task starts | It is refused with `Another run is going on`; the automatic update saves `update` `skipped` with `another run is going on`; when the first ended, a task runs |
| S11: The client leaves | A task that runs | The client is killed | The task is stopped, and the next task is not refused |
| S12: Which socket | `NXF_SOCKET` set, empty, or not set | The client looks for the socket | The one named; none; the socket of the module when it exists |
| S13: On a machine | The module, a member of the group, root and a user outside it | Each runs `nxf build` | The member and root get the same result, and what it wrote belongs to `nxf`; the user outside the group is refused; with another `HOME` and `NXF_FLAKE` the result is the same; with a terminal too |
| S14: No sudo for the group | The module | A member of the group runs `sudo` | A password is asked; the user `nxf` has none asked |
| S15: Stalled handshake | A connection with an incomplete request | Ten seconds pass | The server closes the connection |
| S16: Request limits | A request with too many arguments or an oversized argument | The server parses the request | It refuses the request and names the limit |
| S17: Invalid frame | A task that runs | The client sends an invalid frame | The task stops and the lock is released |
| S18: Blocked input | A task that leaves stdin unread | The client floods stdin | Output and exit reach the client |
| S19: Stalled output | A task printing more than the relay can buffer | The client stops reading | The task pauses and loses the lock after 60 seconds without progress |
| S20: FIFO in place of the lock | A FIFO at the run lock path | The client requests a task | The server promptly refuses the request |
| S21: Local management | A member without direct checkout access | The member requests status during a build | The service returns status without waiting for the task lock |
| S22: Unread summaries | Two UIDs and a saved update | Each reads status twice | Each sees the summary once. JSON leaves it unread |
| S23: Hold | A member sets a hold via the socket | The automatic service starts | Status reports a skipped update with the hold reason |
| S24: Release | The member releases the hold and a local input has changed | The automatic service starts | It commits the new input revision and calls the mock switch |
| S25: Permissions changed | The managed checkout becomes group-readable after boot | A service starts | Both socket and timer services refuse work until permissions are repaired |

## Existing verification

Rust tests in this table live in `tests/transport/socket.rs`.

| ID | Covered by | Not covered |
| --- | --- | --- |
| S1 | `task` | |
| S2 | `independent_of_the_caller` | |
| S3 | `failure_comes_back` | |
| S4 | `json` | |
| S5 | `dry_run_is_local` | |
| S6 | `no_server`, `other_group`, and the flake check `task-socket` | |
| S7 | `command_boundary` | |
| S8 | `request_protocol`, `command_boundary` | |
| S9 | `terminal`, `keys_and_size_follow_the_client`, `failure_in_a_terminal` | |
| S10 | `one_run_at_a_time` | |
| S11 | `client_leaves`, `stubborn_descendant_is_killed` | |
| S12 | `selection`, `empty_override_is_local` | |
| S13 | `nix/checks/task-socket.nix`, the flake check `task-socket` | |
| S14 | `nix/checks/task-socket.nix`; `nix/checks/module.nix` for the rules of sudo and sudo-rs | |
| S15 | `incomplete_request_expires` | |
| S16 | `request_limits` | |
| S17 | `invalid_frame_stops_the_task` | |
| S18 | `input_flood_keeps_output_flowing`, `oversized_input_keeps_output_flowing` | |
| S19 | `stalled_output_releases_the_lock` | |
| S20 | `fifo_lock_is_refused` | |
| S21 | `managed_commands`, `one_run_at_a_time`, `nix/checks/task-socket.nix` | Concurrent access and filesystem permissions are tested separately |
| S22 | `peer_marker`, `nix/checks/task-socket.nix` | |
| S23 | `nix/checks/task-socket.nix` | |
| S24 | `nix/checks/task-socket.nix` | Real system activation |
| S25 | `nix/checks/task-socket.nix` | |

`frames` checks the wire format. `takes_only_the_look` checks the environment
allowlist. `audit_escapes_arguments` and `audit_is_one_short_line` check the journal entry.
`symlink_lock_is_refused` checks that the run lock cannot follow a symlink.
`piped_input_reaches_the_task`, `input_sent_with_the_request` and
`short_writes_keep_input` check input delivery and EOF ordering.
`serve_needs_a_connection` checks starting the server without a socket.
