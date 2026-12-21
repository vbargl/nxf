{ pkgs }:
pkgs.mkShell {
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
}
