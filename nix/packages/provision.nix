{ pkgs }:
pkgs.writeShellApplication {
  name = "nxf-provision";
  runtimeInputs = [
    pkgs.openssl
    pkgs.coreutils
  ];
  text = ''
    umask 077
    fail() { echo "$1" >&2; exit 1; }
    if [[ $# != 3 ]]; then
      fail "Usage: nxf-provision DNS-NAME MOUNTED-ROOT NEW-OPERATOR-DIRECTORY"
    fi
    host=$1
    [[ $host =~ ^[a-zA-Z0-9][a-zA-Z0-9.-]*$ ]] || fail "Expected a DNS name"
    root=$(realpath -e -- "$2")
    operator=$(realpath -m -- "$3")
    [[ $root != / && -d $root/etc ]] || fail "Expected a mounted installation"
    [[ $operator != "$root" && $operator != "$root/"* ]] || fail "Keep operator keys outside the installation"
    target=$root/etc/nxf/pki
    [[ $(realpath -m -- "$target") == "$target" && ! -e $target ]] || fail "Unsafe or existing PKI directory"
    mkdir -- "$operator"
    mkdir -p -- "$root/etc/nxf"
    stage=$(mktemp -d "$root/etc/nxf/provision.XXXXXXXX")
    trap 'rm -rf -- "$stage"' EXIT
    openssl req -x509 -newkey ed25519 -noenc -days 3650 -subj "/CN=nxf $host" \
      -addext basicConstraints=critical,CA:TRUE -addext keyUsage=critical,keyCertSign,cRLSign \
      -keyout "$operator/ca-key.pem" -out "$operator/ca.pem"
    cp "$operator/ca.pem" "$stage/ca.pem"
    issue() {
      local base=$1 subject=$2 usage=$3
      shift 3
      openssl req -x509 -newkey ed25519 -noenc -days 365 -subj "$subject" \
        -CA "$operator/ca.pem" -CAkey "$operator/ca-key.pem" \
        -addext basicConstraints=critical,CA:FALSE -addext "extendedKeyUsage=$usage" \
        -keyout "$base-key.pem" -out "$base.pem" "$@"
    }
    issue "$stage/server" "/CN=$host" serverAuth -addext "subjectAltName=DNS:$host"
    issue "$operator/admin" "/CN=initial-admin/OU=admin" clientAuth
    mv -T -- "$stage" "$target"
    trap - EXIT
  '';
}
