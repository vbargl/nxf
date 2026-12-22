{ self, pkgs }:
let
  inherit (self.lib) secretPath secretCredential mkMachine;
  machine = mkMachine {
    inherit (pkgs.stdenv.hostPlatform) system;
    inputs.label = "machine";
    specialArgs.suffix = "-test";
    modules = [
      ({ inputs, suffix, ... }: {
        networking.hostName = inputs.label + suffix;
        system.stateVersion = "25.11";
      })
    ];
  };
  rejected = value: !(builtins.tryEval value).success;
in
assert machine.config.networking.hostName == "machine-test";
assert !machine.config.services.nxf.enable;
assert machine.config.services.nxf.flake == "/etc/nixos";
assert secretPath "app/key" == "/etc/nixos/secrets/app/key";
assert secretCredential "key" "app/key" == "key:/etc/nixos/secrets/app/key";
assert !(builtins.hasContext (secretCredential "key" "app/key"));
assert builtins.all (name: rejected (secretPath name)) [
  ""
  "/absolute"
  "../a"
  "a/../b"
  "a//b"
  "./a"
  "a/"
  "a:b"
  ./lib.nix
];
assert rejected (secretCredential "id:path" "key");
pkgs.runCommand "nxf-lib-check" { } "touch $out"
