//! `nxf serve`: the end of the socket that runs as the user `nxf`. systemd
//! starts it for each connection, with the connection as standard input and
//! output. It runs the task the client asks for with its own environment and
//! relays what the task prints, with a terminal when the client has one, so
//! that a task is the same whoever asked for it.

use std::collections::VecDeque;
use std::io::{self, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use crate::socket::{self, Decoder, Frame, Request, CHUNK, FORWARDED};
use crate::{cli, env, state};

/// How often a task that has ended is looked for, in milliseconds.
const TICK: i32 = 100;
/// How long a task has to end after the client left, before it is killed.
const GRACE: Duration = Duration::from_secs(10);
/// The most of the escaped arguments that the audit line shows, in bytes.
const AUDIT_LIMIT: usize = 2048;
/// How long a group is waited for after each SIGKILL.
const KILL_WAIT: Duration = Duration::from_secs(5);
const HANDSHAKE: Duration = Duration::from_secs(10);
const OUTPUT_STALL: Duration = Duration::from_secs(60);
const OUTPUT_CAPACITY: usize = 16 * CHUNK;

/// What the task is connected to, as raw descriptors the poll loop reads.
struct Task {
    child: Child,
    /// Where the person's typing goes.
    input: Option<OwnedFd>,
    /// What the task prints; with a terminal, everything.
    output: Option<OwnedFd>,
    /// What the task prints to standard error; none with a terminal.
    error: Option<OwnedFd>,
    terminal: bool,
}

fn os_error(what: &str) -> String {
    format!("{what}: {}", std::io::Error::last_os_error())
}

fn nonblocking(fd: &OwnedFd) -> Result<(), String> {
    // SAFETY: fcntl on a descriptor that is open; the flags are those it has.
    unsafe {
        let flags = libc::fcntl(fd.as_raw_fd(), libc::F_GETFL);
        if flags < 0 || libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) < 0 {
            return Err(os_error("cannot make a task descriptor non-blocking"));
        }
    }
    Ok(())
}

fn close_on_exec(fd: &OwnedFd) -> Result<(), String> {
    // SAFETY: fcntl on a descriptor that is open.
    if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
        return Err(os_error("cannot close a terminal descriptor on exec"));
    }
    Ok(())
}

fn resize(fd: RawFd, rows: u16, columns: u16) {
    let size = libc::winsize {
        ws_row: rows,
        ws_col: columns,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: TIOCSWINSZ reads a winsize that lives through the call. The
    // kernel then sends SIGWINCH to the foreground group of the terminal.
    unsafe { libc::ioctl(fd, libc::TIOCSWINSZ, &size) };
}

/// The user id of the one who connected, as the kernel says it.
fn peer(socket: &UnixStream) -> Result<u32, String> {
    let mut credentials: libc::ucred = unsafe { std::mem::zeroed() };
    let mut size = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: SO_PEERCRED fills a ucred of the size given.
    let result = unsafe {
        libc::getsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            std::ptr::from_mut(&mut credentials).cast(),
            &mut size,
        )
    };
    if result != 0 {
        return Err(os_error("cannot identify the client"));
    }
    Ok(credentials.uid)
}

fn start(request: &Request, uid: u32) -> Result<Task, String> {
    let program = std::env::current_exe().map_err(|err| format!("cannot find nxf: {err}"))?;
    let mut command = Command::new(program);
    // The task runs here: it must not ask this server again.
    command
        .args(&request.args)
        .env(env::SOCKET, "")
        .env(env::CLIENT_UID, uid.to_string());
    for name in FORWARDED {
        command.env_remove(name);
    }
    for (name, value) in &request.env {
        if FORWARDED.contains(&name.as_str()) {
            command.env(name, value);
        }
    }
    let terminal = request.terminal;
    // A group of its own, to stop the task with everything it started.
    // With a terminal it also gets that terminal for its own.
    // SAFETY: setsid and ioctl are async-signal-safe and touch only this process.
    unsafe {
        command.pre_exec(move || {
            if libc::setsid() < 0 || (terminal && libc::ioctl(0, libc::TIOCSCTTY, 0) < 0) {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let (input, output, error) = if terminal {
        let (mut master, mut slave) = (0, 0);
        let size = libc::winsize {
            ws_row: request.rows,
            ws_col: request.columns,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: openpty fills the two descriptors; the size lives through the call.
        let opened = unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null(),
                &size,
            )
        };
        if opened != 0 {
            return Err(os_error("cannot open a terminal"));
        }
        // SAFETY: the descriptors are new and nothing else owns them.
        let (master, slave) =
            unsafe { (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
        close_on_exec(&master)?;
        close_on_exec(&slave)?;
        nonblocking(&master)?;
        let clone = |fd: &OwnedFd| {
            fd.try_clone()
                .map_err(|err| format!("cannot use the terminal: {err}"))
        };
        command
            .stdin(Stdio::from(clone(&slave)?))
            .stdout(Stdio::from(clone(&slave)?))
            .stderr(Stdio::from(slave));
        (clone(&master)?, master, None)
    } else {
        let pipe = || io::pipe().map_err(|err| format!("cannot open a task pipe: {err}"));
        let (stdin, input) = pipe()?;
        let (output, stdout) = pipe()?;
        let (error, stderr) = pipe()?;
        let (input, output, error) = (input.into(), output.into(), error.into());
        for fd in [&input, &output, &error] {
            nonblocking(fd)?;
        }
        command.stdin(stdin).stdout(stdout).stderr(stderr);
        (input, output, Some(error))
    };
    let child = command
        .spawn()
        .map_err(|err| format!("cannot run nxf in its own session: {err}"))?;
    Ok(Task {
        child,
        input: Some(input),
        output: Some(output),
        error,
        terminal,
    })
}

fn pump(
    fd: &mut Option<OwnedFd>,
    queue: &mut VecDeque<u8>,
    wrap: fn(Vec<u8>) -> Frame,
    terminal: bool,
) -> Result<(), String> {
    let mut chunk = [0u8; CHUNK];
    // SAFETY: read into a live buffer of the size given.
    let count = unsafe { libc::read(raw(fd), chunk.as_mut_ptr().cast(), chunk.len()) };
    if count > 0 {
        queue.extend(wrap(chunk[..count as usize].to_vec()).encode());
    } else if count == 0 {
        *fd = None;
    } else {
        let err = io::Error::last_os_error();
        if terminal && err.raw_os_error() == Some(libc::EIO) {
            *fd = None;
        } else if !matches!(
            err.kind(),
            io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
        ) {
            return Err(format!("cannot read task output: {err}"));
        }
    }
    Ok(())
}

fn raw(fd: &Option<OwnedFd>) -> RawFd {
    fd.as_ref().map_or(-1, AsRawFd::as_raw_fd)
}

/// The line the journal gets for a request: one line, with the arguments
/// escaped and cut short, so that journald never splits it into records.
fn audit(uid: u32, args: &[String]) -> String {
    let mut shown = format!("{args:?}");
    if shown.len() > AUDIT_LIMIT {
        let mut end = AUDIT_LIMIT;
        while !shown.is_char_boundary(end) {
            end -= 1;
        }
        shown.truncate(end);
        shown.push_str("... (cut, ");
        shown.push_str(&format!("{} arguments)", args.len()));
    }
    format!("nxf serve: user {uid} runs: nxf {shown}\n")
}

/// Whether no process of the group is left. Only ESRCH says so.
fn group_gone(group: i32) -> bool {
    // SAFETY: signal 0 only asks whether the group has a process.
    let result = unsafe { libc::kill(group, 0) };
    result < 0 && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

/// Stops the task and everything it started: SIGTERM, the grace, then
/// SIGKILL, and it returns when no process of the group is left, so that the
/// lock is not given up while something of the run still works. While the
/// group has a process its number cannot be taken by another group.
fn terminate(task: &mut Task) -> Result<(), String> {
    let group = -(task.child.id() as i32);
    // SAFETY: kill takes a process group id and a signal.
    unsafe { libc::kill(group, libc::SIGTERM) };
    let mut reap_error = None;
    let mut wait = |until: Instant| {
        while Instant::now() < until {
            if let Err(err) = task.child.try_wait() {
                reap_error = Some(err);
            }
            if group_gone(group) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        false
    };
    let mut gone = wait(Instant::now() + GRACE);
    let mut warned = false;
    // A process that cannot be killed yet, such as one in the middle of
    // kernel I/O, keeps the lock: no other run starts while something of this
    // one is still there.
    while !gone {
        // SAFETY: as above.
        unsafe { libc::kill(group, libc::SIGKILL) };
        gone = wait(Instant::now() + KILL_WAIT);
        if !gone && !warned {
            warned = true;
            eprintln!("nxf serve: the task cannot be stopped yet, the run lock is kept");
        }
    }
    let ended = task.child.wait();
    ended
        .err()
        .or(reap_error)
        .map_or(Ok(()), |err| Err(format!("cannot reap the task: {err}")))
}

/// Relays until the task has ended and its exit frame has been sent.
fn relay(socket: &mut UnixStream, decoder: &mut Decoder, task: &mut Task) -> Result<(), String> {
    let mut output = VecDeque::new();
    let mut input = VecDeque::new();
    let mut input_ended = false;
    let mut exit_queued = false;
    let mut stalled = None;
    loop {
        // Keep at most one decoded input frame pending. The decoder holds
        // any bytes already read with it, including bytes sent with Hello.
        while input.is_empty() {
            match decoder.frame()? {
                Some(Frame::Input(bytes)) if !input_ended && task.input.is_some() => {
                    input.extend(bytes)
                }
                Some(Frame::InputEnd) if !input_ended => {
                    input_ended = true;
                    if task.terminal && task.input.is_some() {
                        // A terminal gets its end of file as a character.
                        input.push_back(4);
                    } else {
                        task.input = None;
                    }
                }
                Some(Frame::Resize(rows, columns)) if task.terminal && task.output.is_some() => {
                    resize(raw(&task.output), rows, columns);
                }
                Some(_) => {}
                None => break,
            }
        }

        if task.output.is_none() && task.error.is_none() && output.is_empty() {
            if exit_queued {
                return Ok(());
            }
            // Keep the leader's PID reserved while output can still stall.
            if let Some(ended) = task
                .child
                .try_wait()
                .map_err(|err| format!("cannot check the task: {err}"))?
            {
                task.input = None;
                input.clear();
                let code = ended
                    .code()
                    .unwrap_or_else(|| 128 + ended.signal().unwrap_or(0));
                output.extend(Frame::Exit(code).encode());
                exit_queued = true;
            }
        }

        // Leave space for one frame from each output stream on this poll.
        let full = output.len() > OUTPUT_CAPACITY - 2 * (CHUNK + 5);
        if full
            || exit_queued
            || (task.output.is_none() && task.error.is_none() && !output.is_empty())
        {
            if stalled.get_or_insert_with(Instant::now).elapsed() >= OUTPUT_STALL {
                return Err("The client stopped reading task output".to_string());
            }
        } else {
            stalled = None;
        }
        let mut events = libc::POLLRDHUP;
        if input.is_empty() {
            events |= libc::POLLIN;
        }
        if !output.is_empty() {
            events |= libc::POLLOUT;
        }
        let read = if full { 0 } else { libc::POLLIN };
        let mut watched = [
            socket::watched(socket.as_raw_fd(), events),
            socket::watched(if full { -1 } else { raw(&task.output) }, read),
            socket::watched(if full { -1 } else { raw(&task.error) }, read),
            socket::watched(
                if input.is_empty() {
                    -1
                } else {
                    raw(&task.input)
                },
                libc::POLLOUT,
            ),
        ];
        socket::poll(&mut watched, TICK)?;
        let events = watched[0].revents;
        if events & (libc::POLLERR | libc::POLLHUP | libc::POLLRDHUP | libc::POLLNVAL) != 0 {
            return Err("The client left before the task ended".to_string());
        }
        if events & libc::POLLIN != 0
            && decoder
                .feed_ready(socket)
                .map_err(|err| format!("cannot read client input: {err}"))?
        {
            return Err("The client left before the task ended".to_string());
        }
        if events & libc::POLLOUT != 0
            && socket::write_pending(&mut output, |bytes| socket.write(bytes))
                .map_err(|err| format!("cannot write to the client: {err}"))?
                > 0
        {
            stalled = None;
        }
        if watched[1].revents != 0 {
            pump(&mut task.output, &mut output, Frame::Output, task.terminal)?;
        }
        if watched[2].revents != 0 {
            pump(&mut task.error, &mut output, Frame::Error, false)?;
        }
        if watched[3].revents != 0 {
            let result = socket::write_pending(&mut input, |bytes| {
                // SAFETY: write reads from the live slice for the duration of the call.
                let count =
                    unsafe { libc::write(raw(&task.input), bytes.as_ptr().cast(), bytes.len()) };
                if count < 0 {
                    Err(io::Error::last_os_error())
                } else {
                    Ok(count as usize)
                }
            });
            if let Err(err) = result {
                if err.kind() == io::ErrorKind::BrokenPipe
                    || (task.terminal && err.raw_os_error() == Some(libc::EIO))
                {
                    task.input = None;
                    input.clear();
                } else {
                    return Err(format!("cannot write task input: {err}"));
                }
            }
        }
    }
}

fn refuse(socket: &mut UnixStream, why: &str) {
    let _ = socket::send(socket, &Frame::Refused(why.to_string()));
}

/// Serves the connection on standard input. A task that ended, whatever its
/// status, is served: the status is the client's to report, so that a failed
/// task does not make the unit of the connection fail.
pub fn run() -> Result<bool, String> {
    // SAFETY: duplicate standard input with close-on-exec, which systemd made the connection.
    let duplicated = unsafe { libc::fcntl(0, libc::F_DUPFD_CLOEXEC, 3) };
    if duplicated < 0 {
        return Err(os_error("cannot use the connection"));
    }
    // SAFETY: the descriptor is new and nothing else owns it.
    let mut socket = unsafe { UnixStream::from_raw_fd(duplicated) };
    socket
        .set_nonblocking(true)
        .map_err(|err| format!("cannot make the connection non-blocking: {err}"))?;
    let mut decoder = Decoder::default();
    let deadline = Instant::now() + HANDSHAKE;
    let hello = loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("The client did not send a request within ten seconds".to_string());
        }
        if let Some(frame) = decoder.frame()? {
            break frame;
        }
        let mut watched = [socket::watched(socket.as_raw_fd(), libc::POLLIN)];
        socket::poll(&mut watched, remaining.as_millis().max(1) as i32)?;
        if watched[0].revents != 0
            && decoder
                .feed_ready(&mut socket)
                .map_err(|err| format!("cannot read the request: {err}"))?
        {
            return Err("The client left before it asked".to_string());
        }
    };
    let Frame::Hello(json) = hello else {
        refuse(&mut socket, "The first thing said must be the request");
        return Ok(true);
    };
    let (request, run) = match Request::parse(&json)
        .and_then(|request| cli::socket_run(&request.args).map(|run| (request, run)))
    {
        Ok(request) => request,
        Err(why) => {
            refuse(&mut socket, &why);
            return Ok(true);
        }
    };
    // One run at a time, with the automatic update.
    let _lock = match run {
        cli::SocketRun::Command => None,
        cli::SocketRun::Tasks => match state::run_lock() {
            Ok(Some(lock)) => Some(lock),
            Ok(None) => {
                refuse(
                    &mut socket,
                    "Another run is going on: the automatic update or a task of another user\n\
                     Try again when it ends.",
                );
                return Ok(true);
            }
            Err(why) => {
                refuse(&mut socket, &why);
                return Ok(true);
            }
        },
    };
    if _lock.is_some() && env::text(env::MANAGED).as_deref() == Some("1") {
        refuse(
            &mut socket,
            "Use nxf upgrade, edit or rollback on a managed machine.",
        );
        return Ok(true);
    }
    if _lock.is_some() && crate::transaction::pending()?.is_some() {
        refuse(
            &mut socket,
            "Machine change pending. Confirm with nxf upgrade or use nxf rollback.",
        );
        return Ok(true);
    }
    let uid = peer(&socket)?;
    let audit = audit(uid, &request.args);
    let _ = io::stderr().write_all(audit.as_bytes());
    let mut task = match start(&request, uid) {
        Ok(task) => task,
        Err(why) => {
            refuse(&mut socket, &why);
            return Ok(true);
        }
    };
    match relay(&mut socket, &mut decoder, &mut task) {
        // A task that left something running does not keep it past the lock.
        Ok(()) if group_gone(-(task.child.id() as i32)) => Ok(true),
        Ok(()) => terminate(&mut task).map(|()| true),
        Err(why) => match terminate(&mut task) {
            Ok(()) => Err(why),
            Err(cleanup) => Err(format!("{why}\n{cleanup}")),
        },
    }
}
