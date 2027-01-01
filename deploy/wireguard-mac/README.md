# Add native WireGuard to one paired H2 gateway

Use this procedure for one local H2 node. Fastway runs WireGuard in userspace behind its existing proxy and TUN. The device uses the selected physical uplink and its own WireGuard keys. Keep the original H2 pairing in place.

For a Mac TUN comparison, keep the WireGuard peer, MTU and destination rule fixed. Check that the selected path actually reaches the peer. The [packet benchmark](../../docs/benchmarks.md#packet-worker-comparison-for-android-023) covers the local worker alone. Android subscription rules do not configure this Mac profile.

| Profile | UDP 51821 | Next step |
| --- | --- | --- |
| One H2 node with optional native WireGuard | Restrict the public endpoint to intended clients | [Pair the Mac](#pair-the-mac) |
| Dedicated `fwp-wg` | Keep the backend closed to public traffic | [Dedicated gateway](../privacy.en.md) · [中文说明](../privacy.md) |
| Multiple gateways in an adaptive group | No WireGuard pairing in this group | [Configure separate paths](../../docs/guide.md#route-gateways-and-subscriptions-separately) |

Do not reuse TLS credentials as WireGuard keys. A subscription cannot supply this pairing. Before changing the server, confirm which of the three profiles you use.

## Choose the device

The procedure below is for the Mac's userspace WireGuard peer. For an Android phone, [export a new CSR](../../Android/README.md#private-gateway) and use the paired TLS listener. Keep the Mac's WireGuard private key on the Mac. The APK does not accept a WireGuard configuration or use this endpoint for app UDP.

## Verify the selected destination

Use a test address outside your [company VPN list](../../docs/guide.md#company-vpn). A protected destination stays on the company path or is blocked. Switching between H2 and native WireGuard cannot make that destination eligible for this gateway.

Check a new connection after switching transports. Confirm the actual peer and reply before comparing byte counts. Aggregate totals can include concurrent company VPN traffic.

## Check whether a transfer ended

A TCP application can finish sending and still receive its reply through Mac TUN. The [half-close timer](../../docs/guide.md#when-a-tcp-transfer-ends) tracks one TCP flow. It does not measure WireGuard peer activity. For a stopped download, try a fresh request through the selected path and verify the receiver before changing keys or ports.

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

For per-connection routing, choose [**按流量分流**](../../docs/guide.md#route-by-traffic) in **服务器**. Keep the same H2 and WireGuard pairing. The gateway needs no changes.

## Limits and removal

WireGuard sends proxied DNS queries through the tunnel to 1.1.1.1 on port 53. That resolver sees the queried names. Connections to private addresses, the gateway itself and mixed public/private DNS answers are refused on the WireGuard path. Direct traffic uses the local network. Client UDP restrictions still apply. There is no automatic direct retry on failure. Compare traffic and its opt-out are documented in the [guide](../../docs/guide.md#compare-private-transports).

Return to **默认 H2**, remove the port option and reconnect to disable the peer. To revoke the Mac on the server and delete this service's server key, run `bash /etc/fastway-wg-mac/install.sh uninstall` as root. Remove any separately added upstream firewall allowance. Existing Pi and H2 credentials are independent.
