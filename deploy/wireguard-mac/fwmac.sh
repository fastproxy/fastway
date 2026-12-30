#!/bin/bash
set -euo pipefail
export PATH=/usr/sbin:/usr/bin:/sbin:/bin
cd /etc/fastway-wg-mac
state=/run/fwmac
peer=10.207.72.2/32
ipt() { iptables -w 5 "$@"; }

hook() {
    local table=$1 chain=$2
    local cmd=(iptables -w 5)
    if [[ $table == filter6 ]]; then
        cmd=(ip6tables -w 5)
        table=filter
    fi
    shift 2
    local rule=(-m comment --comment fastway-fwmac "$@")
    if [[ $action == up ]]; then
        "${cmd[@]}" -t "$table" -I "$chain" 1 "${rule[@]}"
    elif "${cmd[@]}" -t "$table" -C "$chain" "${rule[@]}"; then
        "${cmd[@]}" -t "$table" -D "$chain" "${rule[@]}"
    else
        # A partial start may not have reached this rule.
        [[ $? == 1 ]] || exit 1
    fi
}

hooks() {
    hook filter INPUT -i fwmac -j DROP
    hook filter FORWARD -i fwmac -j FWMAC
    hook filter FORWARD -o fwmac -j FWMAC
    hook nat POSTROUTING -s "$peer" -o eth0 -j MASQUERADE
}

# Only remove resources this service acquired. Keep failed cleanup markers for retry.
action=${1:?}
owner=
if [[ $action == down ]]; then
    if [[ -f $state/ifindex ]]; then
        if [[ -e /sys/class/net/fwmac ]]; then
            [[ $(<"$state/ifindex") == "$(</sys/class/net/fwmac/ifindex)" ]] || exit 1
            ip link del dev fwmac
        fi
        unlink "$state/ifindex"
    fi
    if [[ -f $state/chain ]]; then
        hooks
        ipt -F FWMAC
        ipt -X FWMAC
        unlink "$state/chain"
    fi
    if [[ -f $state/private ]]; then
        source ./privacy.sh
        protect_backend
        unlink "$state/private"
    fi
    exit 0
fi

[[ ! -e $state/ifindex && ! -e $state/chain && ! -e $state/private ]] || exit 1
if [[ $action == up-private ]]; then
    source ./privacy.sh
    read_privacy_policy "$(<resolver)" "$(<udp-ports)"
    owner=$(id -u fastway-private-wg)
    [[ $owner != 0 ]] || exit 1
    ipv6=$(ip6tables -w 5 -S)
    [[ $ipv6 != *fastway-fwmac* ]] || exit 1
    action=up
else
    [[ $action == up && ! -e privacy.sh && ! -e resolver && ! -e udp-ports ]] || exit 1
fi
[[ $(sysctl -n net.ipv4.ip_forward) == 1 ]] || { echo "IPv4 forwarding unavailable" >&2; exit 1; }
ip link show dev eth0 >/dev/null
used=$(ss -Huan 'sport = :51821')
routes=$(ip -4 route show table all root 10.207.72.0/30)
routes+=$(ip -4 route show table all match 10.207.72.0/30 | awk '$1 != "default"')
filter=$(ipt -S)
nat=$(ipt -t nat -S)
[[ -z $used && -z $routes && $filter$nat != *fastway-fwmac* ]] || {
    echo "Port, tunnel prefix or firewall hooks already in use" >&2
    exit 1
}

if [[ -n $owner ]]; then
    printf '%s\n' "$owner" > "$state/private"
    protect_backend
fi
ip link add dev fwmac type wireguard
cat /sys/class/net/fwmac/ifindex > "$state/ifindex"
wg set fwmac private-key server.key listen-port 51821 peer "$(<mac.pub)" allowed-ips "$peer"
ipt -N FWMAC
touch "$state/chain"
ipt -A FWMAC -i eth0 -o fwmac -d "$peer" -m conntrack --ctstate ESTABLISHED,RELATED --ctdir REPLY -j ACCEPT
# Match the public IPv4 restrictions in Server/src/target.rs.
for cidr in 0.0.0.0/8 10.0.0.0/8 100.64.0.0/10 127.0.0.0/8 168.63.129.16/32 169.254.0.0/16 \
    172.16.0.0/12 192.0.0.0/24 192.0.2.0/24 192.31.196.0/24 192.52.193.0/24 192.88.99.0/24 \
    192.168.0.0/16 192.175.48.0/24 198.18.0.0/15 \
    198.51.100.0/24 203.0.113.0/24 224.0.0.0/3; do
    ipt -A FWMAC -d "$cidr" -j DROP
done
if [[ -n $owner ]]; then
    allow_private_traffic
else
    for proto in tcp udp; do
        ipt -A FWMAC -i fwmac -o eth0 -s "$peer" -p "$proto" --dport 1:65535 -m addrtype --dst-type UNICAST \
            -m conntrack --ctstate NEW,ESTABLISHED --ctdir ORIGINAL -j ACCEPT
    done
fi
ipt -A FWMAC -j DROP
hooks
ip addr add 10.207.72.1/30 dev fwmac
ip link set dev fwmac mtu 1360 up
