{ self, nixpkgs }:
let
  each =
    f:
    nixpkgs.lib.genAttrs [ "x86_64-linux" "aarch64-linux" ] (
      system:
      f {
        inherit self nixpkgs;
        pkgs = nixpkgs.legacyPackages.${system};
      }
    );
in
{
  lib = import ./lib { inherit self nixpkgs; };
  packages = each (import ./packages);
  nixosModules.default = import ./modules/nxf self;
  checks = each (import ./checks);
  devShells = each ({ pkgs, ... }: { default = import ./shell.nix { inherit pkgs; }; });
  formatter = each ({ pkgs, ... }: pkgs.nixfmt-tree);
}
