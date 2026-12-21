{
  pkgs,
  nxf,
  provision,
}:
pkgs.runCommand "nxf-provision-test"
  {
    nativeBuildInputs = [
      nxf
      pkgs.openssl
    ];
  }
  ''
    mkdir -p machine/etc
    ${provision}/bin/nxf-provision example.test machine operator
    test ! -e machine/etc/nxf/pki/ca-key.pem
    openssl verify -CAfile operator/ca.pem -purpose sslserver -verify_hostname example.test machine/etc/nxf/pki/server.pem
    openssl verify -CAfile machine/etc/nxf/pki/ca.pem -purpose sslclient operator/admin.pem
    if ${provision}/bin/nxf-provision example.test machine another; then exit 1; fi
    export HOME="$PWD/home"
    nxf provision pc --server-dir "pc pki"
    op="$HOME/.local/share/nxf/operators/pc"
    test "$(stat -c %a "$op")" = 700
    test "$(stat -c %a "pc pki/server-key.pem")" = 600
    test "$(ls -A "pc pki" | wc -l)" = 3
    openssl verify -CAfile "$op/ca.pem" -purpose sslserver -verify_hostname localhost "pc pki/server.pem"
    openssl verify -CAfile "pc pki/ca.pem" -purpose sslclient "$op/admin.pem"
    openssl x509 -in "$op/admin.pem" -noout -subject -nameopt RFC2253 | grep 'OU=admin'
    nxf config add pc --endpoint https://localhost:7443
    sha256sum "$op"/* "pc pki"/* > checksums
    if nxf provision pc --server-dir other; then exit 1; fi
    if nxf provision other --server-dir "pc pki"; then exit 1; fi
    if nxf provision ../bad --server-dir bad; then exit 1; fi
    if nxf provision bad --dns-name bad..dns --server-dir bad; then exit 1; fi
    if nxf provision inside --server-dir "$HOME/.local/share/nxf/operators/inside/server"; then exit 1; fi
    test ! -e other && test ! -e bad
    sha256sum -c checksums
    nxf provision remote --dns-name pc.example.org --server-dir remote
    openssl verify -CAfile remote/ca.pem -verify_hostname pc.example.org remote/server.pem
    touch "$out"
  ''
