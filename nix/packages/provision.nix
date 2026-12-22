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
    root=
    if [[ $# == 4 && $1 == --server-dir ]]; then
      shift
      target=$(realpath -ms -- "$2")
    elif [[ $# == 3 ]]; then
      root=$(realpath -e -- "$2")
      [[ $root != / && -d $root/etc ]] || fail "Expected a mounted installation"
      target=$root/etc/nxf/pki
    else
      fail "Usage: nxf-provision DNS-NAME MOUNTED-ROOT NEW-OPERATOR-DIRECTORY"
    fi
    host=$1
    [[ $host =~ ^[a-zA-Z0-9.-]{1,253}$ && $host != *. && ! $host =~ ^[0-9.]+$ ]] || fail "Expected a DNS name"
    IFS=. read -ra labels <<< "$host"
    for label in "''${labels[@]}"; do
      [[ $label =~ ^[a-zA-Z0-9]([a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?$ ]] || fail "Expected a DNS name"
    done
    operator=$(realpath -ms -- "$3")
    for dir in "$operator" "$target"; do
      [[ $(realpath -m -- "$dir") == "$dir" && ! -e $dir && ! -L $dir ]] || fail "Unsafe or existing directory: $dir"
    done
    boundary=''${root:-$target}
    [[ $operator != "$boundary" && $operator != "$boundary/"* && $target != "$operator/"* ]] || fail "Keep operator keys separate from the server"
    mkdir -p -- "$(dirname -- "$operator")" "$(dirname -- "$target")"
    mkdir -- "$operator"
    stage=
    cleanup() {
      rm -f -- "$operator"/{ca,admin}{,-key}.pem
      rmdir -- "$operator"
      if [[ -n $stage ]]; then rm -rf -- "$stage"; fi
    }
    trap cleanup EXIT
    stage=$(mktemp -d -- "$(dirname -- "$target")/.nxf-XXXXXXXX")
    openssl req -x509 -newkey ed25519 -noenc -days 3650 -subj "/CN=nxf ''${host:0:60}" \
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
    issue "$stage/server" "/CN=''${host:0:64}" serverAuth -addext "subjectAltName=DNS:$host"
    issue "$operator/admin" "/CN=initial-admin/OU=admin" clientAuth
    mv -Tn -- "$stage" "$target"
    [[ ! -d $stage ]] || fail "Server directory already exists"
    trap - EXIT
  '';
}
