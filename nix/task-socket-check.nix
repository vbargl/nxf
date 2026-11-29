# Boots a machine and checks that a task is run by the user nxf, whoever
# asks for it: members of the group and root through the socket, with the
# same result and the same owner of what it writes; that a user outside the
# group is refused; and that the group has no sudo.
{ self, pkgs }:
let
  system = pkgs.runCommand "nxf-test-system" { } "mkdir $out";
  # Only nh is mocked. The unit of the socket finds it before the real one.
  nh = pkgs.writeShellScriptBin "nh" ''
    ln -sfn ${system} "''${@: -1}"
  '';
  package = pkgs.symlinkJoin {
    name = "nxf-with-mock-nh";
    paths = [
      self.packages.${pkgs.stdenv.hostPlatform.system}.nxf
      nh
    ];
    meta.mainProgram = "nxf";
  };
in
pkgs.testers.runNixOSTest {
  name = "nxf-task-socket";
  nodes.machine = {
    imports = [ self.nixosModules.default ];
    services.nxf = {
      enable = true;
      flake = "/srv/machine";
      inherit package;
    };
    users.users = {
      alice = {
        isNormalUser = true;
        extraGroups = [ "nxf" ];
      };
      outsider.isNormalUser = true;
    };
    nix.settings.experimental-features = [
      "nix-command"
      "flakes"
    ];
  };
  testScript = ''
    machine.start()
    machine.wait_for_unit("multi-user.target")
    machine.wait_for_unit("nxf.socket")
    machine.succeed("mkdir -p /srv/input /srv/machine")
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
    machine.succeed("git -C /srv/machine add . && git -C /srv/machine -c user.name=test -c user.email=test@example.invalid commit -qm fixture")
    machine.succeed("systemctl restart nxf-permissions.service")
    tree = machine.succeed("git -C /srv/machine rev-parse 'HEAD^{tree}'").strip()
    record = "/var/lib/nxf/systems/" + tree

    # The socket is the group's and root's.
    assert machine.succeed("stat -c '%a %U %G' /run/nxf/nxf.sock").strip() == "660 root nxf"

    def task(user, home="", flake="", terminal=False):
        # What the person has in the environment is theirs: the task must not see it.
        env = "NO_COLOR=1"
        if home:
            env += " HOME=" + home
        if flake:
            env += " NXF_FLAKE=" + flake
        command = "nxf build"
        if terminal:
            command = "script --quiet --return --command 'nxf build' /dev/null"
        return machine.succeed("sudo -u " + user + " env " + env + " " + command + " 2>&1")

    # A member of the group: the build is the service's, and so is what it wrote.
    assert "Built" in task("alice")
    assert machine.succeed("stat -c '%U %G' " + record).strip() == "nxf nxf"
    assert machine.succeed("readlink " + record).strip() == "${system}"
    machine.succeed("rm " + record)

    # With another home and another flake in the caller's environment the same
    # task is run: the flake is the service's, and nothing is written in that home.
    assert "Built" in task("alice", home="/home/alice/elsewhere", flake="/nonexistent")
    assert machine.succeed("stat -c '%U %G' " + record).strip() == "nxf nxf"
    machine.fail("test -e /home/alice/elsewhere")
    assert machine.succeed("readlink " + record).strip() == "${system}"
    machine.succeed("rm " + record)

    # With a terminal on the client: the same.
    assert "Built" in task("alice", terminal=True)
    assert machine.succeed("stat -c '%U %G' " + record).strip() == "nxf nxf"
    assert machine.succeed("readlink " + record).strip() == "${system}"
    machine.succeed("rm " + record)

    # Root too: the result does not depend on who is asking.
    assert "Built" in machine.succeed("NXF_FLAKE=/nonexistent nxf build")
    assert machine.succeed("stat -c '%U %G' " + record).strip() == "nxf nxf"
    assert machine.succeed("readlink " + record).strip() == "${system}"
    machine.succeed("rm " + record)

    # The server said whose task it ran.
    uid = machine.succeed("id -u alice").strip()
    machine.succeed(f"journalctl --no-pager | grep -F 'user {uid} runs: nxf [\"build\"]'")

    # A user outside the group has no access to the socket, and the task is not run here instead.
    result = machine.fail("sudo -u outsider nxf build 2>&1")
    assert "cannot reach /run/nxf/nxf.sock" in result, result
    assert "Only root and the members of the group nxf" in result, result
    machine.fail("test -e " + record)

    # Only tasks run through the socket: a command cannot be asked for.
    machine.succeed("sudo -u alice nxf hold --reason test")
    machine.succeed("sudo -u alice nxf release")

    # The group has no sudo; the user nxf has it, for the switch.
    result = machine.fail("sudo -u alice env LC_ALL=C sudo --non-interactive true 2>&1")
    assert "a password is required" in result, result
    machine.succeed("runuser -u nxf -- sudo --non-interactive true")
  '';
}
