{ pkgs, package }:
pkgs.runCommand "nxf-provision-test"
  {
    nativeBuildInputs = [
      package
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
  ''
