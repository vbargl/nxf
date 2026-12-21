//! The client of the socket: a task that a person starts on a machine with
//! `NXF_SOCKET` is run by `nxf serve` as the user `nxf`, and this relays the
//! terminal, or the pipes, to it. The task then sees the environment of the
//! service, whoever asked for it.

use std::collections::VecDeque;
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::platform::env;
use crate::transport::socket::{self, Decoder, Frame, Request, CHUNK, FORWARDED};

/// How often the size of the terminal is looked at, in milliseconds.
const TICK: i32 = 200;

static RESIZED: AtomicBool = AtomicBool::new(false);

extern "C" fn resized(_: libc::c_int) {
    RESIZED.store(true, Ordering::Relaxed);
}

/// Where the module puts the socket.
const SOCKET: &str = "/run/nxf/nxf.sock";

/// The socket that runs the tasks: the one `NXF_SOCKET` names, or the module's
/// when the machine has it. The machine's own is found without the variable,
/// so that a task started by ssh, by a script or by root is run the same way.
/// An empty `NXF_SOCKET` says that the task runs here.
pub fn socket() -> Option<PathBuf> {
    choose(env::text(env::SOCKET), Path::new(SOCKET))
}

/// The socket for a setting of `NXF_SOCKET` and the place of the machine's own.
pub fn choose(setting: Option<String>, machine: &Path) -> Option<PathBuf> {
    match setting {
        Some(path) if path.is_empty() => None,
        Some(path) => Some(PathBuf::from(path)),
        None => machine.exists().then(|| machine.to_path_buf()),
    }
}

fn is_terminal(fd: i32) -> bool {
    // SAFETY: isatty takes a descriptor number.
    unsafe { libc::isatty(fd) == 1 }
}

fn size() -> (u16, u16) {
    let mut size: libc::winsize = unsafe { std::mem::zeroed() };
    // SAFETY: TIOCGWINSZ fills a winsize.
    let known = unsafe { libc::ioctl(1, libc::TIOCGWINSZ, &mut size) } == 0;
    if known {
        (size.ws_row, size.ws_col)
    } else {
        (0, 0)
    }
}

/// The terminal, taken over so that every key goes to the task as it is typed,
/// and given back when this is dropped.
struct Raw(libc::termios);

impl Raw {
    fn enter() -> Option<Raw> {
        let mut now: libc::termios = unsafe { std::mem::zeroed() };
        // SAFETY: tcgetattr fills a termios for the descriptor.
        if unsafe { libc::tcgetattr(0, &mut now) } != 0 {
            return None;
        }
        let before = now;
        // SAFETY: cfmakeraw changes the termios it is given; tcsetattr applies it.
        unsafe {
            libc::cfmakeraw(&mut now);
            libc::tcsetattr(0, libc::TCSANOW, &now);
        }
        Some(Raw(before))
    }
}

impl Drop for Raw {
    fn drop(&mut self) {
        // SAFETY: tcsetattr applies the termios that the terminal had.
        unsafe { libc::tcsetattr(0, libc::TCSANOW, &self.0) };
    }
}

fn cannot_reach(path: &Path, err: &std::io::Error) -> String {
    let hint = match err.kind() {
        std::io::ErrorKind::PermissionDenied => {
            "Only root and the members of the group nxf may use the socket."
        }
        _ => "Start nxf.socket, or set NXF_SOCKET= for standalone use.",
    };
    format!("cannot reach {}: {err}\n{hint}", path.display())
}

/// Runs the task on the command line by the server, and returns its exit status.
pub fn run(path: &Path, args: &[String]) -> Result<i32, String> {
    let mut socket = UnixStream::connect(path).map_err(|err| cannot_reach(path, &err))?;
    let terminal = is_terminal(1);
    let (rows, columns) = size();
    let request = Request {
        args: args.to_vec(),
        terminal,
        rows,
        columns,
        env: FORWARDED
            .iter()
            .filter_map(|name| Some((name.to_string(), env::text(name)?)))
            .collect(),
    };
    socket
        .set_nonblocking(true)
        .map_err(|err| cannot_reach(path, &err))?;
    // With a terminal on both ends the keys go as they are typed. The terminal
    // is taken over only then; a script's pipe needs no such thing.
    let _raw = (terminal && is_terminal(0)).then(Raw::enter).flatten();
    if terminal {
        // SAFETY: the handler only stores a flag.
        unsafe { libc::signal(libc::SIGWINCH, resized as *const () as libc::sighandler_t) };
    }
    relay(&mut socket, path, Frame::Hello(request.to_json()))
}

fn relay(socket: &mut UnixStream, path: &Path, hello: Frame) -> Result<i32, String> {
    let mut decoder = Decoder::default();
    let mut typing = true;
    let (mut stdout, mut stderr) = (std::io::stdout(), std::io::stderr());
    let mut pending = VecDeque::from(hello.encode());
    loop {
        let mut events = libc::POLLIN;
        if !pending.is_empty() {
            events |= libc::POLLOUT;
        }
        let stdin = if typing && pending.is_empty() { 0 } else { -1 };
        let mut watched = [
            socket::watched(socket.as_raw_fd(), events),
            socket::watched(stdin, libc::POLLIN),
        ];
        socket::poll(&mut watched, TICK)?;
        if watched[0].revents & !libc::POLLOUT != 0 {
            let closed = decoder
                .feed_ready(socket)
                .map_err(|err| format!("cannot read from {}: {err}", path.display()))?;
            while let Some(frame) = decoder.frame()? {
                match frame {
                    Frame::Output(bytes) => {
                        let _ = stdout.write_all(&bytes).and_then(|()| stdout.flush());
                    }
                    Frame::Error(bytes) => {
                        let _ = stderr.write_all(&bytes).and_then(|()| stderr.flush());
                    }
                    Frame::Exit(code) => return Ok(code),
                    Frame::Refused(why) => return Err(why),
                    _ => {}
                }
            }
            if closed {
                return Err(format!(
                    "{} closed the connection before the task ended\nThe journal of nxf@.service says why.",
                    path.display()
                ));
            }
        }
        if watched[0].revents & libc::POLLOUT != 0 {
            if let Err(err) = socket::write_pending(&mut pending, |bytes| socket.write(bytes)) {
                if err.kind() == io::ErrorKind::BrokenPipe {
                    pending.clear();
                    typing = false;
                } else {
                    return Err(format!("cannot write to {}: {err}", path.display()));
                }
            }
        }
        if pending.is_empty() && RESIZED.swap(false, Ordering::Relaxed) {
            let (rows, columns) = size();
            pending.extend(Frame::Resize(rows, columns).encode());
        }
        if watched[1].revents != 0 {
            let mut chunk = [0u8; CHUNK];
            // SAFETY: read fills at most the live buffer's length.
            let count = unsafe { libc::read(0, chunk.as_mut_ptr().cast(), chunk.len()) };
            if count > 0 {
                pending.extend(Frame::Input(chunk[..count as usize].to_vec()).encode());
            } else if count == 0 {
                typing = false;
                pending.extend(Frame::InputEnd.encode());
            } else {
                let err = io::Error::last_os_error();
                if !matches!(
                    err.kind(),
                    io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
                ) {
                    return Err(format!("cannot read standard input: {err}"));
                }
            }
        }
    }
}
