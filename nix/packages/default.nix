{
  self,
  nixpkgs,
  pkgs,
}:
rec {
  nxf = pkgs.callPackage ./nxf.nix { inherit provision; };
  default = nxf;
  provision = import ./provision.nix { inherit pkgs; };
  initModule = import ../templates/generate.nix { inherit self nixpkgs pkgs; };
}
