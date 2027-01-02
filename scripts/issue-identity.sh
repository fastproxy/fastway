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
alternate=
if [[ ${1:-} == --alternate-ip ]]; then
    alternate=${2:?missing alternate IP}
    shift 2
fi
[[ $# == 3 ]] || die "Usage: issue-identity.sh [--privacy] [--alternate-ip IP] SERVER_IP SERVER_CSR NEW_OUTPUT_DIR"
ip=$1
csr=$2
out=$3
openssl=${OPENSSL:-openssl}
[[ $("$openssl" version) == "OpenSSL 3."* ]] || die "Set OPENSSL to an OpenSSL 3 executable."
if [[ -z $alternate && $ip != *:* ]]; then
    [[ $ip =~ ^[0-9]{1,3}(\.[0-9]{1,3}){3}$ ]] || die "Expected a numeric IPv4 address."
    for octet in ${ip//./ }; do
        [[ $octet != 0?* && $octet -le 255 ]] || die "Invalid IPv4 address."
    done
    san="IP:$ip"
else
    command -v python3 >/dev/null || die "Install Python 3 to validate IPv6 addresses."
    san=$(python3 -I - "$ip" "$alternate" <<'PY'
import ipaddress
import sys

try:
    addresses = [ipaddress.ip_address(sys.argv[1])]
    if sys.argv[2]:
        addresses.append(ipaddress.ip_address(sys.argv[2]))
except ValueError:
    sys.exit("Expected a numeric gateway IP address.")
if len({ip.version for ip in addresses}) != len(addresses):
    sys.exit("Use one IPv4 and one IPv6 address.")
for ip in addresses:
    if (ip.is_unspecified or ip.is_multicast or str(ip) == "255.255.255.255"
            or ip.version == 6 and (ip.ipv4_mapped or ip.is_link_local or "%" in str(ip))):
        sys.exit("Expected a native unicast address without a scope.")
print(",".join(f"IP:{ip}" for ip in addresses))
PY
    )
fi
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
        if [[ $role == server ]]; then echo "subjectAltName=$san"; fi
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
if [[ -n $alternate ]]; then
    "$openssl" verify -trusted "$out/client/server-ca.crt" -purpose sslserver -verify_ip "$alternate" "$out/server/server.crt"
fi
"$openssl" verify -trusted "$out/server/client-ca.crt" -purpose sslclient "$out/client/client.crt"
if (( privacy )); then
    install -m 600 "$out/client/client.crt" "$out/server/privacy-client.crt"
fi
rm -- "$out/server.csr" "$out/client.csr" "$out/leaf.ext"
trap - EXIT
