# Mac WireGuard peer for a paired Fastway gateway

Fastway 0.3.2 can run one userspace WireGuard device behind the existing local listener and TUN. It uses the physical egress selected by Fastway. No second system tunnel or WireGuard app is needed. The existing H2 identity, preconnection policy and default mode stay in place. This option is for an operator-managed local profile with exactly one paired H2 node. Subscription imports cannot create the pairing.

For the new `fwp-wg` mode, follow the [privacy gateway instructions](../privacy.en.md) or [中文说明](../privacy.md). Keep UDP 51821 closed to external traffic. The remaining instructions on this page configure the original H2 profile with a separate native WireGuard endpoint.

## Deployment assumptions

The scripts target a Debian host with systemd, WireGuard tools, iproute2, iptables and an IPv4 uplink named `eth0`. The existing, enabled `fwpi.service` owns IPv4 forwarding and a final FORWARD drop. This installer requires that service to be running. It never restarts it or toggles forwarding. A stop or restart of the Pi gateway also stops or restarts the Mac service to preserve firewall ordering. If your host uses a different firewall or has no such service, review and adapt the unit and hooks before installation.

Reserve UDP 51821 and 10.207.72.0/30. Permit the UDP port in the upstream firewall only for the intended networks where practical. The `fwmac` interface accepts one peer at 10.207.72.2/32. The service drops traffic to the gateway itself, special-use ranges and other internal networks. Only TCP and UDP to public IPv4 destinations leave via eth0. The FORWARD hooks match only fwmac. The NAT rule matches the reserved Mac source and uplink.

## Pair the Mac

1. On the Mac, set `ID` to the absolute path of the existing protected directory `$HOME/.fastway/identities/<IPv4>-<H2 port>`. From the project root run the command below. It creates a mode 0600 private key and prints only the Mac public key. Use `public` in place of `generate` to print the same public key again.

   ```sh
   swift scripts/wireguard-identity.swift generate "$ID"
   ```

2. Transfer this folder to a private staging directory on the authenticated server. As root, set `MAC_PUBLIC` to the Mac public key and run the installer in that directory. It generates a separate server key on the host, enables `fwmac.service` and prints the server public key. Check that the interface and port are correct with `wg show fwmac listen-port`. Avoid diagnostic dumps that include private keys.

   ```sh
   bash install.sh "$MAC_PUBLIC"
   wg show fwmac public-key
   ```

3. Verify the server public key via the trusted management connection. On the Mac, set `SERVER_PUBLIC` to that value and run the command below. The script writes only the tunnel address and pinned server key to `wireguard.json`. The scripts refuse to replace existing identity files. Never send `wireguard.key` off the Mac.

   ```sh
   swift scripts/wireguard-identity.swift pin "$ID" "$SERVER_PUBLIC"
   ```

4. Add `x-fastway-wireguard-port: 51821` at the top level of the local H2 profile. Keep `network: h2`. Keep rules in the original order. To route LAN and Chinese sites locally in a release app, add appropriate rules before the final MATCH. The following examples use the bundled lists. IP-only rules use `no-resolve` to avoid local DNS queries for unrelated domains. Country lists can miss sites and may include international services that use shared infrastructure.

   ```yaml
   - IP-CIDR,10.0.0.0/8,DIRECT,no-resolve
   - IP-CIDR,172.16.0.0/12,DIRECT,no-resolve
   - IP-CIDR,192.168.0.0/16,DIRECT,no-resolve
   - IP-CIDR,169.254.0.0/16,DIRECT,no-resolve
   - IP-CIDR6,fc00::/7,DIRECT,no-resolve
   - IP-CIDR6,fe80::/10,DIRECT,no-resolve
   - DOMAIN-SUFFIX,local,DIRECT
   - DOMAIN-SUFFIX,lan,DIRECT
   - DOMAIN-SUFFIX,home.arpa,DIRECT
   - GEOSITE,cn,DIRECT
   - GEOIP,CN,DIRECT,no-resolve
   ```

5. Import the local profile and connect. Missing or unsafe key files keep the WireGuard option hidden. Open **服务器** (⌘6), use **对比 H2 与 WireGuard** and check **最近协商** after a real request. On the server check `wg show fwmac latest-handshakes` and `wg show fwmac transfer`. The default remains H2. Manual and automatic modes apply to new TCP connections. A switch away from WireGuard ends its UDP associations.

For per-connection routing in Fastway 0.3.5, choose [**按流量分流**](../../docs/guide.md#route-by-traffic) in **服务器**. Keep the same H2 and WireGuard pairing. The gateway needs no changes.

## Limits and removal

WireGuard sends proxied DNS queries through the tunnel to 1.1.1.1 on port 53. That resolver sees the queried names. Connections to private addresses, the gateway itself and mixed public/private DNS answers are refused on the WireGuard path. Direct traffic uses the local network. Client UDP restrictions still apply. There is no automatic direct retry on failure. Compare traffic and its opt-out are documented in the [guide](../../docs/guide.md#compare-private-transports).

Return to **默认 H2**, remove the port option and reconnect to disable the peer. To revoke the Mac on the server and delete this service's server key, run `bash /etc/fastway-wg-mac/install.sh uninstall` as root. Remove any separately added upstream firewall allowance. Existing Pi and H2 credentials are independent.
