{
  description = "nxf keeps a NixOS machine's local flake updated";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    { self, nixpkgs }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      each = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in
    {
      lib.secretPath =
        name:
        assert
          builtins.isString name
          && builtins.match "[A-Za-z0-9_][A-Za-z0-9._-]*(/[A-Za-z0-9_][A-Za-z0-9._-]*)*" name != null;
        "/etc/nixos/secrets/${name}";

      packages = each (pkgs: rec {
        nxf = pkgs.callPackage ./nix/package.nix { };
        default = nxf;
        provision = import ./nix/provision.nix { inherit pkgs; };
        initModule = import ./nix/init-module.nix { inherit self nixpkgs pkgs; };
      });

      nixosModules.default = import ./nix/module.nix self;

      checks = each (pkgs: {
        provision =
          pkgs.runCommand "nxf-provision-test"
            {
              nativeBuildInputs = [
                self.packages.${pkgs.stdenv.hostPlatform.system}.provision
                pkgs.openssl
              ];
            }
            ''
              mkdir -p machine/etc
              nxf-provision example.test machine operator
              test ! -e machine/etc/nxf/pki/ca-key.pem
              openssl verify -CAfile operator/ca.pem -purpose sslserver -verify_hostname example.test machine/etc/nxf/pki/server.pem
              openssl verify -CAfile machine/etc/nxf/pki/ca.pem -purpose sslclient operator/admin.pem
              if nxf-provision example.test machine another; then exit 1; fi
              touch "$out"
            '';
        package = self.packages.${pkgs.stdenv.hostPlatform.system}.nxf;
        module = import ./nix/module-check.nix { inherit self nixpkgs pkgs; };
        shared-records = import ./nix/shared-records-check.nix { inherit self pkgs; };
        task-socket = import ./nix/task-socket-check.nix { inherit self pkgs; };
        management = import ./nix/management-check.nix { inherit self pkgs; };
        # nix/nxf.nix is generated; `just generate` renews it.
        init-module =
          pkgs.runCommand "nxf-init-module-check" { }
            "diff --unified ${./nix/nxf.nix} ${
              self.packages.${pkgs.stdenv.hostPlatform.system}.initModule
            } && touch $out";
      });

      devShells = each (pkgs: {
        default = pkgs.mkShell {
          packages = with pkgs; [
            cargo
            protobuf
            openssl
            clippy
            rustc
            rustfmt
            rust-analyzer
            dix
            git
            nh
            # The tests run these; the host's may be missing or behave differently.
            # `.out` keeps their headers out of the shell.
            nix.out
            openssh.out
            util-linux
            just
            nixfmt
          ];
        };
      });

      formatter = each (pkgs: pkgs.nixfmt-tree);
    };
}
