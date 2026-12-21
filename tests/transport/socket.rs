//! Tests for src/transport/socket.rs, src/transport/serve.rs and src/transport/forward.rs: a task that a
//! person starts is run by `nxf serve` with the environment of the server,
//! and its output and status come back. A thread stands in for systemd and
//! starts `nxf serve` for each connection of a socket in the fixture.

use std::collections::BTreeMap;
use std::io::Write;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use crate::common;
use crate::common::{assert_contains, fake_systems, fixture, saved, Fixture, NXF};
use nxf::transport::forward;
use nxf::transport::socket::{self, Decoder, Frame, Request};

/// Listens on a socket of the fixture and serves each connection as the unit
/// of the module does: `nxf serve` with the connection as input and output,
/// and the environment of the fixture, which is the environment of the service.
fn listen(fx: &Fixture) -> PathBuf {
    let path = fx.dir.join("nxf.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let mut env: BTreeMap<String, String> = fx.env.clone();
    // On a machine the task would find the socket of the module by itself. Here
    // it is named, so that a task that asked the server again would be seen.
    env.insert("NXF_SOCKET".to_string(), path.display().to_string());
    std::thread::spawn(move || {
        for connection in listener.incoming().flatten() {
            let env = env.clone();
            std::thread::spawn(move || {
                let input = OwnedFd::from(connection.try_clone().unwrap());
                let output = OwnedFd::from(connection);
                let _ = Command::new(NXF)
                    .arg("serve")
                    .env_clear()
                    .envs(&env)
                    .stdin(Stdio::from(input))
                    .stdout(Stdio::from(output))
                    .status();
            });
        }
    });
    path
}

/// The fixture of a machine with the socket, whose server builds a system.
/// The environment is the server's, so it is set before the server listens.
fn machine_with(environment: &[(&str, &Path)]) -> (Fixture, PathBuf) {
    let mut fx = fixture().with("NXF_TEST_BUILD", &fake_systems().one);
    for (name, value) in environment {
        fx.set(name, value);
    }
    let socket = listen(&fx);
    fx.set("NXF_SOCKET", &socket);
    (fx, socket)
}

fn machine() -> (Fixture, PathBuf) {
    machine_with(&[])
}

/// Asks the server for something, as a client that is not nxf would.
fn ask(socket: &Path, request: &Request) -> Vec<Frame> {
    let mut stream = connect(socket);
    socket::send(&mut stream, &Frame::Hello(request.to_json())).unwrap();
    let mut decoder = Decoder::default();
    let mut frames = Vec::new();
    loop {
        let closed = decoder.feed(&mut stream).unwrap();
        while let Some(frame) = decoder.frame().unwrap() {
            let end = matches!(frame, Frame::Exit(_) | Frame::Refused(_));
            frames.push(frame);
            if end {
                return frames;
            }
        }
        assert!(!closed, "closed after {frames:?}");
    }
}

fn request(args: &[&str]) -> Request {
    Request {
        args: args.iter().map(|arg| arg.to_string()).collect(),
        terminal: false,
        rows: 0,
        columns: 0,
        env: Vec::new(),
    }
}

/// Waits until the condition holds, for ten seconds at most.
fn until(what: &str, condition: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !condition() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// What a probe of the mock nh wrote, without the line end; empty while it has not.
fn said(path: impl AsRef<Path>) -> String {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .trim_end()
        .to_string()
}

/// Whether the process runs; one that ended and was not yet reaped does not.
fn alive(pid: &str) -> bool {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => !stat
            .rsplit(')')
            .next()
            .unwrap_or("")
            .trim()
            .starts_with('Z'),
        Err(_) => false,
    }
}

/// Waits for a child, for twenty seconds at most; a client that hangs is a failure, not a stuck test.
fn finish(child: &mut Child) -> std::process::ExitStatus {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        if Instant::now() >= end {
            let _ = child.kill();
            panic!("the client did not end");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// nxf in a pseudo-terminal that the test types into and resizes, as a person
/// does: the client is the leader of its session and the terminal is its own.
struct Terminal {
    master: OwnedFd,
    client: Child,
}

impl Terminal {
    fn start(fx: &Fixture, rows: u16, columns: u16, args: &[&str]) -> Terminal {
        let (mut master, mut slave) = (0, 0);
        let size = libc::winsize {
            ws_row: rows,
            ws_col: columns,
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
        assert_eq!(opened, 0);
        // SAFETY: the descriptors are new and nothing else owns them.
        let (master, slave) =
            unsafe { (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
        let mut command = fx.command(args);
        command
            .stdin(Stdio::from(slave.try_clone().unwrap()))
            .stdout(Stdio::from(slave.try_clone().unwrap()))
            .stderr(Stdio::from(slave));
        // SAFETY: setsid and ioctl are async-signal-safe and touch only this process.
        unsafe {
            command.pre_exec(|| {
                libc::setsid();
                libc::ioctl(0, libc::TIOCSCTTY, 0);
                Ok(())
            });
        }
        let client = command.spawn().unwrap();
        Terminal { master, client }
    }

    fn type_in(&self, bytes: &[u8]) {
        // SAFETY: write of a buffer of the size given.
        let count =
            unsafe { libc::write(self.master.as_raw_fd(), bytes.as_ptr().cast(), bytes.len()) };
        assert_eq!(count, bytes.len() as isize);
    }

    /// The window is changed, and the kernel tells the client.
    fn resize(&self, rows: u16, columns: u16) {
        let size = libc::winsize {
            ws_row: rows,
            ws_col: columns,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: TIOCSWINSZ reads a winsize that lives through the call.
        unsafe { libc::ioctl(self.master.as_raw_fd(), libc::TIOCSWINSZ, &size) };
    }

    /// Everything the client showed until it ended, and its status.
    fn finish(mut self) -> (i32, String) {
        let mut shown = Vec::new();
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let ended = self.client.try_wait().unwrap().is_some();
            let mut watched = libc::pollfd {
                fd: self.master.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: poll reads and writes the one pollfd it is given.
            unsafe { libc::poll(&mut watched, 1, if ended { 0 } else { 100 }) };
            if ended && watched.revents & libc::POLLIN == 0 {
                break;
            }
            if watched.revents != 0 {
                let mut chunk = [0u8; 4096];
                // SAFETY: read into a buffer of the size given.
                let count = unsafe {
                    libc::read(
                        self.master.as_raw_fd(),
                        chunk.as_mut_ptr().cast(),
                        chunk.len(),
                    )
                };
                if count <= 0 {
                    break;
                }
                shown.extend_from_slice(&chunk[..count as usize]);
            }
            assert!(Instant::now() < end, "the client did not end");
        }
        let status = finish(&mut self.client);
        (
            status.code().unwrap_or(-1),
            String::from_utf8_lossy(&shown).into_owned(),
        )
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.client.kill();
        let _ = self.client.wait();
    }
}

/// A frame survives the wire in pieces and several in one read.
#[test]
fn frames() {
    let all = [
        Frame::Hello("{}".to_string()),
        Frame::Input(b"y\n".to_vec()),
        Frame::InputEnd,
        Frame::Resize(24, 80),
        Frame::Output(vec![0, 255, 10]),
        Frame::Error(b"oops".to_vec()),
        Frame::Exit(-3),
        Frame::Refused("no".to_string()),
    ];
    let wire: Vec<u8> = all.iter().flat_map(Frame::encode).collect();
    // Byte by byte: a frame is never taken before it is whole.
    let mut decoder = Decoder::default();
    let mut taken = Vec::new();
    for byte in &wire {
        decoder.feed(&mut &[*byte][..]).unwrap();
        while let Some(frame) = decoder.frame().unwrap() {
            taken.push(frame);
        }
    }
    assert_eq!(taken, all);
    // All at once.
    let mut decoder = Decoder::default();
    assert!(!decoder.feed(&mut &wire[..]).unwrap());
    let mut taken = Vec::new();
    while let Some(frame) = decoder.frame().unwrap() {
        taken.push(frame);
    }
    assert_eq!(taken, all);
    assert!(decoder.feed(&mut &b""[..]).unwrap());
    // A broken peer is refused, not waited for.
    let mut decoder = Decoder::default();
    decoder
        .feed(&mut &[b'O', 0xff, 0xff, 0xff, 0xff][..])
        .unwrap();
    assert!(decoder.frame().is_err());
    let mut decoder = Decoder::default();
    decoder.feed(&mut &[b'?', 0, 0, 0, 0][..]).unwrap();
    assert!(decoder.frame().is_err());
}

/// The request names the version of the talk.
#[test]
fn request_protocol() {
    let sent = request(&["build", "--json"]);
    assert_eq!(Request::parse(&sent.to_json()), Ok(sent));
    let other = r#"{"protocol": 99, "args": ["build"]}"#;
    assert_contains(
        &Request::parse(other).unwrap_err(),
        "This nxf talks protocol 99 and the server talks 1",
    );
    assert_contains(&Request::parse("not json").unwrap_err(), "no JSON");
}

/// A task is run by the server: the same run as at the keyboard, with its
/// output and its status.
#[test]
fn task() {
    let (fx, _) = machine();
    let ran = fx.run(&["build"]);
    ran.ok();
    assert_eq!(fx.nh_actions(), ["build"]);
    assert_contains(&ran.stdout, "Built");
}

/// What the server runs depends on the server, not on the one who asks: the
/// flake and the state are those of the service, and not the caller's.
#[test]
fn independent_of_the_caller() {
    let (fx, _) = machine();
    let own = fx.dir.join("caller-flake");
    let ran = fx
        .command(&["build"])
        .env("NXF_FLAKE", &own)
        .env("XDG_STATE_HOME", fx.dir.join("caller-state"))
        .env("HOME", fx.dir.join("caller-home"))
        .output()
        .unwrap();
    assert_eq!(
        ran.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&ran.stderr)
    );
    assert_eq!(fx.nh_actions(), ["build"]);
    // The record of the build is in the state of the service.
    assert!(fx.systems().join(fx.tree()).exists());
    assert!(!fx.dir.join("caller-state").exists());
    assert!(!own.exists());
    assert!(!fx.dir.join("caller-home").exists());
}

/// The status of a failed task, and what it said on standard error, come back.
#[test]
fn failure_comes_back() {
    let (fx, _) = machine_with(&[("NXF_TEST_NH_FAIL_ACTION", Path::new("build"))]);
    let ran = fx.run(&["build"]);
    assert_eq!(ran.code, 1, "{}{}", ran.stdout, ran.stderr);
    assert_contains(&ran.stderr, "nh exited with status 3");
}

/// `--json` keeps its shape: the results on standard output, the text on standard error.
#[test]
fn json() {
    let (fx, _) = machine();
    let ran = fx.run(&["--json", "build"]);
    ran.ok();
    let results: serde_json::Value = serde_json::from_str(&ran.stdout).unwrap();
    assert_eq!(results[0]["task"], "build");
}

/// The socket is the one named, the machine's own when it is there, and none when the setting is empty.
#[test]
fn selection() {
    let dir = common::temp_dir("which");
    let machine = dir.join("machine.sock");
    let named = |path: &str| Some(path.to_string());
    assert_eq!(forward::choose(None, &machine), None);
    std::fs::write(&machine, "").unwrap();
    assert_eq!(forward::choose(None, &machine), Some(machine.clone()));
    assert_eq!(
        forward::choose(named("/run/other.sock"), &machine),
        Some(PathBuf::from("/run/other.sock"))
    );
    assert_eq!(forward::choose(named(""), &machine), None);
}

/// A task that only prints what it would do needs no server.
#[test]
fn dry_run_is_local() {
    let mut fx = fixture();
    fx.set("NXF_SOCKET", fx.dir.join("nobody-listens"));
    let ran = fx.run(&["--dry-run", "build"]);
    ran.ok();
    assert_contains(&ran.stdout, "build");
    assert!(fx.nh_calls().is_empty());
}

/// A socket that nobody listens on is said, with what to do; the task is not run here instead.
#[test]
fn no_server() {
    let mut fx = fixture();
    fx.set("NXF_SOCKET", fx.dir.join("nobody-listens"));
    let ran = fx.run(&["build"]);
    assert_eq!(ran.code, 1);
    assert_contains(&ran.stderr, "cannot reach");
    assert_contains(&ran.stderr, "nobody-listens");
    assert_contains(&ran.stderr, "Start nxf.socket");
    let status = fx.run(&["status", "--json"]);
    assert_eq!(status.code, 1);
    assert_contains(&status.stdout, "cannot reach");
    fx.run(&["version"]).ok();
    assert_ne!(fx.run(&["hold", "--reason", "x"]).code, 0);
    assert!(!fx.updater.join("hold.json").exists());
    assert!(fx.nh_calls().is_empty());
}

/// An existing socket grants legacy tasks, even if the caller asks for managed mode.
#[test]
fn legacy_socket() {
    let (mut fx, path) = machine_with(&[("NXF_MANAGED", Path::new("0"))]);
    fx.set("NXF_MANAGED", "1");
    let mut raw = request(&["machine-request"]);
    raw.env.push(("NXF_MANAGED".into(), "1".into()));
    assert!(matches!(ask(&path, &raw).as_slice(), [Frame::Refused(_)]));
    for args in [&["read"][..], &["rollback"], &["upgrade", "--try"]] {
        let response = fx.run(args);
        assert_ne!(response.code, 0);
        assert_contains(&response.stderr, "require services.nxf.managed");
    }
    let result = fx.run(&["upgrade", "--json"]);
    result.ok();
    assert!(serde_json::from_str::<serde_json::Value>(&result.stdout)
        .unwrap()
        .is_array());
    assert!(fx.nh_actions().contains(&"switch".to_owned()));
}

/// Managed mode belongs to the service. Internal API workers never run on the user socket.
#[test]
fn managed_socket() {
    let (mut fx, path) = machine_with(&[("NXF_MANAGED", Path::new("1"))]);
    fx.set("NXF_MANAGED", "0");
    fx.run(&["read"]).ok();
    for args in [&["api-worker"][..], &["switch"], &["build"]] {
        assert!(matches!(
            ask(&path, &request(args)).as_slice(),
            [Frame::Refused(_)]
        ));
    }
    assert!(fx.nh_actions().is_empty());
}

/// The service uses its own state and checks out the same flake for all commands.
#[test]
fn managed_commands() {
    let (mut fx, _) = machine_with(&[("NXF_SYSTEM", &fake_systems().one)]);
    fx.run(&["build"]).ok();
    fx.set("NXF_UPDATER_STATE", fx.dir.join("caller"));
    fx.set("NXF_FLAKE", fx.dir.join("missing"));
    fx.run(&["hold", "--reason", "maintenance"]).ok();
    assert!(fx.updater.join("hold.json").exists());
    let status = fx.run(&["status", "--json"]);
    status.ok();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&status.stdout).unwrap()["hold"]["reason"],
        "maintenance"
    );
    fx.run(&["release"]).ok();
    assert!(!fx.updater.join("hold.json").exists());
    fx.run(&["doctor"]).ok();
    fx.run(&["version", "--system"]).ok();
}

/// Only a text status acknowledges a summary, for the kernel's peer UID.
#[test]
fn peer_marker() {
    let (fx, socket) = machine();
    fx.save_update(serde_json::json!({"time":1,"results":[]}));
    // SAFETY: geteuid has no arguments.
    let uid = unsafe { libc::geteuid() };
    let marker = fx.state.join(format!("nxf/update-read-{uid}"));
    fx.run(&["status", "--json"]).ok();
    assert!(!marker.exists());
    let mut status = request(&["status"]);
    status
        .env
        .push(("NXF_CLIENT_UID".into(), uid.wrapping_add(1).to_string()));
    assert_eq!(ask(&socket, &status).last(), Some(&Frame::Exit(0)));
    assert!(marker.exists());
    assert!(!fx.state.join("nxf/update-read").exists());
}

/// The server refuses privileged commands, fleet options and incompatible clients.
#[test]
fn command_boundary() {
    let (fx, socket) = machine();
    for args in [
        &["hold", "--reason", "x", "--config", "/tmp/x"][..],
        &["status", "--config=/tmp/x"],
        &["config", "use", "target"],
        &["status", "--all"],
        &["status", "--context", "test"],
        &["release", "--config", "/tmp/x"],
        &["doctor", "--config=/tmp/x"],
        &["version", "--system", "--config", "/tmp/x"],
        &["hold"],
        &["version"],
        &["install", "/tmp/x"],
        &["init", "--template", "x"],
        &["rollout", "--config", "/tmp/x", "--upgrade"],
        &["auto-update"],
        &["serve"],
        &[],
    ] {
        let frames = ask(&socket, &request(args));
        match &frames[..] {
            [Frame::Refused(said)] => assert_contains(
                said,
                if args.is_empty() {
                    "No task is given"
                } else {
                    "not allowed on the socket"
                },
            ),
            other => panic!("{args:?}: {other:?}"),
        }
    }
    assert!(!fx.updater.join("hold.json").exists());
    let mut stream = UnixStream::connect(&socket).unwrap();
    socket::send(
        &mut stream,
        &Frame::Hello(r#"{"protocol": 2, "args": ["build"]}"#.into()),
    )
    .unwrap();
    let mut decoder = Decoder::default();
    decoder.feed(&mut stream).unwrap();
    match decoder.frame().unwrap() {
        Some(Frame::Refused(said)) => assert_contains(&said, "talks protocol"),
        other => panic!("{other:?}"),
    }
    assert!(fx.nh_calls().is_empty());
}

/// With a terminal on the client the task gets one: the output is that of a
/// terminal, and the task runs as it does at a keyboard.
#[test]
fn terminal() {
    let (fx, _) = machine();
    let ran = fx.terminal(100, &["build"]);
    ran.ok();
    assert_eq!(fx.nh_actions(), ["build"]);
    assert_contains(&ran.stdout, "Built");
}

/// One run at a time: a second task is refused while the first runs, the
/// automatic update is skipped, and both go on when the first ended.
#[test]
fn one_run_at_a_time() {
    let release = common::temp_dir("release").join("go");
    let (fx, _) = machine_with(&[("NXF_TEST_NH_WAIT", &release)]);
    let mut first = fx
        .command(&["build"])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    until("the first build", || !fx.nh_calls().is_empty());
    fx.run(&["status", "--json"]).ok();
    fx.run(&["hold", "--reason", "maintenance"]).ok();
    fx.run(&["release"]).ok();
    let second = fx.run(&["build"]);
    assert_eq!(second.code, 1, "{}{}", second.stdout, second.stderr);
    assert_contains(&second.stderr, "Another run is going on");
    // The automatic update does not wait for a task: it reports that it did not run.
    fx.run(&["auto-update"]).ok();
    let result = &saved(&fx)["results"][0];
    assert_eq!(result["task"], "update");
    assert_eq!(result["outcome"], "skipped");
    assert_eq!(result["details"][0], "another run is going on");
    std::fs::write(&release, "").unwrap();
    assert!(first.wait().unwrap().success());
    assert_eq!(fx.nh_actions(), ["build"]);
    fx.run(&["build"]).ok();
}

/// A client that leaves stops the task and everything it started, and the
/// next run is not refused.
#[test]
fn client_leaves() {
    let release = common::temp_dir("release").join("go");
    let pids = common::temp_dir("pids").join("pids");
    let (fx, socket) = machine_with(&[("NXF_TEST_NH_WAIT", &release), ("NXF_TEST_NH_PIDS", &pids)]);
    let mut client = fx
        .command(&["build"])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    until("the build", || !said(&pids).is_empty());
    let started = said(&pids);
    let (task, sleeper) = started.split_once(' ').unwrap();
    assert!(alive(task) && alive(sleeper));
    client.kill().unwrap();
    client.wait().unwrap();
    // Not released: the task and what it started had to be stopped, the
    // process group of the task as a whole.
    until("the task to stop", || !alive(task) && !alive(sleeper));
    assert_eq!(said(pids.with_extension("term")), "TERM");
    // A task that only prints what it would do is served when the lock is free.
    until("the lock", || {
        matches!(
            ask(&socket, &request(&["--dry-run", "build"])).last(),
            Some(Frame::Exit(0))
        )
    });
}

/// What the task started and does not stop at the first signal is killed too,
/// after the grace the server gives it.
#[test]
fn stubborn_descendant_is_killed() {
    let release = common::temp_dir("release").join("go");
    let pids = common::temp_dir("pids").join("pids");
    let (fx, socket) = machine_with(&[
        ("NXF_TEST_NH_WAIT", &release),
        ("NXF_TEST_NH_PIDS", &pids),
        ("NXF_TEST_NH_STUBBORN", Path::new("1")),
    ]);
    let mut client = fx
        .command(&["build"])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    until("the build", || !said(&pids).is_empty());
    let started = said(&pids);
    let (task, sleeper) = started.split_once(' ').unwrap();
    let left = Instant::now();
    client.kill().unwrap();
    client.wait().unwrap();
    let early = left + Duration::from_secs(5);
    while Instant::now() < early {
        assert!(
            alive(sleeper),
            "the sleeper was killed before its grace period"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!alive(task) && alive(sleeper));
    // The lock is kept while something the task started is still there, even
    // though the leader of the task has ended.
    match &ask(&socket, &request(&["--dry-run", "build"]))[..] {
        [Frame::Refused(said)] => assert_contains(said, "Another run is going on"),
        other => panic!("{other:?}"),
    }
    let end = left + Duration::from_secs(14);
    while alive(sleeper) {
        assert!(Instant::now() < end, "the sleeper was not killed");
        std::thread::sleep(Duration::from_millis(100));
    }
    until("the lock", || {
        matches!(
            ask(&socket, &request(&["--dry-run", "build"])).last(),
            Some(Frame::Exit(0))
        )
    });
}

/// The task has the environment of the server and takes from the client only
/// what changes the look of the output; it does not ask the server again.
#[test]
fn takes_only_the_look() {
    let dump = common::temp_dir("env").join("env");
    let (fx, socket) = machine_with(&[
        ("NXF_TEST_NH_ENV", &dump),
        ("CLICOLOR", Path::new("of-the-server")),
        ("CLICOLOR_FORCE", Path::new("of-the-server")),
        ("HOME", Path::new("/server-home")),
    ]);
    let mut asked = request(&["build"]);
    asked.env = [
        ("TERM", "of-the-client"),
        ("NO_COLOR", "1"),
        ("NXF_FLAKE", "/nonexistent-client"),
        ("NXF_API_SOCKET", "/nonexistent-client"),
        ("HOME", "/nonexistent-client"),
        ("NXF_STATE", "/nonexistent-client"),
        ("GIT_AUTHOR_NAME", "nonexistent-client"),
    ]
    .iter()
    .map(|(name, value)| (name.to_string(), value.to_string()))
    .collect();
    assert_eq!(ask(&socket, &asked).last(), Some(&Frame::Exit(0)));
    assert_eq!(fx.nh_actions(), ["build"]);
    let seen: Vec<String> = said(&dump).lines().map(str::to_string).collect();
    let has = |line: &str| seen.iter().any(|seen| seen == line);
    // What changes the look is the client's, and the server's own is gone.
    assert!(has("TERM=of-the-client"), "{seen:?}");
    assert!(has("NO_COLOR=1"), "{seen:?}");
    assert!(
        !seen.iter().any(|line| line.starts_with("CLICOLOR")),
        "{seen:?}"
    );
    // Everything else is the server's.
    assert!(has("HOME=/server-home"), "{seen:?}");
    assert!(
        has(&format!("NXF_FLAKE={}", fx.checkout.display())),
        "{seen:?}"
    );
    assert!(
        !seen.iter().any(|line| line.contains("nonexistent-client")),
        "{seen:?}"
    );
    // The task runs here: an environment that names the socket is not obeyed.
    assert!(has("NXF_SOCKET="), "{seen:?}");
}

/// A terminal on the client is a terminal of the task, with the size of the
/// client's, and it follows the window; what is typed reaches the task.
#[test]
fn keys_and_size_follow_the_client() {
    let probe = common::temp_dir("tty").join("nh");
    let (fx, _) = machine_with(&[("NXF_TEST_NH_TTY", &probe)]);
    let file = |what: &str| PathBuf::from(format!("{}.{what}", probe.display()));
    let terminal = Terminal::start(&fx, 24, 80, &["build"]);
    // The task has a terminal of its own, with the size the client's had.
    until("the size at the start", || !said(file("start")).is_empty());
    assert_eq!(said(file("start")), "24 80");
    // The window changes, and then keys are typed: each is the task's as soon as it is typed.
    terminal.resize(50, 132);
    std::thread::sleep(Duration::from_millis(500));
    terminal.type_in(b"hello");
    until("the keys", || !said(file("typed")).is_empty());
    assert_eq!(said(file("typed")), "hello");
    let (code, shown) = terminal.finish();
    assert_eq!(code, 0, "{shown}");
    assert_contains(&shown, "Built");
    assert_eq!(said(file("end")), "50 132");
}

/// What a script pipes in reaches the task, and the end of it is the end of
/// the task's input.
#[test]
fn piped_input_reaches_the_task() {
    let copy = common::temp_dir("stdin").join("stdin");
    let (fx, _) = machine_with(&[("NXF_TEST_NH_STDIN", &copy)]);
    let mut client = fx
        .command(&["build"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    // The task is running and waits for its input, which ends with the pipe.
    until("the task", || !fx.nh_calls().is_empty());
    client.stdin.take().unwrap().write_all(b"abc\n").unwrap();
    assert!(finish(&mut client).success());
    assert_eq!(said(&copy), "abc");
}

/// What the client says right after its request is not lost: a script that
/// pipes its input in has said all of it by the time the server reads.
#[test]
fn input_sent_with_the_request() {
    let copy = common::temp_dir("early").join("stdin");
    let (fx, socket) = machine_with(&[("NXF_TEST_NH_STDIN", &copy)]);
    let mut stream = UnixStream::connect(&socket).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut wire = Frame::Hello(request(&["build"]).to_json()).encode();
    wire.extend(Frame::Input(b"abc\n".to_vec()).encode());
    wire.extend(Frame::InputEnd.encode());
    std::io::Write::write_all(&mut stream, &wire).unwrap();
    let mut decoder = Decoder::default();
    let exit = 'read: loop {
        while let Some(frame) = decoder.frame().unwrap() {
            if matches!(frame, Frame::Exit(_) | Frame::Refused(_)) {
                break 'read frame;
            }
        }
        assert!(
            !decoder.feed(&mut stream).unwrap(),
            "server closed before exit"
        );
    };
    assert_eq!(exit, Frame::Exit(0));
    assert_eq!(said(&copy), "abc");
    assert_eq!(fx.nh_actions(), ["build"]);
}

/// A task that fails in a terminal says so as it does without one: its
/// status, and the cause on the terminal.
#[test]
fn failure_in_a_terminal() {
    let (fx, _) = machine_with(&[("NXF_TEST_NH_FAIL_ACTION", Path::new("build"))]);
    let ran = fx.terminal(100, &["build"]);
    assert_eq!(ran.code, 1, "{}{}", ran.stdout, ran.stderr);
    assert_contains(&ran.stdout, "nh exited with status 3");
}

/// `nxf serve` run without a connection asks for no task and runs none.
#[test]
fn serve_needs_a_connection() {
    let fx = fixture();
    let ran = fx.run(&["serve"]);
    assert_eq!(ran.code, 1, "{}{}", ran.stdout, ran.stderr);
    assert_contains(&ran.stderr, "cannot read the request");
    assert!(fx.nh_calls().is_empty());
}

/// A socket that the user may not use is said as that, and the task is not run here instead.
#[test]
fn other_group() {
    // The mode of a socket does not bind root.
    // SAFETY: geteuid has no arguments.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let (fx, socket) = machine();
    std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o000)).unwrap();
    let ran = fx.run(&["build"]);
    assert_eq!(ran.code, 1, "{}{}", ran.stdout, ran.stderr);
    assert_contains(&ran.stderr, "cannot reach");
    assert_contains(&ran.stderr, "Only root and the members of the group nxf");
    assert!(fx.nh_calls().is_empty());
}

/// The empty socket override reaches the real CLI and runs the task locally.
#[test]
fn empty_override_is_local() {
    let mut fx = fixture();
    fx.set("NXF_SOCKET", Path::new(""));
    fx.run(&["build"]).ok();
    assert_eq!(fx.nh_actions(), ["build"]);
}

/// Requests accept at most 64 arguments, of at most 4096 bytes each.
#[test]
fn request_limits() {
    let longest = "é".repeat(2048);
    let at_limit = request(&[longest.as_str(); 64]);
    assert_eq!(Request::parse(&at_limit.to_json()), Ok(at_limit));
    let too_many = request(&["build"; 65]);
    assert_contains(
        &Request::parse(&too_many.to_json()).unwrap_err(),
        "64 arguments",
    );
    let too_long = request(&["build", &(longest + "x")]);
    assert_contains(
        &Request::parse(&too_long.to_json()).unwrap_err(),
        "4096 bytes",
    );
}

fn connect(path: &Path) -> UnixStream {
    let stream = UnixStream::connect(path).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    stream
        .set_write_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    stream
}

/// An incomplete request is closed about ten seconds after connecting.
#[test]
fn incomplete_request_expires() {
    use std::io::Read;

    let (_fx, path) = machine();
    let mut stream = connect(&path);
    stream
        .set_read_timeout(Some(Duration::from_secs(14)))
        .unwrap();
    let start = Instant::now();
    stream.write_all(&[b'H', 0]).unwrap();
    // read_to_end retries EINTR when another test sends a terminal signal.
    assert_eq!(stream.take(1).read_to_end(&mut Vec::new()).unwrap(), 0);
    assert!(start.elapsed() >= Duration::from_secs(9));
    assert!(start.elapsed() < Duration::from_secs(14));
}

/// An invalid frame during a task stops the whole group and frees the lock.
#[test]
fn invalid_frame_stops_the_task() {
    use std::io::Read;

    let release = common::temp_dir("release").join("go");
    let pids = common::temp_dir("pids").join("pids");
    let (_fx, path) = machine_with(&[("NXF_TEST_NH_WAIT", &release), ("NXF_TEST_NH_PIDS", &pids)]);
    let mut stream = connect(&path);
    socket::send(&mut stream, &Frame::Hello(request(&["build"]).to_json())).unwrap();
    until("the build", || !said(&pids).is_empty());
    let started = said(&pids);
    let (task, sleeper) = started.split_once(' ').unwrap();
    stream.write_all(&[b'R', 0, 0, 0, 0]).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(14)))
        .unwrap();
    stream.read_to_end(&mut Vec::new()).unwrap();
    assert!(!alive(task) && !alive(sleeper));
    assert_eq!(
        ask(&path, &request(&["--dry-run", "build"])).last(),
        Some(&Frame::Exit(0))
    );
}

/// A FIFO at the run lock is refused even when nobody holds it open.
#[test]
fn fifo_lock_is_refused() {
    let (fx, path) = machine();
    std::fs::create_dir_all(&fx.updater).unwrap();
    let lock = fx.updater.join("run.lock");
    let name = std::ffi::CString::new(lock.as_os_str().as_encoded_bytes()).unwrap();
    // SAFETY: the name is a live NUL-terminated path in the fixture.
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    use std::os::unix::fs::OpenOptionsExt;
    let open_reader = || {
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&lock)
            .unwrap()
    };
    let refuse = |hint| {
        let mut stream = connect(&path);
        socket::send(&mut stream, &Frame::Hello(request(&["build"]).to_json())).unwrap();
        let mut decoder = Decoder::default();
        loop {
            let read = decoder.feed(&mut stream);
            // Unblock a server that regressed to a blocking open before failing.
            let _reader = read.is_err().then(open_reader);
            assert!(!read.unwrap());
            if let Some(frame) = decoder.frame().unwrap() {
                let Frame::Refused(why) = frame else {
                    panic!("expected refusal, got {frame:?}")
                };
                assert_contains(&why, hint);
                break;
            }
        }
    };
    refuse("cannot open");
    // With a reader the open succeeds, so the descriptor type check must refuse it.
    let _reader = open_reader();
    refuse("not a regular file");
    assert!(fx.nh_calls().is_empty());
}

fn nonreading_build(fx: &Fixture, release: &Path) {
    common::write_script(&fx.dir.join("bin/nh"), &format!(
        "#!/usr/bin/env bash\nsleep 1\nprintf 'still running\\n' > /proc/$PPID/fd/1\nfor _ in $(seq 500); do [[ -e '{}' ]] && break; sleep 0.02; done\n[[ -e '{}' ]] || exit 2\nln -sfn \"$NXF_TEST_BUILD\" \"${{@: -1}}\"\n",
        release.display(),
        release.display(),
    ));
}

/// A client that sends more than the child can take still receives output and exit.
#[test]
fn input_flood_keeps_output_flowing() {
    let (fx, _) = machine();
    let release = fx.dir.join("release");
    let shown = fx.dir.join("shown");
    let input = fx.dir.join("input");
    nonreading_build(&fx, &release);
    std::fs::write(&input, vec![b'a'; 4 << 20]).unwrap();
    let mut client = fx
        .command(&["build"])
        .stdin(std::fs::File::open(input).unwrap())
        .stdout(std::fs::File::create(&shown).unwrap())
        .spawn()
        .unwrap();
    until("output from a task with full stdin", || {
        said(&shown).contains("still running")
    });
    std::fs::write(release, "").unwrap();
    // The task ended well, so a relay that failed on its closed input shows.
    assert_eq!(finish(&mut client).code(), Some(0));
}

/// One input frame larger than the pipe still leaves the server free to relay output.
#[test]
fn oversized_input_keeps_output_flowing() {
    let (fx, path) = machine();
    let release = fx.dir.join("release");
    nonreading_build(&fx, &release);
    let mut stream = connect(&path);
    socket::send(&mut stream, &Frame::Hello(request(&["build"]).to_json())).unwrap();
    socket::send(&mut stream, &Frame::Input(vec![b'a'; 1 << 20])).unwrap();
    let mut decoder = Decoder::default();
    let result = (|| {
        while !decoder.feed(&mut stream)? {
            while let Some(frame) = decoder.frame().unwrap() {
                if matches!(frame, Frame::Output(bytes) if bytes.windows(13).any(|part| part == b"still running"))
                {
                    return Ok(true);
                }
            }
        }
        Ok::<_, std::io::Error>(false)
    })();
    std::fs::write(release, "").unwrap();
    assert!(
        result.unwrap(),
        "the server closed without relaying live output"
    );
    // The task ended well, so a relay that failed on its closed input shows.
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let exit = loop {
        let closed = decoder.feed(&mut stream).unwrap();
        let mut found = None;
        while let Some(frame) = decoder.frame().unwrap() {
            if let Frame::Exit(code) = frame {
                found = Some(code);
            }
        }
        if let Some(code) = found {
            break code;
        }
        assert!(!closed, "the server closed without an exit status");
    };
    assert_eq!(exit, 0);
}

/// Output fills a bounded relay and a reader that never resumes loses its task.
#[test]
fn stalled_output_releases_the_lock() {
    let (fx, path) = machine();
    let writer = fx.dir.join("writer");
    let finished = fx.dir.join("finished");
    common::write_script(&fx.dir.join("bin/nh"), &format!(
        "#!/usr/bin/env bash\necho $$ > '{}'\nhead -c 16777216 /dev/zero > /proc/$PPID/fd/1\ntouch '{}'\nexit 1\n",
        writer.display(), finished.display(),
    ));
    let mut stream = connect(&path);
    socket::send(&mut stream, &Frame::Hello(request(&["build"]).to_json())).unwrap();
    until("the output writer", || !said(&writer).is_empty());
    let pid = said(&writer);
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(5) {
        assert!(alive(&pid));
        assert!(
            !finished.exists(),
            "the task finished writing while the client was stalled"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    while alive(&pid)
        || !matches!(
            ask(&path, &request(&["--dry-run", "build"])).last(),
            Some(Frame::Exit(0))
        )
    {
        assert!(
            start.elapsed() < Duration::from_secs(75),
            "the stalled reader kept the run lock"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(start.elapsed() >= Duration::from_secs(59));
    assert!(!finished.exists());
    drop(stream);
}

/// Short pipe writes keep all input in order before EOF reaches the task.
#[test]
fn short_writes_keep_input() {
    let (fx, path) = machine();
    let copy = fx.dir.join("copied");
    common::write_script(
        &fx.dir.join("bin/nh"),
        &format!(
            "#!/usr/bin/env bash\ncat /proc/$PPID/fd/0 > '{}'\nexit 1\n",
            copy.display()
        ),
    );
    let bytes: Vec<u8> = (0..256 * 1024).map(|offset| (offset % 251) as u8).collect();
    let mut stream = connect(&path);
    for frame in [
        Frame::Hello(request(&["build"]).to_json()),
        Frame::Input(bytes.clone()),
        Frame::InputEnd,
    ] {
        socket::send(&mut stream, &frame).unwrap();
    }
    let mut decoder = Decoder::default();
    'read: loop {
        assert!(
            !decoder.feed(&mut stream).unwrap(),
            "server closed before exit"
        );
        while let Some(frame) = decoder.frame().unwrap() {
            if matches!(frame, Frame::Exit(1)) {
                break 'read;
            }
        }
    }
    assert!(
        std::fs::read(copy).unwrap() == bytes,
        "the task received different bytes"
    );
}

/// A path that leads to a regular file through a link cannot be locked.
#[test]
fn symlink_lock_is_refused() {
    let (fx, path) = machine();
    std::fs::create_dir_all(&fx.updater).unwrap();
    let target = fx.dir.join("regular");
    std::fs::write(&target, "").unwrap();
    std::os::unix::fs::symlink(target, fx.updater.join("run.lock")).unwrap();
    let mut stream = connect(&path);
    socket::send(&mut stream, &Frame::Hello(request(&["build"]).to_json())).unwrap();
    let mut decoder = Decoder::default();
    loop {
        assert!(!decoder.feed(&mut stream).unwrap());
        if let Some(frame) = decoder.frame().unwrap() {
            let Frame::Refused(why) = frame else {
                panic!("expected refusal, got {frame:?}")
            };
            assert_contains(&why, "cannot open");
            break;
        }
    }
    assert!(fx.nh_calls().is_empty());
}

/// The audit line identifies the connection's UID and escapes control bytes.
#[test]
fn audit_escapes_arguments() {
    use std::io::Read;

    let fx = fixture();
    let (mut client, server) = UnixStream::pair().unwrap();
    let mut child = fx
        .command(&["serve"])
        .stdin(Stdio::from(OwnedFd::from(server.try_clone().unwrap())))
        .stdout(Stdio::from(OwnedFd::from(server)))
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let argument = "unknown\n\x1b";
    socket::send(&mut client, &Frame::Hello(request(&[argument]).to_json())).unwrap();
    client.read_to_end(&mut Vec::new()).unwrap();
    assert!(finish(&mut child).success());
    let mut journal = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut journal)
        .unwrap();
    // SAFETY: geteuid reads the effective user ID of this process.
    let uid = unsafe { libc::geteuid() };
    assert_eq!(
        journal,
        format!("nxf serve: user {uid} runs: nxf [{argument:?}]\n")
    );
}

/// A long request makes one short line in the journal, not several records.
#[test]
fn audit_is_one_short_line() {
    use std::io::Read;

    let fx = fixture();
    let (mut client, server) = UnixStream::pair().unwrap();
    let mut child = fx
        .command(&["serve"])
        .stdin(Stdio::from(OwnedFd::from(server.try_clone().unwrap())))
        .stdout(Stdio::from(OwnedFd::from(server)))
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let long = "x".repeat(4000);
    let args: Vec<&str> = std::iter::repeat_n(long.as_str(), 40).collect();
    socket::send(&mut client, &Frame::Hello(request(&args).to_json())).unwrap();
    client.read_to_end(&mut Vec::new()).unwrap();
    assert!(finish(&mut child).success());
    let mut journal = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut journal)
        .unwrap();
    assert_eq!(journal.lines().count(), 1, "{journal}");
    assert!(journal.len() < 2300, "{} bytes", journal.len());
    assert_contains(&journal, "(cut, 40 arguments)");
}

/// A client's refresh request reaches Nix when the task runs through the socket.
#[test]
fn refresh() {
    let (fx, _) = machine();
    let log = common::spy(&fx, "nix");
    fx.run(&["update", "a", "--refresh", "--json"]).ok();
    let updates: Vec<_> = common::calls(&log)
        .into_iter()
        .filter(|call| call.starts_with("flake update "))
        .collect();
    assert_eq!(updates.len(), 1);
    assert!(updates[0].starts_with("flake update a "));
    assert!(updates[0].split_whitespace().any(|arg| arg == "--refresh"));
}
