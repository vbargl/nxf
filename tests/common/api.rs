use super::Fixture;
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command};
use std::time::{Duration, Instant};
pub struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub fn issue(dir: &Path, name: &str, subject: &str, issuer: Option<&str>) {
    let mut command = Command::new("openssl");
    command.current_dir(dir).args([
        "req",
        "-x509",
        "-newkey",
        "ed25519",
        "-noenc",
        "-days",
        "1",
        "-subj",
        subject,
        "-keyout",
        &format!("{name}.key"),
        "-out",
        &format!("{name}.pem"),
    ]);
    if let Some(ca) = issuer {
        command.args(["-CA", &format!("{ca}.pem"), "-CAkey", &format!("{ca}.key")]);
        command.args(["-addext", "basicConstraints=critical,CA:FALSE"]);
        if name == "server" {
            command.args([
                "-addext",
                "subjectAltName=DNS:localhost",
                "-addext",
                "extendedKeyUsage=serverAuth",
            ]);
        } else {
            command.args(["-addext", "extendedKeyUsage=clientAuth"]);
        }
    } else {
        command.args(["-addext", "basicConstraints=critical,CA:TRUE"]);
    }
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

pub fn listen(fx: &Fixture) -> (Server, String) {
    let dir = &fx.dir;
    let address = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let mut server = Server(
        fx.command(&[
            "api",
            "--listen",
            &address.to_string(),
            "--ca",
            "ca.pem",
            "--cert",
            "server.pem",
            "--key",
            "server.key",
        ])
        .current_dir(dir)
        .spawn()
        .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while TcpStream::connect(address).is_err() {
        assert!(
            server.0.try_wait().unwrap().is_none(),
            "API exited before listening"
        );
        assert!(Instant::now() < deadline, "API startup timed out");
        std::thread::sleep(Duration::from_millis(20));
    }
    let endpoint = format!("https://localhost:{}", address.port());

    (server, endpoint)
}

pub fn start(fx: &Fixture) -> Server {
    let dir = &fx.dir;
    issue(dir, "ca", "/CN=trusted", None);
    issue(dir, "server", "/CN=localhost", Some("ca"));
    issue(dir, "admin", "/CN=A/OU=admin", Some("ca"));
    let (server, endpoint) = listen(fx);
    let config = Path::new(&fx.env["XDG_CONFIG_HOME"]).join("nxf");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("contexts.toml"),format!("current='node'\n[contexts.node]\nendpoint='{endpoint}'\nca='{0}/ca.pem'\ncert='{0}/admin.pem'\nkey='{0}/admin.key'\n",dir.display())).unwrap();
    server
}
