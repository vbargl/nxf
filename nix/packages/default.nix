{
  self,
  nixpkgs,
  pkgs,
}:
rec {
  nxf = pkgs.callPackage ./nxf.nix { };
  default = nxf;
  provision = import ./provision.nix { inherit pkgs; };
  initModule = import ../templates/generate.nix { inherit self nixpkgs pkgs; };
}
