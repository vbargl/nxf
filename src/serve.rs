//! `nxf serve`: the end of the socket that runs as the user `nxf`. systemd
//! starts it for each connection, with the connection as standard input and
//! output. It runs the task the client asks for with its own environment and
//! relays what the task prints, with a terminal when the client has one, so
//! that a task is the same whoever asked for it.

use std::io::Write;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use crate::socket::{self, Decoder, Frame, Request, CHUNK};
use crate::{cli, env, state};

/// The variables of the client that a task may see: they only change the look of the output.
pub const FORWARDED: [&str; 4] = [env::TERM, env::NO_COLOR, env::CLICOLOR, env::CLICOLOR_FORCE];
/// How often a task that has ended is looked for, in milliseconds.
const TICK: i32 = 100;
/// How long a task has to end after the client left, before it is killed.
const GRACE: Duration = Duration::from_secs(10);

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

fn nonblocking(fd: &OwnedFd) {
    // SAFETY: fcntl on a descriptor that is open; the flags are those it has.
    unsafe {
        let flags = libc::fcntl(fd.as_raw_fd(), libc::F_GETFL);
        libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK);
    }
}

fn close_on_exec(fd: &OwnedFd) {
    // SAFETY: fcntl on a descriptor that is open.
    unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) };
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
fn peer(socket: &UnixStream) -> Option<u32> {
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
    (result == 0).then_some(credentials.uid)
}

/// Whether the client may ask for this: tasks only. A command, such as `hold`
/// or `install`, is not run for whoever can reach the socket.
fn allowed(args: &[String]) -> Result<(), String> {
    let Some(first) = args.first() else {
        return Err("No task is given".to_string());
    };
    if cli::commands().contains(first) {
        return Err(format!("{first} is a command, and only tasks run here"));
    }
    Ok(())
}

fn start(request: &Request) -> Result<Task, String> {
    let program = std::env::current_exe().map_err(|err| format!("cannot find nxf: {err}"))?;
    let mut command = Command::new(program);
    // The task runs here: it must not ask this server again.
    command.args(&request.args).env(env::SOCKET, "");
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
            libc::setsid();
            if terminal {
                libc::ioctl(0, libc::TIOCSCTTY, 0);
            }
            Ok(())
        });
    }
    if terminal {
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
        close_on_exec(&master);
        let clone = |fd: &OwnedFd| {
            fd.try_clone()
                .map_err(|err| format!("cannot use the terminal: {err}"))
        };
        command
            .stdin(Stdio::from(clone(&slave)?))
            .stdout(Stdio::from(clone(&slave)?))
            .stderr(Stdio::from(slave));
        let child = command
            .spawn()
            .map_err(|err| format!("cannot run nxf: {err}"))?;
        nonblocking(&master);
        let input = master
            .try_clone()
            .map_err(|err| format!("cannot use the terminal: {err}"))?;
        return Ok(Task {
            child,
            input: Some(input),
            output: Some(master),
            error: None,
            terminal,
        });
    }
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|err| format!("cannot run nxf: {err}"))?;
    let take = |fd: Option<OwnedFd>| fd.inspect(nonblocking);
    let input = child.stdin.take().map(OwnedFd::from);
    let output = take(child.stdout.take().map(OwnedFd::from));
    let error = take(child.stderr.take().map(OwnedFd::from));
    Ok(Task {
        child,
        input,
        output,
        error,
        terminal,
    })
}

/// Sends what a descriptor has to the client. The descriptor is closed when it has no more.
/// Returns false when the client cannot be written to.
fn pump(fd: &mut Option<OwnedFd>, to: &mut UnixStream, wrap: fn(Vec<u8>) -> Frame) -> bool {
    let Some(from) = fd.as_ref().map(AsRawFd::as_raw_fd) else {
        return true;
    };
    let mut chunk = [0u8; CHUNK];
    loop {
        // SAFETY: read into a buffer of the size given.
        let count = unsafe { libc::read(from, chunk.as_mut_ptr().cast(), chunk.len()) };
        if count > 0 {
            if socket::send(to, &wrap(chunk[..count as usize].to_vec())).is_err() {
                return false;
            }
            continue;
        }
        let blocked = std::io::Error::last_os_error().kind() == std::io::ErrorKind::WouldBlock;
        let interrupted = std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted;
        if count < 0 && (blocked || interrupted) {
            return true;
        }
        // The end, or on a terminal EIO: nothing holds the other side any more.
        *fd = None;
        return true;
    }
}

fn type_in(task: &mut Task, bytes: &[u8]) {
    if let Some(input) = &task.input {
        // SAFETY: write of a buffer of the size given. What does not fit is dropped.
        unsafe { libc::write(input.as_raw_fd(), bytes.as_ptr().cast(), bytes.len()) };
    }
}

fn handle(task: &mut Task, frame: Frame) {
    match frame {
        Frame::Input(bytes) => type_in(task, &bytes),
        Frame::InputEnd => {
            if task.terminal {
                // The end of file of a terminal is a character.
                type_in(task, &[4]);
            } else {
                task.input = None;
            }
        }
        Frame::Resize(rows, columns) => {
            if let (true, Some(master)) = (task.terminal, &task.output) {
                resize(master.as_raw_fd(), rows, columns);
            }
        }
        // The client says nothing else.
        _ => {}
    }
}

fn terminate(task: &mut Task) {
    let group = -(task.child.id() as i32);
    // SAFETY: kill takes a process group id and a signal.
    unsafe { libc::kill(group, libc::SIGTERM) };
    let until = Instant::now() + GRACE;
    while Instant::now() < until {
        // The leader is reaped, and the group is gone when nobody of it is left:
        // a descendant that ignores the signal is waited for, then killed.
        let _ = task.child.try_wait();
        // SAFETY: signal 0 only asks whether the group has a process.
        if unsafe { libc::kill(group, 0) } != 0 {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    // SAFETY: as above.
    unsafe { libc::kill(group, libc::SIGKILL) };
    let _ = task.child.wait();
}

fn status(task: &mut Task) -> Option<i32> {
    let ended = task.child.try_wait().ok().flatten()?;
    Some(
        ended
            .code()
            .unwrap_or_else(|| 128 + ended.signal().unwrap_or(0)),
    )
}

/// Relays between the client and the task until the task ends, and returns
/// its status. The task is stopped when the client leaves.
fn relay(socket: &mut UnixStream, decoder: &mut Decoder, task: &mut Task) -> Result<i32, String> {
    let mut left = false;
    // What came with the request, as input or its end, is not waited for.
    while let Some(frame) = decoder.frame()? {
        handle(task, frame);
    }
    let code = loop {
        let mut watched = vec![libc::pollfd {
            fd: socket.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        }];
        for fd in [&task.output, &task.error].into_iter().flatten() {
            watched.push(libc::pollfd {
                fd: fd.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            });
        }
        // SAFETY: poll reads and writes the array it is given.
        unsafe { libc::poll(watched.as_mut_ptr(), watched.len() as libc::nfds_t, TICK) };
        if watched[0].revents != 0 {
            match decoder.feed(socket) {
                Ok(false) => {}
                Ok(true) | Err(_) => left = true,
            }
            while let Some(frame) = decoder.frame()? {
                handle(task, frame);
            }
        }
        if left {
            terminate(task);
            return Err("The client left before the task ended".to_string());
        }
        if !pump(&mut task.output, socket, Frame::Output)
            || !pump(&mut task.error, socket, Frame::Error)
        {
            terminate(task);
            return Err("The client cannot be written to".to_string());
        }
        if let Some(code) = status(task) {
            // What the task printed last may not have been read yet.
            if !pump(&mut task.output, socket, Frame::Output)
                || !pump(&mut task.error, socket, Frame::Error)
            {
                return Err("The client cannot be written to".to_string());
            }
            break code;
        }
    };
    Ok(code)
}

fn refuse(socket: &mut UnixStream, why: &str) {
    let _ = socket::send(socket, &Frame::Refused(why.to_string()));
}

/// Serves the connection on standard input. A task that ended, whatever its
/// status, is served: the status is the client's to report, so that a failed
/// task does not make the unit of the connection fail.
pub fn run() -> Result<bool, String> {
    // SAFETY: dup of standard input, which systemd made the connection.
    let duplicated = unsafe { libc::dup(0) };
    if duplicated < 0 {
        return Err(os_error("cannot use the connection"));
    }
    // SAFETY: the descriptor is new and nothing else owns it.
    let mut socket = unsafe { UnixStream::from_raw_fd(duplicated) };
    let mut decoder = Decoder::default();
    let hello = loop {
        if let Some(frame) = decoder.frame()? {
            break frame;
        }
        if decoder
            .feed(&mut socket)
            .map_err(|err| format!("cannot read the request: {err}"))?
        {
            return Err("The client left before it asked".to_string());
        }
    };
    let Frame::Hello(json) = hello else {
        refuse(&mut socket, "The first thing said must be the request");
        return Ok(true);
    };
    let request =
        match Request::parse(&json).and_then(|request| allowed(&request.args).map(|()| request)) {
            Ok(request) => request,
            Err(why) => {
                refuse(&mut socket, &why);
                return Ok(true);
            }
        };
    // One run at a time, with the automatic update.
    let _lock = match state::run_lock() {
        Ok(Some(lock)) => lock,
        Ok(None) => {
            refuse(
                &mut socket,
                "Another run is going on: the automatic update or a task of another user\nTry again when it ends.",
            );
            return Ok(true);
        }
        Err(why) => {
            refuse(&mut socket, &why);
            return Ok(true);
        }
    };
    let uid = peer(&socket).map_or("?".to_string(), |uid| uid.to_string());
    eprintln!("nxf serve: user {uid} runs: nxf {}", request.args.join(" "));
    let mut task = match start(&request) {
        Ok(task) => task,
        Err(why) => {
            refuse(&mut socket, &why);
            return Ok(true);
        }
    };
    let code = relay(&mut socket, &mut decoder, &mut task)?;
    socket::send(&mut socket, &Frame::Exit(code))
        .map_err(|err| format!("cannot say how the task ended: {err}"))?;
    let _ = socket.flush();
    Ok(true)
}
