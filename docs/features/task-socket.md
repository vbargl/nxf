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
must not be a way to root either, so it has no sudo and cannot become the user
`nxf`.

The module opens the socket `/run/nxf/nxf.sock`, owned by root and the group
`nxf`, mode `0660`. Each connection starts `nxf@.service`, which runs
`nxf serve` as the user `nxf` with the environment of the timer's unit. `nxf`
hands a task on the command line to that socket and relays the output, the
keys and the exit status. With a terminal on standard output the task gets a
terminal of its own, with the size of the client's, so it looks and behaves as
at a keyboard; without one the standard output and the standard error stay
apart, so `--json` is unchanged.

The server runs tasks and nothing else, one at a time on a machine, with the
automatic update. It takes from the client only the arguments, and `TERM`,
`NO_COLOR`, `CLICOLOR` and `CLICOLOR_FORCE`.

Boundaries:

- A command, such as `hold`, `release`, `status`, `install` or `rollout`, is
  not a task and is not run through the socket. `--dry-run` and the list of
  tasks are not run through it either.
- Only root and the group `nxf` reach the socket. For anyone else the task is
  refused; it is never run under their own account instead. An unreachable
  socket is an error, not a reason to run the task here.
- The server and the client speak protocol 1 and refuse a peer that speaks
  another. The server of a machine and the `nxf` of a user differ for a while
  after a switch.
- `NXF_SOCKET` names another socket; empty, it runs tasks where they are
  typed. A machine without the module has no socket and runs them there.
- The group still writes the checkout of the flake, and what is written there
  is what the next switch activates. Removing the sudo of the group does not
  remove its trust in the configuration.
- The server does not check who connects beyond the mode of the socket. It
  logs the user id of the client with each task.
- When the client leaves, the task gets `SIGTERM` for its whole group, and
  `SIGKILL` after ten seconds.

## Acceptance scenarios

| ID | Given | When | Then |
| --- | --- | --- | --- |
| S1: A task through the socket | A server and a client with the socket | `nxf build` runs | nh is called once by the server; the client prints what the task printed; the exit status is 0 |
| S2: Not the caller's environment | A client with another `NXF_FLAKE`, `XDG_STATE_HOME` and `HOME` | `nxf build` runs | The flake and the state are the server's; nothing is created in the client's |
| S3: A failure | A task that fails | `nxf build` runs | The exit status is that of the task, and what it said on standard error is on the client's standard error |
| S4: JSON | Any | `nxf --json build` runs | The results are the one JSON document on standard output |
| S5: Dry run | A socket nobody listens on | `nxf --dry-run build` runs | The tasks are printed, and the exit status is 0 |
| S6: No server | A socket nobody listens on | `nxf build` runs | The exit status is 1 with `cannot reach <socket>`; nh is not called |
| S7: Commands are refused | A client that asks for `hold`, `install` or `serve`, or for nothing | It sends its request | It is refused with `<command> is a command, and only tasks run here` or `No task is given`; no hold is written |
| S8: Another protocol | A client of another protocol | It sends its request | It is refused with `talks protocol` |
| S9: A terminal | A client with a terminal | `nxf build` runs | The exit status is 0 and the task has run as at a keyboard |
| S10: One at a time | A task that runs | A second task starts | It is refused with `Another run is going on`; the automatic update saves `update` `skipped` with `another run is going on`; when the first ended, a task runs |
| S11: The client leaves | A task that runs | The client is killed | The task is stopped, and the next task is not refused |
| S12: Which socket | `NXF_SOCKET` set, empty, or not set | The client looks for the socket | The one named; none; the socket of the module when it exists |
| S13: On a machine | The module, a member of the group, root and a user outside it | Each runs `nxf build` | The member and root get the same result, and what it wrote belongs to `nxf`; the user outside the group is refused; with another `HOME` and `NXF_FLAKE` the result is the same; with a terminal too |
| S14: No sudo for the group | The module | A member of the group runs `sudo` | A password is asked; the user `nxf` has none asked |

## Existing verification

| ID | Covered by | Not covered |
| --- | --- | --- |
| S1 | `tests/socket.rs::task_through_the_socket` | |
| S2 | `tests/socket.rs::independent_of_the_caller` | |
| S3 | `tests/socket.rs::failure_comes_back` | |
| S4 | `tests/socket.rs::json_through_the_socket` | |
| S5 | `tests/socket.rs::dry_run_is_local` | |
| S6 | `tests/socket.rs::no_server` | The hint for a refused connection: the VM test checks `cannot reach` |
| S7 | `tests/socket.rs::only_tasks` | |
| S8 | `tests/socket.rs::request_protocol`, `tests/socket.rs::only_tasks` | |
| S9 | `tests/socket.rs::terminal_through_the_socket` | That keys reach the task and that the size follows the client's |
| S10 | `tests/socket.rs::one_run_at_a_time` | |
| S11 | `tests/socket.rs::client_leaves` | That the task is killed after ten seconds |
| S12 | `tests/socket.rs::which_socket` | |
| S13 | `nix/task-socket-check.nix`, the flake check `task-socket` | |
| S14 | `nix/task-socket-check.nix`; `nix/module-check.nix` for the rules of sudo and sudo-rs | |

The frames and the request have their own test, `tests/socket.rs::frames`.
