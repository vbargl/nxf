{
  self,
  nixpkgs,
  pkgs,
}:
let
  packages = self.packages.${pkgs.stdenv.hostPlatform.system};
in
{
  package = packages.nxf;
  lib = import ./lib.nix { inherit self pkgs; };
  module = import ./module.nix { inherit self nixpkgs pkgs; };
  provision = import ./provision.nix {
    inherit pkgs;
    package = packages.provision;
  };
  shared-records = import ./shared-records.nix { inherit self pkgs; };
  task-socket = import ./task-socket.nix { inherit self pkgs; };
  management = import ./management.nix { inherit self pkgs; };
  init-module =
    pkgs.runCommand "nxf-init-module-check" { }
      "diff --unified ${../templates/nxf.nix} ${packages.initModule} && touch $out";
}
