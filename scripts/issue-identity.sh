#!/usr/bin/env bash
set +x
set -euo pipefail
umask 077

die() { printf 'Fastway: %s\n' "$*" >&2; exit 1; }
privacy=0
if [[ ${1:-} == --privacy ]]; then
    privacy=1
    shift
fi
[[ $# == 3 ]] || die "Usage: issue-identity.sh [--privacy] SERVER_IPV4 SERVER_CSR NEW_OUTPUT_DIR"
ip=$1
csr=$2
out=$3
openssl=${OPENSSL:-openssl}
[[ $("$openssl" version) == "OpenSSL 3."* ]] || die "Set OPENSSL to an OpenSSL 3 executable."
[[ $ip =~ ^[0-9]{1,3}(\.[0-9]{1,3}){3}$ ]] || die "Expected a numeric IPv4 address."
for octet in ${ip//./ }; do
    [[ $octet != 0?* && $octet -le 255 ]] || die "Invalid IPv4 address."
done
[[ -f $csr && -r $csr ]] || die "Expected a readable server CSR."
mkdir -m 700 -- "$out"
trap 'rm -rf -- "$out"' EXIT
trap 'exit 1' HUP INT TERM
mkdir -- "$out/client" "$out/server"

"$openssl" req -in "$csr" -verify -out "$out/server.csr"
"$openssl" req -in "$out/server.csr" -pubkey -noout |
    "$openssl" pkey -pubin -text -noout |
    grep -Fx 'ASN1 OID: prime256v1' >/dev/null || die "Expected a P-256 server key."

generate_key() {
    "$openssl" genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256
}

issue() {
    local role=$1 trust=$2 ca_key
    local ca="$out/$trust/$role-ca.crt" leaf="$out/$role/$role.crt"
    ca_key=$(generate_key)
    printf '%s\n' "$ca_key" | "$openssl" req -new -x509 -key /dev/stdin -sha256 -days 366 \
        -subj "/CN=Fastway $role CA" -out "$ca" \
        -addext 'basicConstraints=critical,CA:TRUE,pathlen:0' \
        -addext 'keyUsage=critical,keyCertSign'

    {
        echo 'basicConstraints=critical,CA:FALSE'
        echo 'keyUsage=critical,digitalSignature'
        echo "extendedKeyUsage=${role}Auth"
        if [[ $role == server ]]; then echo "subjectAltName=IP:$ip"; fi
    } > "$out/leaf.ext"
    printf '%s\n' "$ca_key" | "$openssl" x509 -req -in "$out/$role.csr" \
        -CA "$ca" -CAkey /dev/stdin -set_serial 1 -sha256 -days 365 \
        -subj "/CN=fastway-$role" -extfile "$out/leaf.ext" -out "$leaf"
}

issue server client
generate_key > "$out/client/client.key"
"$openssl" req -new -key "$out/client/client.key" -subj /CN=fastway-client -out "$out/client.csr"
issue client server
"$openssl" verify -trusted "$out/client/server-ca.crt" -purpose sslserver -verify_ip "$ip" "$out/server/server.crt"
"$openssl" verify -trusted "$out/server/client-ca.crt" -purpose sslclient "$out/client/client.crt"
if (( privacy )); then
    install -m 600 "$out/client/client.crt" "$out/server/privacy-client.crt"
fi
rm -- "$out/server.csr" "$out/client.csr" "$out/leaf.ext"
trap - EXIT
