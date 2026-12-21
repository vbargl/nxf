# Exercise the packaged API and the recovery timer with real mTLS and local Git.
{ self, pkgs }:
let
  candidate = pkgs.runCommand "nxf-candidate" { } "mkdir $out";
  running = "/var/lib/nxf/mock-running";
  nh = pkgs.writeShellScriptBin "nh" ''
    set -eu
    echo "$2" >> /var/lib/nxf/actions
    case "$2" in
      build)
        target=${candidate}
        if test -e /var/lib/nxf/pause; then
          touch /var/lib/nxf/paused
          for i in {1..60}; do
            test -e /var/lib/nxf/pause || break
            sleep 1
          done
          test ! -e /var/lib/nxf/pause
        fi
        ;;
      test) target=$3; ln -sfn "$target" ${running} ;;
      boot) target=$3 ;;
      *) exit 1 ;;
    esac
    ln -sfn "$target" "''${@: -1}"
  '';
  package = pkgs.symlinkJoin {
    name = "nxf-management-with-mock-nh";
    paths = [
      self.packages.${pkgs.stdenv.hostPlatform.system}.nxf
      nh
    ];
    meta.mainProgram = "nxf";
  };
in
pkgs.testers.runNixOSTest {
  name = "nxf-management";
  nodes.machine = { lib, ... }: {
    imports = [ self.nixosModules.default ];
    services.nxf = {
      api.enable = true;
      autoUpdate = {
        enable = true;
        schedule = "2099-01-01 00:00:00";
      };
      inherit package;
    };
    environment.systemPackages = [ pkgs.openssl ];
    nix.settings.experimental-features = [
      "nix-command"
      "flakes"
    ];
    systemd.services.nxf-api = {
      wantedBy = lib.mkForce [ ];
    };
    systemd.services."nxf-worker@".environment = {
      NXF_SYSTEM = running;
      NXF_INPUT = "git+file:///srv/input";
    };
    systemd.services."nxf@".environment = {
      NXF_SYSTEM = running;
      NXF_INPUT = "git+file:///srv/input";
    };
    systemd.services.nxf-auto-update.environment.NXF_INPUT = "git+file:///srv/input";
    systemd.services.nxf-recover.environment.NXF_SYSTEM = running;
    systemd.services.nxf-auto-update.environment.NXF_SYSTEM = running;
  };
  testScript = ''
    import json

    machine.start()
    machine.wait_for_unit("multi-user.target")
    machine.wait_for_unit("nxf-recover.timer")
    machine.succeed("mkdir -p /etc/nixos /srv/input /etc/nxf/pki")
    initial = machine.succeed("readlink -f /run/current-system").strip()
    machine.succeed(f"ln -s {initial} ${running}")
    git = "git -c user.name=test -c user.email=test@example.invalid"
    machine.succeed("echo '{outputs = _: {};}' > /srv/input/flake.nix && echo one > /srv/input/value && git -C /srv/input init -q && git -C /srv/input add .")
    machine.succeed(git + " -C /srv/input commit -qm initial")
    machine.succeed("""cat > /etc/nixos/flake.nix <<'EOF'
    {
      inputs.nxf.url = "git+file:///srv/input";
      outputs = _: { nixosConfigurations.default = {}; };
    }
    EOF""")
    machine.succeed("git -C /etc/nixos init -q && git -C /etc/nixos add . && nix flake lock /etc/nixos")
    machine.succeed("git -C /etc/nixos add . && " + git + " -C /etc/nixos commit -qm fixture")
    original = machine.succeed("git -C /etc/nixos rev-parse HEAD").strip()
    tree = machine.succeed("git -C /etc/nixos rev-parse 'HEAD^{tree}'").strip()
    machine.succeed(f"ln -s {initial} /var/lib/nxf/systems/{tree}")
    machine.succeed("mkdir -m 755 /etc/nixos/modules && mkdir -m 711 /etc/nixos/secrets")
    machine.succeed("chown -R nxf:nxf /srv/input && systemctl restart nxf-permissions.service")

    pki = "cd /etc/nxf/pki && "
    issue = pki + "umask 077 && openssl req -x509 -newkey ed25519 -noenc -days 1 "
    machine.succeed(issue + "-subj /CN=ca -addext basicConstraints=critical,CA:TRUE -keyout ca.key -out ca.pem")
    for name, usage, subject in [
        ("server", "serverAuth", "/CN=localhost"),
        ("admin", "clientAuth", "/CN=operator/OU=admin"),
        ("reader", "clientAuth", "/CN=observer/OU=reader"),
    ]:
        machine.succeed(issue + f"-subj {subject} -CA ca.pem -CAkey ca.key -keyout {name}-key.pem -out {name}.pem "
                        + f"-addext basicConstraints=critical,CA:FALSE -addext extendedKeyUsage={usage} "
                        + ("-addext subjectAltName=DNS:localhost" if name == "server" else ""))
    machine.succeed("sudo -u nxf test -w /etc/nixos/modules && sudo -u nxf test -w /etc/nixos/secrets")
    machine.succeed("systemctl start nxf-api.service")
    machine.wait_for_open_port(7443)

    def cli(command, role="admin"):
        return "nxf " + command + f" --endpoint https://localhost:7443 --ca ca.pem --cert {role}.pem --key {role}-key.pem"

    def request(command, role="admin"):
        return json.loads(machine.succeed(pki + cli(command, role)))

    def bump(value):
        machine.succeed(f"echo {value} > /srv/input/value && sudo -u nxf {git} -C /srv/input commit -qam {value}")
        return machine.succeed("sudo -u nxf git -C /srv/input rev-parse HEAD").strip()

    def actions():
        return machine.succeed("cat /var/lib/nxf/actions").splitlines()

    assert request("status --json", "reader")["confirmed"] == original
    machine.fail(pki + cli("read", "reader"))
    assert [f["path"] for f in request("read")["files"]] == ["flake.nix"]
    pinned = bump("two")
    trial = request("upgrade --try --json")
    assert trial["phase"] == "trial" and trial["revision"] != original, trial
    status = request("status --json", "reader")
    assert status["confirmed"] == original and status["pending"]["revision"] == trial["revision"], status
    machine.succeed("systemctl start nxf-auto-update.service")
    saved = json.loads(machine.succeed("cat /var/lib/nxf/update.json"))
    assert saved["results"][0]["details"] == ["waiting for trial confirmation"], saved
    assert json.loads(machine.succeed("nxf read")) == request("read")
    machine.fail("nxf switch")
    machine.fail("nxf --json upgrade --fleet")
    assert request("status --json")["pending"]["revision"] == trial["revision"]
    bump("three")
    confirmed = request("upgrade --json")
    assert confirmed["revision"] == trial["revision"], confirmed
    lock = json.loads(machine.succeed("cat /etc/nixos/flake.lock"))
    assert lock["nodes"]["nxf"]["locked"]["rev"] == pinned, lock
    assert actions() == ["build", "test", "boot"]
    assert request("rollback --json")["revision"] == original
    assert actions()[-2:] == ["test", "boot"]
    assert machine.succeed("readlink ${running}").strip() == initial

    request("upgrade --try --timeout 7s --json")
    machine.wait_until_succeeds("test ! -e /var/lib/nxf/transaction.json", timeout=12)
    assert actions()[-3:] == ["build", "test", "test"]
    assert machine.succeed("readlink ${running}").strip() == initial
    status = request("status --json")
    assert status["pending"] is None and status["confirmed"] == original, status

    machine.succeed(pki + "EDITOR='sed -i s/default/custom/' " + cli("edit --json"))
    assert "nixosConfigurations.custom" in request("read")["files"][0]["content"]
    assert actions()[-3:] == ["build", "test", "boot"]
    latest = bump("four")
    machine.succeed("systemctl start nxf-auto-update.service")
    assert json.loads(machine.succeed("cat /etc/nixos/flake.lock"))["nodes"]["nxf"]["locked"]["rev"] == latest
    assert request("status --json", "reader")["lastUpdate"] == ["done", "done"]

    # Rotate client trust during an accepted operation. Keep the server chain.
    machine.succeed(pki + "cp ca.pem old-ca.pem")
    machine.succeed(issue + "-subj /CN=rotated -addext basicConstraints=critical,CA:TRUE -keyout rotated.key -out rotated.pem")
    machine.succeed(issue + "-subj /CN=new/OU=reader -CA rotated.pem -CAkey rotated.key -keyout new-key.pem -out new.pem "
                    + "-addext basicConstraints=critical,CA:FALSE -addext extendedKeyUsage=clientAuth")
    latest = bump("five")
    machine.succeed("touch /var/lib/nxf/pause")
    machine.succeed(pki + "(" + cli("upgrade --json") + " >/tmp/upgrade.log 2>&1 </dev/null &)")
    machine.wait_until_succeeds("test -e /var/lib/nxf/paused", timeout=20)
    machine.succeed(pki + "mv rotated.pem ca.pem")
    def rotated_status(role):
        return pki + cli("status --json", role).replace("--ca ca.pem", "--ca old-ca.pem")
    machine.wait_until_succeeds(rotated_status("new"), timeout=20)
    machine.fail(rotated_status("reader"))
    machine.succeed("rm /var/lib/nxf/pause")
    machine.wait_until_succeeds(f"grep -q {latest} /etc/nixos/flake.lock && test ! -e /var/lib/nxf/transaction.json", timeout=20)
    machine.succeed("systemctl stop nxf-api.service")
    machine.fail(rotated_status("new"))
  '';
}
