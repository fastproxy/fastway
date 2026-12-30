#!/bin/bash

read_privacy_policy() {
    resolver_mode=
    [[ $# == 2 ]] || return 1
    local resolver=$1 ports=$2 octet range first last count=0 mode=classic
    if [[ $resolver == dot:* ]]; then
        resolver=${resolver#dot:}
        mode=dot
    fi
    [[ $resolver =~ ^[0-9]{1,3}(\.[0-9]{1,3}){3}$ ]] || return 1
    for octet in ${resolver//./ }; do
        [[ $octet != 0?* && $octet -le 255 ]] || return 1
    done
    # Reject resolvers the backend's destination filter would always drop.
    case "$resolver" in
        0.*|10.*|100.6[4-9].*|100.[7-9][0-9].*|100.1[01][0-9].*|100.12[0-7].*|127.*) return 1 ;;
        168.63.129.16|169.254.*|172.1[6-9].*|172.2[0-9].*|172.3[01].*) return 1 ;;
        192.0.0.*|192.0.2.*|192.31.196.*|192.52.193.*|192.88.99.*|192.168.*|192.175.48.*) return 1 ;;
        198.1[89].*|198.51.100.*|203.0.113.*|22[4-9].*|2[3-5][0-9].*) return 1 ;;
    esac
    [[ $ports =~ ^[1-9][0-9]{0,4}(-[1-9][0-9]{0,4})?(,[1-9][0-9]{0,4}(-[1-9][0-9]{0,4})?)*$ ]] || return 1
    IFS=, read -ra udp_ranges <<< "$ports"
    (( ${#udp_ranges[@]} <= 64 )) || return 1
    for range in "${udp_ranges[@]}"; do
        first=${range%-*}
        last=${range#*-}
        (( last >= first && last <= 65535 )) || return 1
        (( first >= 1024 || (first == last && (first == 80 || first == 443)) )) || return 1
        (( count += last - first + 1, count <= 4096 )) || return 1
    done
    resolver_ip=$resolver
    resolver_mode=$mode
}

protect_backend() {
    local owner
    owner=$(<"$state/private")
    [[ $owner =~ ^[1-9][0-9]*$ ]] || exit 1
    hook filter INPUT ! -i lo -p udp --dport 51821 -j DROP
    hook filter OUTPUT -o lo -p udp --dport 51821 -m owner ! --uid-owner "$owner" -j DROP
    hook filter OUTPUT ! -o lo -p udp --sport 51821 -j DROP
    hook filter6 INPUT -p udp --dport 51821 -j DROP
    hook filter6 OUTPUT -p udp --sport 51821 -j DROP
}

allow_private_traffic() {
    local proto range
    local accept=(-m addrtype --dst-type UNICAST -m conntrack --ctstate NEW,ESTABLISHED --ctdir ORIGINAL -j ACCEPT)
    local from_mac=(-i fwmac -o eth0 -s "$peer")
    case "$resolver_mode" in
        classic)
            for proto in tcp udp; do
                ipt -A FWMAC "${from_mac[@]}" -p "$proto" -d "$resolver_ip" --dport 53 "${accept[@]}"
            done
            ipt -A FWMAC "${from_mac[@]}" -p tcp --dport 53 -j DROP
            ;;
        dot)
            for proto in tcp udp; do
                ipt -A FWMAC "${from_mac[@]}" -p "$proto" --dport 53 -j DROP
            done
            ipt -A FWMAC "${from_mac[@]}" -p tcp -d "$resolver_ip" --dport 853 "${accept[@]}"
            ipt -A FWMAC "${from_mac[@]}" -p tcp --dport 853 -j DROP
            ;;
        *) return 1 ;;
    esac
    ipt -A FWMAC "${from_mac[@]}" -p tcp --dport 1:65535 "${accept[@]}"
    for range in "${udp_ranges[@]}"; do
        ipt -A FWMAC "${from_mac[@]}" -p udp --dport "${range/-/:}" "${accept[@]}"
    done
}
