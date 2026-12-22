# Only the service account owns the checkout, state and records.
{ self, pkgs }:
pkgs.testers.runNixOSTest {
  name = "nxf-shared-records";
  nodes.machine = {
    imports = [ self.nixosModules.default ];
    services.nxf = {
      enable = true;
      flake = "/srv/machine";
    };
    users.users = {
      alice = {
        isNormalUser = true;
        extraGroups = [ "nxf" ];
      };
      outsider.isNormalUser = true;
    };
    systemd.services.nxf-api.wantedBy = pkgs.lib.mkForce [ ];
    nix.settings.experimental-features = [
      "nix-command"
      "flakes"
    ];
  };
  testScript = ''
    machine.start()
    machine.wait_for_unit("multi-user.target")
    machine.succeed("mkdir -p /srv/input /srv/machine /var/cache/nxf")
    machine.succeed("chown nxf:nxf /var/cache/nxf")
    machine.succeed("echo source > /srv/input/value")
    machine.succeed("git -C /srv/input init -q && git -C /srv/input add . && git -C /srv/input -c user.name=test -c user.email=test@example.invalid commit -qm input")
    machine.succeed("""cat > /srv/machine/flake.nix <<'EOF'
    {
      inputs.source = { url = "git+file:///srv/input"; flake = false; };
      outputs = _: { nixosConfigurations.default = {}; };
    }
    EOF""")
    machine.succeed("git -C /srv/machine init -q && git -C /srv/machine add .")
    machine.succeed("nix flake lock /srv/machine")
    machine.succeed("chown -R nxf:nxf /srv/input")
    machine.succeed("git -C /srv/machine add . && git -C /srv/machine -c user.name=test -c user.email=test@example.invalid commit -qm fixture")
    machine.succeed("git -C /srv/machine config core.sharedRepository group")
    machine.succeed("chown alice:nxf /srv/machine/.git/index /srv/machine/flake.lock")
    machine.succeed("chmod 2775 /srv/machine /srv/machine/.git /var/lib/nxf /var/lib/nxf/systems")
    machine.succeed("echo secrets/ >> /srv/machine/.git/info/exclude")
    machine.succeed("mkdir -m 700 /srv/machine/secrets && touch /srv/machine/secrets/key && chmod 600 /srv/machine/secrets/key")
    machine.succeed("ln -s /srv/machine/secrets/key /var/lib/nxf/link")
    machine.succeed("systemctl restart nxf-permissions.service")
    for path in ["/srv/machine", "/var/lib/nxf", "/var/lib/nxf/systems"]:
        assert machine.succeed("stat -c '%a %U %G' " + path).strip() == "700 nxf nxf", path
    for path in ["/srv/machine/.git/index", "/srv/machine/flake.lock"]:
        assert machine.succeed("stat -c '%U %G' " + path).strip() == "nxf nxf", path
    assert machine.succeed("stat -c '%a %U %G' /srv/machine/secrets/key").strip() == "600 root root"
    machine.fail("sudo -u nxf git -C /srv/machine config --get core.sharedRepository | grep -Fx group")
    # tmpfiles must correct an existing directory, including one root made 0755.
    machine.succeed("chmod 0755 /var/lib/nxf/systems && systemd-tmpfiles --create")
    assert machine.succeed("stat -c '%a %U %G' /var/lib/nxf/systems").strip() == "700 nxf nxf"
    tree = machine.succeed("sudo -u nxf git -C /srv/machine rev-parse 'HEAD^{tree}'").strip()
    record = "/var/lib/nxf/systems/" + tree

    machine.succeed("sudo -u nxf ln -s /run/current-system " + record)
    machine.fail("test -S /run/nxf/nxf.sock")
    for user in ["alice", "outsider"]:
        machine.fail(f"sudo -u {user} test -w /run/nxf/worker.sock")
        machine.fail(f"sudo -u {user} cat /srv/machine/flake.nix")
        machine.fail(f"sudo -u {user} rm {record}")
    machine.succeed("systemctl restart nxf-permissions.service")
  '';
}
