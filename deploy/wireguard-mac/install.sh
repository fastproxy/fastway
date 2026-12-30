#!/bin/bash
set -euo pipefail
export PATH=/usr/sbin:/usr/bin:/sbin:/bin LC_ALL=C
umask 077
[[ $EUID == 0 ]] || exit 1
private=0
if [[ ${1:-} == --privacy-only ]]; then
    [[ $# == 4 ]] || exit 1
    private=1
    shift
else
    [[ $# == 1 ]] || exit 1
fi
exec 9>/run/fastway-fwmac.lock
flock -n 9
dir=/etc/fastway-wg-mac
unit=/etc/systemd/system/fwmac.service
wants=/etc/systemd/system/multi-user.target.wants/fwmac.service

remove() {
    if [[ $unit -ef $dir/fwmac.service ]]; then
        if [[ $(systemctl show fwmac.service -p LoadState --value) != not-found ]]; then
            systemctl stop fwmac.service
        fi
        "$dir/fwmac.sh" down
        if [[ -L $wants && $wants -ef $unit ]]; then unlink "$wants"; fi
        unlink "$unit"
        systemctl daemon-reload
    fi
    rm -f "$dir"/{fwmac.sh,fwmac.service,install.sh,mac.pub,server.key,privacy.sh,resolver,udp-ports}
    rmdir "$dir"
}

if [[ $1 == uninstall && $private == 0 ]]; then
    [[ ! -L $dir && $unit -ef $dir/fwmac.service && $0 -ef $dir/install.sh ]] || exit 1
    remove
    exit 0
fi

# Canonical 32-byte base64, no empty or shared peer identity.
[[ $1 =~ ^[A-Za-z0-9+/]{42}[AEIMQUYcgkosw048]=$ && $1 != AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= ]] || exit 1
standalone=0
if (( private )) && [[ $(systemctl show fwpi.service -p LoadState --value) == not-found ]]; then
    standalone=1
else
    systemctl is-active --quiet fwpi.service
    systemctl is-enabled --quiet fwpi.service
    peers=$(wg show fwpi peers)
    pi_public=$(wg show fwpi public-key)
    [[ $'\n'$peers$'\n' != *$'\n'"$1"$'\n'* && $1 != "$pi_public" ]] || exit 1
fi
[[ ! -e /run/fwmac/ifindex && ! -e /run/fwmac/chain && ! -e /run/fwmac/private ]] || exit 1
[[ ! -e $unit && ! -L $unit && ! -e $wants && ! -L $wants ]] || exit 1
[[ $(systemctl show fwmac.service -p LoadState --value) == not-found ]] || exit 1
cd "$(dirname "$(readlink -f "$0")")"
bash -n fwmac.sh
if (( private )); then
    source ./privacy.sh
    read_privacy_policy "$2" "$3"
    id -u fastway-private-wg >/dev/null
fi
mkdir -m700 "$dir"
trap 'remove' EXIT
install -m700 fwmac.sh install.sh "$dir"
if (( private )); then
    install -m600 privacy.sh "$dir"
    printf '%s\n' "$2" > "$dir/resolver"
    printf '%s\n' "$3" > "$dir/udp-ports"
    sed 's|fwmac.sh up$|fwmac.sh up-private|' fwmac.service > "$dir/fwmac.service"
    if (( standalone )); then
        sed -i '/^Requisite=fwpi.service$/d; /^# fwpi /d' "$dir/fwmac.service"
    fi
    grep -Fxq 'ExecStart=/etc/fastway-wg-mac/fwmac.sh up-private' "$dir/fwmac.service"
    chmod 644 "$dir/fwmac.service"
else
    install -m644 fwmac.service "$dir"
fi
printf '%s\n' "$1" > "$dir/mac.pub"
wg genkey > "$dir/server.key"
public=$(wg pubkey < "$dir/server.key")

# Hard link prevents replacing an existing unit and proves ownership on rollback.
ln -T "$dir/fwmac.service" "$unit"
systemctl daemon-reload
systemctl start fwmac.service
systemctl is-active --quiet fwmac.service
[[ $(wg show fwmac public-key) == "$public" && $(wg show fwmac peers) == "$1" ]] || exit 1
[[ $(wg show fwmac listen-port) == 51821 ]] || exit 1
systemctl enable --quiet fwmac.service
systemctl is-enabled --quiet fwmac.service
trap - EXIT
printf '%s\n' "$public"
