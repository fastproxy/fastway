#!/bin/bash
# Run as root on the gateway. The sole argument is the Mac public key or uninstall.
set -euo pipefail
export PATH=/usr/sbin:/usr/bin:/sbin:/bin LC_ALL=C
umask 077
[[ $EUID == 0 && $# == 1 ]] || exit 1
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
    rm -f "$dir"/{fwmac.sh,fwmac.service,install.sh,mac.pub,server.key}
    rmdir "$dir"
}

if [[ $1 == uninstall ]]; then
    [[ ! -L $dir && $unit -ef $dir/fwmac.service && $0 -ef $dir/install.sh ]] || exit 1
    remove
    exit 0
fi

# Canonical 32-byte base64, no empty or shared peer identity.
[[ $1 =~ ^[A-Za-z0-9+/]{42}[AEIMQUYcgkosw048]=$ && $1 != AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= ]] || exit 1
systemctl is-active --quiet fwpi.service
systemctl is-enabled --quiet fwpi.service
peers=$(wg show fwpi peers)
pi_public=$(wg show fwpi public-key)
[[ $'\n'$peers$'\n' != *$'\n'"$1"$'\n'* && $1 != "$pi_public" ]] || exit 1
[[ ! -e /run/fwmac/ifindex && ! -e /run/fwmac/chain ]] || exit 1
[[ ! -e $unit && ! -L $unit && ! -e $wants && ! -L $wants ]] || exit 1
[[ $(systemctl show fwmac.service -p LoadState --value) == not-found ]] || exit 1
cd "$(dirname "$(readlink -f "$0")")"
bash -n fwmac.sh
mkdir -m700 "$dir"
trap 'remove' EXIT
install -m700 fwmac.sh install.sh "$dir"
install -m644 fwmac.service "$dir"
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
