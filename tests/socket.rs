//! Tests for src/socket.rs, src/serve.rs and src/forward.rs: a task that a
//! person starts is run by `nxf serve` with the environment of the server,
//! and its output and status come back. A thread stands in for systemd and
//! starts `nxf serve` for each connection of a socket in the fixture.

mod common;

use std::collections::BTreeMap;
use std::os::fd::OwnedFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use common::{assert_contains, fake_systems, fixture, saved, Fixture, NXF};
use nxf::forward;
use nxf::socket::{self, Decoder, Frame, Request};

/// Listens on a socket of the fixture and serves each connection as the unit
/// of the module does: `nxf serve` with the connection as input and output,
/// and the environment of the fixture, which is the environment of the service.
fn listen(fx: &Fixture) -> PathBuf {
    let path = fx.dir.join("nxf.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let env: BTreeMap<String, String> = fx.env.clone();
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
fn ask(socket: &PathBuf, request: &Request) -> Vec<Frame> {
    let mut stream = UnixStream::connect(socket).unwrap();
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
    assert_contains(&Request::parse(other).unwrap_err(), "talks protocol");
    assert_contains(&Request::parse("not json").unwrap_err(), "no JSON");
}

/// A task is run by the server: the same run as at the keyboard, with its
/// output and its status.
#[test]
fn task_through_the_socket() {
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
fn json_through_the_socket() {
    let (fx, _) = machine();
    let ran = fx.run(&["--json", "build"]);
    ran.ok();
    let results: serde_json::Value = serde_json::from_str(&ran.stdout).unwrap();
    assert_eq!(results[0]["task"], "build");
}

/// The socket is the one named, the machine's own when it is there, and none when the setting is empty.
#[test]
fn which_socket() {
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
    assert!(fx.nh_calls().is_empty());
}

/// The server runs tasks and nothing else: not a command, and not for a
/// client of another version.
#[test]
fn only_tasks() {
    let (fx, socket) = machine();
    for (args, why) in [
        (&["hold", "--reason", "x"][..], "hold is a command"),
        (&["install", "/tmp/x"][..], "install is a command"),
        (&["serve"][..], "serve is a command"),
        (&[][..], "No task is given"),
    ] {
        let frames = ask(&socket, &request(args));
        match &frames[..] {
            [Frame::Refused(said)] => assert_contains(said, why),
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
        Some(Frame::Refused(said)) => assert_contains(&said, "protocol"),
        other => panic!("{other:?}"),
    }
    assert!(fx.nh_calls().is_empty());
}

/// With a terminal on the client the task gets one: the output is that of a
/// terminal, and the task runs as it does at a keyboard.
#[test]
fn terminal_through_the_socket() {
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
    let second = fx.run(&["build"]);
    assert_eq!(second.code, 1, "{}{}", second.stdout, second.stderr);
    assert_contains(&second.stderr, "Another run is going on");
    // The automatic update does not wait for a task: it reports that it did not run.
    fx.run(&["auto-update"]).ok();
    let result = &saved(&fx)["results"][0];
    assert_eq!(result["outcome"], "skipped");
    assert_eq!(result["details"][0], "another run is going on");
    std::fs::write(&release, "").unwrap();
    assert!(first.wait().unwrap().success());
    assert_eq!(fx.nh_actions(), ["build"]);
    fx.run(&["build"]).ok();
}

/// A client that leaves stops the task, and the next run is not refused.
#[test]
fn client_leaves() {
    let release = common::temp_dir("release").join("go");
    let (fx, socket) = machine_with(&[("NXF_TEST_NH_WAIT", &release)]);
    let mut client = fx
        .command(&["build"])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    until("the build", || !fx.nh_calls().is_empty());
    client.kill().unwrap();
    client.wait().unwrap();
    // Not released: the task had to be stopped, or the lock would stay. A
    // task that only prints what it would do is served when the lock is free.
    until("the lock", || {
        matches!(
            ask(&socket, &request(&["--dry-run", "build"])).last(),
            Some(Frame::Exit(0))
        )
    });
}
