{
  lib,
  rustPlatform,
  makeWrapper,
  coreutils,
  git,
  gnutar,
  nh,
  nix,
  openssh,
  protobuf,
  provision,
  systemd,
}:

let
  root = ../..;
  manifest = (lib.importTOML (root + "/Cargo.toml")).package;
in
rustPlatform.buildRustPackage {
  pname = manifest.name;
  inherit (manifest) version;

  src = lib.fileset.toSource {
    inherit root;
    fileset = lib.fileset.unions [
      (root + "/Cargo.toml")
      (root + "/Cargo.lock")
      (root + "/build.rs")
      (root + "/proto")
      (root + "/src")
      (root + "/nix/templates/nxf.nix")
    ];
  };
  cargoLock.lockFile = root + "/Cargo.lock";

  nativeBuildInputs = [
    makeWrapper
    protobuf
  ];

  # The tests need a Nix daemon and Git; they run from the dev shell and in CI.
  doCheck = false;

  postInstall = ''
    wrapProgram $out/bin/nxf --prefix PATH : ${provision}/bin --suffix PATH : ${
      lib.makeBinPath [
        coreutils
        git
        gnutar
        nh
        nix
        openssh
        systemd
      ]
    }
  '';

  meta = {
    inherit (manifest) description;
    homepage = manifest.repository;
    license = with lib.licenses; [
      mit
      asl20
    ];
    mainProgram = "nxf";
    platforms = lib.platforms.linux;
  };
}
