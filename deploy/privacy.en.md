# Pair a Fastway privacy gateway

[简体中文](privacy.md) · [Client guide](../docs/guide.md) · [Measurements](../docs/benchmarks.md#paired-privacy-modes)

This guide uses dedicated listeners. For two IPs on a single standard gateway, follow [dual-stack setup](private-proxy.en.md#dual-stack). On Android use the [phone pairing procedure](private-proxy.en.md#pair-an-android-phone). A second entry address does not enable application UDP on the phone.

Choose one mode for one paired device. Build the client and server from the same revision. Generate fresh keys and issuers for each additional listener. For several gateways in an adaptive group, use [paired H2 paths](private-proxy.en.md#combine-paired-gateways) instead.

**Before opening ports**, distinguish the public listener from the WireGuard backend. Keep backend UDP 51821 private. These profiles have no automatic fallback to a subscription or to direct access. Explicit direct rules still apply. Check them before connecting.

## Choose the client before issuing a certificate

Use these dedicated profiles with the desktop core. For the Android APK, follow [phone pairing](private-proxy.en.md#pair-an-android-phone). The phone imports a device certificate and server CA for its paired gateway. It cannot use a desktop WireGuard identity or load this dedicated profile through subscription import.

## Which service owns the connection?

A paired Fastway listener uses its own device identity. For an employer-managed AnyConnect endpoint, follow [Company VPN](../docs/guide.md#company-vpn). Keep the organization's CA and client identity on the client. Do not copy them to this server or use the private listener as a fallback for protected targets.

| Profile setting | Public listener in this example | App traffic |
| --- | --- | --- |
| `fwp-wg` | TCP and UDP 16443 | Mutual TLS 1.3 and a UDP return path check precede native WireGuard. The Linux backend checks addresses and ports after decryption. |
| `fwp-h3` | UDP 16444 | HTTP/3 over mutually authenticated TLS 1.3. TCP uses CONNECT for ports 80 and 443. UDP uses [CONNECT-UDP](https://www.rfc-editor.org/rfc/rfc9298.html) and [HTTP Datagrams](https://www.rfc-editor.org/rfc/rfc9297.html). |

The client still reads the preview names `privacy-wg` and `privacy-h3`. The server also accepts the old flags. New profiles and services use `fwp-wg` and `fwp-h3`. Renaming a mode leaves the device keys, certificate paths and wire format intact.

Test `fwp-wg` first for sustained calls. Fastway takes the low overhead goal from [LWO](https://mullvad.net/en/blog/introducing-lightweight-wireguard-obfuscation) and uses its own header format. The formats are incompatible. WireGuard still provides authentication, encryption, and replay protection. The header layer preserves packet length. Setup, acknowledgments, and protocol maintenance use some extra bytes. Fastway sends no continuous cover traffic. An observer can still see the gateway IP, packet sizes, timing, and traffic volume, and may identify connections. The new format has not had an independent security audit.

On the dedicated WireGuard control port, both sides confirm the version in encrypted messages. The client omits the private protocol name from the public [TLS ClientHello](https://www.rfc-editor.org/rfc/rfc7301.html#section-3.1). The peers verify certificates and versions before checking the UDP return path. Only then can WireGuard traffic flow. HTTP/3 uses standard `h3` negotiation. Both modes use the gateway's own identity.

## 1. Prepare your server

Use Debian with systemd. Build the Linux release binary in `Server` and install it at `/usr/local/bin/fastway-server`. Only administrators should have write access. Back up an existing service first. Give the new listener its own credentials and a free port.

The WireGuard backend needs `wireguard-tools`, `iproute2`, `iptables`, `ip6tables`, and an IPv4 uplink named `eth0`. Use a dedicated gateway with IPv4 forwarding already enabled. The installer leaves global forwarding settings alone. If `fwpi.service` exists, it must be active and enabled. Reserve `10.207.72.0/30`. Keep UDP 51821 closed in the upstream firewall. The installer refuses to replace an existing `fwmac.service`. Skip the steps for opening UDP 51821 in the older guide.

Run these commands in a fresh root shell at the project root on the server. Use `MODE=h3` for HTTP/3. Keep this shell open for later server commands.

```sh
set -eu
umask 077
MODE=wg
USER_NAME=fastway-private-$MODE
DIR=/etc/$USER_NAME
useradd --system --user-group --no-create-home --shell /usr/sbin/nologin "$USER_NAME"
mkdir -m 750 "$DIR"
chgrp "$USER_NAME" "$DIR"
openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 -out "$DIR/server.key"
openssl req -new -key "$DIR/server.key" -subj /CN=fastway-server -out "$DIR/server.csr"
chown "$USER_NAME:$USER_NAME" "$DIR/server.key"
chmod 400 "$DIR/server.key"
```

Copy `$DIR/server.csr` to the Mac through an authenticated management channel. Keep `server.key` on the server.

## 2. Issue certificates on the Mac

Start a separate shell in the project root on the Mac. Set `GATEWAY_IPV4` to the actual public server IPv4 address. Set `SERVER_CSR` to the verified CSR path. Use `MODE=h3` and `PORT=16444` for HTTP/3. This example uses Homebrew OpenSSL 3.

```sh
set -eu
umask 077
MODE=wg
PORT=16443
: "$GATEWAY_IPV4" "$SERVER_CSR"
PAIR="$(mktemp -d)/pair"
export OPENSSL="$(brew --prefix openssl@3)/bin/openssl"
scripts/issue-identity.sh --privacy "$GATEWAY_IPV4" "$SERVER_CSR" "$PAIR"
ID="$HOME/.fastway/identities/$GATEWAY_IPV4-$PORT"
mkdir -p "$HOME/.fastway/identities"
mkdir -m 700 "$ID"
install -m 600 "$PAIR/client/"* "$ID/"
if [ "$MODE" = wg ]; then
    swift scripts/wireguard-identity.swift generate "$ID"
fi
printf '%s\n' "$PAIR/server"
```

Separate private CAs issue certificates valid for 365 days. The client checks the server IP. The gateway verifies both the client chain and the paired leaf. In `wg` mode, the first key printed by the Mac tool is the Mac WireGuard public key. The last line gives the server material directory. Transfer only its three public certificates to the gateway through the management channel. Keep `client.key` and `wireguard.key` on the Mac. Protect the extra copy of the client identity in the issuance directory.

On the server, set `PAIRED_SERVER_DIR` to the directory containing those three certificates. Limit the port list to what your apps require. The list accepts 80, 443, and ports or ranges between 1024 and 65535. It allows at most 64 entries and 4096 ports in total.

```sh
: "$PAIRED_SERVER_DIR"
install -m 440 -g "$USER_NAME" "$PAIRED_SERVER_DIR/"*.crt "$DIR/"
install -m 644 deploy/fastway-private@.service /etc/systemd/system/
UDP_PORTS=443,3478-3481
```

## 3. Configure the chosen transport

### High performance mode

The gateway must see the same public IPv4 address for TCP control and UDP registration. Each session binds to the verified UDP address and port. Registration fails if different uplinks use different egress addresses. Changing networks or NAT mappings may require reconnecting. Neither case enables access to the unprotected backend.

Agree on one `DNS_IPV4` for both ends, the public IPv4 address of a trusted resolver distinct from the gateway. Fastway does not select a provider. Choose a matching pair of settings.

| Method | Gateway `RESOLVER` | Mac command | Who can see the query |
| --- | --- | --- | --- |
| Strict DNS over TLS | `"dot:$DNS_IPV4"` | `pin-dot` | The resolver sees names. The gateway sees the resolver IP, TLS name and application destination IP. |
| Compatible with older profiles | `"$DNS_IPV4"` | `pin-privacy` | DNS uses port 53 in the tunnel, with TCP for truncated replies. The gateway and observers at the exit may see names. |

**On the gateway**, set `MAC_PUBLIC` to the Mac public key. The example selects strict DNS. For the older option use `RESOLVER="$DNS_IPV4"`. The installer restricts the backend port before starting kernel WireGuard. Only the dedicated account can reach the IPv4 backend over loopback. IPv6 traffic to the port is blocked. Keep the firewall rules in place.

```sh
: "$MAC_PUBLIC" "$DNS_IPV4"
RESOLVER="dot:$DNS_IPV4"
bash deploy/wireguard-mac/install.sh --privacy-only "$MAC_PUBLIC" "$RESOLVER" "$UDP_PORTS"
install -d -m 755 /etc/systemd/system/fastway-private@wg.service.d
install -m 644 deploy/wireguard-mac/backend.conf /etc/systemd/system/fastway-private@wg.service.d/
printf '%s\n' 'LISTEN=0.0.0.0:16443' 'OPTIONS=51821' > "$DIR/listener.conf"
```

Check the installer output against `wg show fwmac public-key`. Verify the public key over the management channel. Strict mode blocks client TCP and UDP port 53 and restricts TCP 853 to the selected resolver. The compatible mode allows port 53 only for that resolver. Address checks still apply to other public TCP connections and permitted UDP ports.

**On the Mac**, set `SERVER_PUBLIC` to the verified key. For strict DNS set `DNS_TLS_NAME` to the DNS name on the resolver certificate. The example uses bundled public roots. For private trust, verify the dedicated CA, put its single public PEM certificate at `$ID/dns-ca.crt` with mode 600 and use `private` as the last argument. Keep the CA key offline.

```sh
swift scripts/wireguard-identity.swift pin-dot "$ID" "$SERVER_PUBLIC" "$DNS_IPV4" "$DNS_TLS_NAME" public
```

For the compatible option, run only `swift scripts/wireguard-identity.swift pin-privacy "$ID" "$SERVER_PUBLIC" "$DNS_IPV4"`. The tool refuses to overwrite files. Fastway reads these options only from the local pairing directory. Subscriptions cannot set them.

Strict mode connects through the tunnel to the specified IP, validates the TLS 1.3 certificate and name, and sends no device certificate to the resolver. Unreachable resolvers, certificate failures and mismatched replies fail the request without a retry on port 53 or the system resolver. Each tunnel can keep one idle connection for five seconds. The resolver can correlate queries on that connection. Apps may expose names in their own DNS or TLS traffic.

### HTTP/3 mode

Configure the separate UDP listener on the server. App datagrams use MASQUE directly. The gateway sees CONNECT targets and resolves names with its system resolver. The `pin-dot` setting applies only to `fwp-wg`. To protect DNS leaving the HTTP/3 gateway, configure a strict encrypted system resolver and separately verify that upstream failure cannot trigger plaintext DNS.

```sh
printf '%s\n' 'LISTEN=0.0.0.0:16444' "OPTIONS=--udp-ports $UDP_PORTS" > "$DIR/listener.conf"
```

Without `--udp-ports` the gateway refuses app UDP. It checks every resolved address and rejects the whole answer if any address is restricted. A peer without native datagram support cannot open a UDP association. Packets over the path limit can be lost. There is no stream fallback or WireGuard over MASQUE.

If a CONNECT-UDP request times out or is cancelled before a response arrives, the client stops assigning new requests to that HTTP/3 connection. Existing associations may continue to use it. A new request uses a newly authenticated connection. The client never replays the failed request. A calling app may need to open a new association after a gateway restart.

**Optional protection for gateway DNS.** On a dedicated Debian gateway using `systemd-resolved`, administrators can configure `DNS=resolver_ip#certificate_name`, `DNSOverTLS=yes` and `Domains=~.`, then clear `FallbackDNS=`. Review every global and per-link upstream, confirm that system lookups reach the local stub and preserve existing DNSSEC validation. This affects other processes using that system resolver. Fastway leaves it unchanged. See the [Debian resolver manual](https://manpages.debian.org/trixie/systemd-resolved/resolved.conf.5.en.html) for per-link precedence. Check failure behavior locally. A bad certificate can cause repeated handshakes and long waits.

## 4. Start and connect

Open only the public listener for your selected mode. Run these commands on the server. The last command should print `active`.

```sh
systemctl daemon-reload
systemctl enable --now "fastway-private@$MODE.service"
systemctl is-active "fastway-private@$MODE.service"
```

Save this YAML on the Mac. Replace `GATEWAY_IPV4` with the IP on the certificate. For HTTP/3 change both `network` to `fwp-h3` and `port` to `16444`.

```yaml
mode: rule
proxies:
  - name: Private
    type: fastway-mtls
    network: fwp-wg
    server: GATEWAY_IPV4
    port: 16443
    udp: true
rules:
  - MATCH,Private
```

Import the local file. Connect and check the mode on **节点** and **服务器**. To switch modes, change profiles. Use TUN or a local app with SOCKS5 UDP ASSOCIATE for calls. The system HTTP proxy alone cannot capture arbitrary UDP. Set `udp: false` to disable app datagrams.

These profiles exclude subscription nodes, standby, automatic transport selection, and preconnection. A failed private connection stops without replay on a different route. Explicit `DIRECT` rules, direct mode, and `REJECT` still apply. Add `no-resolve` to IP rules. Remote rule lists still update over the physical network. Use local rule files to avoid those requests. Apps can still issue their own DNS queries and send traffic outside Fastway.

To send all traffic handled by Fastway through the gateway, keep the example's single `MATCH,Private` rule. Leave `x-fastway-optimized` and `x-fastway-domestic-direct` off. Both options can add direct routes. Review direct routing warnings on import. Apps can still open separate connections outside Fastway.

Fastway hides per-connection details for the whole profile, including direct connections. Aggregate counters remain visible. The gateway needs the destinations to forward traffic. Your operating system, firewall, resolver, or destination may keep separate records.

The fixed manual group does not schedule periodic probes. A manual latency test on the nodes page uses the gateway to reach the group's configured URL, which defaults to `https://cp.cloudflare.com/generate_204`. Skip the manual test to avoid the request.

## Check what actually stopped

A finished download, a closed TCP stream and a revoked identity are different events. In a Mac TUN session, [one direction can stay open](../docs/guide.md#when-a-tcp-transfer-ends) for the reply. When testing revocation, check an active flow and a fresh request at the gateway. An empty local connection list cannot establish that revocation worked. Keep the device identity and destination names out of test reports.

## 5. Verify and revoke

Verify a fresh connection through the intended listener. For `fwp-wg`, check the backend locally and confirm that the selected DNS policy matches the client. For `fwp-h3`, check UDP reachability and the gateway resolver. Record the outcome without recording hostnames, keys or request contents.

Send synthetic UDP to a permitted port you control. Check delivery at the destination and the reply on the Mac. Repeat with a port outside the list. The second packet should never arrive. For WireGuard, check `wg show fwmac latest-handshakes` and `wg show fwmac transfer` on the server. Keep the output private.

To revoke access, move the pin and stop the listener. If `disabled.crt` already exists, use a fresh backup name first.

```sh
mv "$DIR/privacy-client.crt" "$DIR/disabled.crt"
systemctl stop "fastway-private@$MODE.service"
```

The gateway checks the pin every 200 ms. A missing, unreadable, or different certificate ends the service. A stalled check cannot extend the one-second lease. The gateway checks both certificate lifetimes before each UDP transmission. Revocation cannot retract data already delivered.

Issue new certificates and WireGuard keys when replacing a device. Before removing the WireGuard backend, disable and stop `fastway-private@wg.service`. When you no longer need its keys, run `bash /etc/fastway-wg-mac/install.sh uninstall`. This removes the backend, its firewall rules, and its private key. The TLS identity directories remain.
