# Fastway private gateway

[Back to the README](../README.md) · [简体中文](private-proxy.md) · [User guide](../docs/guide.md)

This setup pairs one Mac with a Linux server that has a public IPv4 address. Fastway uses TLS 1.3 mutual authentication before sending HTTP CONNECT on the default TCP service. The client verifies the IP in the server certificate. Each side trusts a separate issuer for its peer.

For `fwp-wg` or `fwp-h3`, use the [dedicated gateway procedure](privacy.en.md). The H2 deployment script and its transport menu configure the existing listeners.

## What the gateway covers

- Each service admits up to 32 pending handshakes, with at most eight per source IP. Devices behind one public address share that limit. Authentication, failure, cancellation, or an eight-second timeout releases the slot. The primary and Hysteria 2 services have independent limits. The multi-protocol service shares one budget across TCP and UDP.
- The server requires a trusted client certificate and omits the list of client CA names in the TLS certificate request. A connecting peer can still read the server certificate and its issuer.
- The generated profile has one private node, no subscription, and no direct fallback. In rule mode a failed connection returns an error. Direct mode, quitting Fastway, or leaving TUN can allow direct access. Some apps ignore system proxy settings.
- The gateway resolves hostnames and accepts public IPv4 destinations on TCP ports 80 and 443. It rejects local, private, metadata, and other reserved addresses. IPv6-only destinations and destination port 22 are unavailable. [App UDP](#forward-app-udp) requires an explicit allowlist.
- The server can see destinations and traffic patterns. Use HTTPS to the final site. The Fastway server does not log destination names, but the host, DNS provider, and cloud provider have separate logging policies.
- The generated profile sets `x-fastway-preconnect: true`. After a real reply, Fastway can prepare one spare connection per host for `chatgpt.com`, `api.openai.com`, and `openai.com` on port 443. Each connection uses mutual TLS. The client sends no early page request. Unused spares expire after six seconds. After two unused spares for one host, Fastway pauses refills for that host. A predictable request interval allows one delayed refill. Two replies within six seconds can restart refills. A usable spare resets the expiry count when a request takes it. Set this field to `false` to disable spares while keeping H2 reuse. A spare sends another CONNECT for the same site even if you never return.
- Private keys are stored in restricted files. Processes running under your account and administrators may be able to read them. Other local processes can use the running loopback proxy. The YAML file alone cannot connect a new device. Keep identity directories out of repositories, reports, and subscription providers.

## Reuse connections and choose direct routes

New profiles use `network: h2` and leave domestic direct routing off. Existing profiles keep their settings. To enable reuse, add `network: h2` to the private node. The example also enables optional direct routes with `x-fastway-domestic-direct: true`. Keep the actual server IP, preconnection setting, rules and any standby deadline. This example uses a documentation address.

```yaml
mode: rule
x-fastway-domestic-direct: true
proxies:
  - {name: Private, type: fastway-mtls, server: 192.0.2.10, port: 443, network: h2}
proxy-groups:
  - {name: AUTO, type: select, proxies: [Private]}
rules:
  - MATCH,AUTO
```

- **Connection reuse.** On the same port, TLS negotiates HTTP/2 or HTTP/1.1 with an older peer. The pool uses one connection while it has room. It can open a second when the first reaches its limit. Each connection allows up to 96 pending and active streams, subject to the latest limit the gateway has advertised. A change of network retires the old pool for new requests. An unused client connection closes after a minute. A tunnel with no progress closes after five minutes. Loss on one TCP connection can delay several transfers. Remove `network: h2` to return to HTTP/1.1. The gateway never replays a failed CONNECT.
- **Authentication.** Each new private TCP connection uses a full TLS 1.3 handshake. If the gateway does not request a device certificate or the client cannot select one, Fastway closes the connection before sending application data. It does not try standby.
- **Flow control.** The paired H2 receive windows are 1280 KiB per stream and 4 MiB per connection. Updating the client affects downloads. Updating the gateway affects uploads. Three stalled streams can use 3840 KiB, leaving 256 KiB for other streams.
- **Direct routes.** In rule mode, earlier rules take priority. Fastway inserts the [listed suffixes](../Core/src/config.rs) before the final match. The list includes `.cn`, Baidu, JD, Bilibili, Hupu, Xianyu, and dedicated asset domains such as `doubanio.com` and `pddpic.com`. This requires one static private node, no providers and a final match to that node or its single-member group. An unlisted site, a third-party resource or a literal IP keeps its configured route. The local network can see direct destinations and the sites see your normal exit address. Direct names use local DNS. Set `x-fastway-domestic-direct` to `false` or remove it to disable these additions. A failed direct request does not go to standby.
- **Gateway DNS.** For repeated host and port pairs the gateway keeps up to 256 successful answers for five seconds, with up to 16 vetted IPv4 addresses each. It checks local and prohibited destinations again before each dial. Address changes can take up to five seconds to appear.
- **Connection attempts.** Two consecutive network failures before authentication delay the next new handshake to that gateway. Delays start at 250 ms, double up to two seconds, and reset on success or a network change. Fastway waits for demand and reuses healthy sessions. Waiting alone cannot trigger standby. The primary request deadline includes the wait.
- **Connection statistics.** Hover over **主线新建连接** on **连接** to [read recent outcomes](../docs/guide.md#read-private-connection-statistics). TCP profiles show TCP, TLS, and CONNECT failures. The private Hysteria 2 trial reports QUIC setup and destination connection failures separately. Reusing a session still exposes the gateway IP, timing, and traffic volume.

### Changes to direct routing

If you already enabled `x-fastway-domestic-direct`, upgrading from 0.2.11 adds the following 15 suffixes and their subdomains to the direct rules. To keep a particular host on the private route, place an explicit rule such as `DOMAIN,bbs.hupu.com,Private` before the final `MATCH`. Replace `Private` with your node name.

`c-ctrip.com`, `cctv.com`, `doubanio.com`, `dpfile.com`, `fliggy.com`, `goofish.com`, `hupu.com`, `iqiyipic.com`, `meituan.net`, `pddpic.com`, `qunarzz.com`, `suning.com`, `xiachufang.com`, `xinhuanet.com`, and `ykimg.com`.

## Forward app UDP

These settings apply to the 21 TLS transports. [Paired WireGuard](wireguard-mac/README.md) uses its own keys and forwarding settings.

Use Fastway 0.3.3 or later on both ends. The default remains off. Start with the destination ports your application actually needs. Any local process that can use Fastway's mixed proxy can use the ports you allow.

1. For a **new gateway**, add `--udp-ports 443,3478-3481` to the deployment command below. The script configures the primary service and sets `udp: true` in the local profile. For an **existing gateway**, back up the unit and binary, upgrade the binary and add the option to the service's current `ExecStart`. Keep its credentials, listen address and mode flags. For the stock primary unit you can use `sudo systemctl edit fastway-server.service` with this drop-in.

```ini
[Service]
ExecStart=
ExecStart=/usr/local/bin/fastway-server --udp-ports 443,3478-3481 --listen 0.0.0.0:443 --credentials-dir %t/fastway-server
```

2. Run `sudo systemctl daemon-reload` and restart the changed service during a maintenance window. This interrupts its active connections. Check `systemctl is-active fastway-server.service`. Apply the option separately to each auxiliary, Hysteria 2 or BBR service you intend to use. Keep the mode flags and paths from that service's own unit. The option allows outbound UDP destination ports. It opens no additional listener.
3. For an existing local profile, add `udp: true` to the paired node, keeping its real IP, port and transport. The address below is illustrative. Reconnect. Use TUN or a SOCKS5 client with UDP ASSOCIATE. Check the selected node, UDP traffic counters and a reply from a known destination. A successful TCP probe or a UDP label alone cannot confirm forwarding.

```yaml
proxies:
  - {name: Private, type: fastway-mtls, server: 192.0.2.10, port: 443, network: h2, udp: true}
```

Use a comma-separated list of ports and inclusive ranges without spaces or leading zeroes. The allowed choices are individual ports 80 and 443, plus ports from 1024 through 65535. The list allows up to 64 entries covering at most 4,096 ports, counting overlaps. The gateway resolves domain names and checks the returned IPv4 addresses and local interfaces before connecting a dedicated UDP socket to one approved destination. Private SOCKS4 needs a literal public IPv4 address.

All 21 paired transports can carry application datagrams in an authenticated stream. The gateway sends a version greeting before receiving the real destination and must accept it before receiving application bytes. A missing setting, older peer, failed authentication or denied destination stops that flow. UDP uses no standby, direct fallback, race or replay. Private Hysteria 2 keeps its stream-only QUIC negotiation. Packet loss on a reliable stream can delay later datagrams. Allow for the app and TUN size limits, even though the gateway frame permits up to 65,507 payload bytes.

H2, Hysteria 2, Hysteria, TUIC v4/v5 and HTTP/3 use separate connections for application TCP and UDP. The first UDP destination needs its own mutual authentication. Later UDP destinations can reuse the connection. Each H2 pool holds up to two connections per traffic type, with up to 96 concurrent streams on each. Each QUIC transport caches one session per traffic type, with up to 64 concurrent streams per session. Both traffic types share the device identity, handshake backoff and uplink bandwidth.

Each gateway process admits 128 UDP flows. It closes idle flows after 60 seconds. Traffic sent to destinations shares a 64 MiB/s budget with an 8 MiB burst and a minimum charge of 1 KiB per datagram. The usual certificate expiry rules apply. To disable forwarding, remove `udp: true` and reconnect. Remove the server option and restart the affected services to revoke access for all clients. The TCP policy stays on ports 80 and 443.

## Add the multi-protocol service

Fastway 0.3.0 can [compare and select 21 options](../docs/guide.md#compare-private-transports) on one gateway. The original TCP service continues to handle H2 by default and HTTP/1.1 CONNECT. The table uses default ports. A selection fails if its service is absent.

| Listener | Paired client options |
| --- | --- |
| TCP 443 | HTTP/2 CONNECT, HTTP/1.1 CONNECT |
| UDP 443 | Hysteria 2 |
| UDP 8443 | TUIC v4, TUIC v5, Hysteria, HTTP/3 CONNECT (MASQUE TCP) |
| TCP 8443 | AnyTLS v2, VLESS, Trojan, Shadowsocks, ShadowsocksR, VMess, Snell v4, Mieru v3, SSH, SOCKS4, SOCKS4a, SOCKS5, NaiveProxy, TrustTunnel |

`fastway-multi` selects a handler on 8443 by ALPN and requires mutual TLS 1.3. Some protocols add session credentials or upstream connection acknowledgements specific to the paired Fastway client. The gateway exposes no plaintext proxy. SSH accepts a single `direct-tcpip` channel and offers no system login. NaiveProxy and TrustTunnel use one H2 stream per connection. MASQUE uses HTTP/3 CONNECT streams without CONNECT-UDP. The same destination restrictions apply throughout. The new process coalesces concurrent lookups, caches successful DNS answers for five seconds, and rechecks addresses before connecting.

Check that the [systemd unit](fastway-multi.service) points to the existing credentials, both TCP and UDP 8443 are free, and neither installation path is in use. Limit source addresses in your firewall where practical. On the server, use the 0.3.3 Linux build for its architecture. These commands preserve the other services and certificates.

```sh
sudo install -m 0755 ./fastway-server /usr/local/bin/fastway-multi
sudo install -m 0644 ./deploy/fastway-multi.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl start fastway-multi.service
sudo systemctl is-active fastway-server.service fastway-multi.service
sudo ss -lntp 'sport = :8443'
sudo ss -lnup 'sport = :8443'
```

For a different port, change the auxiliary service’s `--listen` and the local profile’s top-level `x-fastway-multi-port` together and restart the core. Keep the node’s original `port` for identity lookup. Test one TCP and one UDP option with **服务器 → 测速所选**, then run `sudo systemctl enable fastway-multi.service`. To roll back, restore default H2 in the client and run `sudo systemctl disable --now fastway-multi.service`. The services on 443 can stay running. All transports still depend on a single IP address.

## Test Hysteria 2 alongside TCP

Fastway 0.2.13 can carry TCP requests to the same gateway over QUIC. The optional Rust service listens on UDP 443 and leaves the TCP listener alone. Both services read the same certificates. Each authenticates the device and enforces the same public web destination policy for TCP. The Hysteria 2 auth field carries the public protocol marker `fastway-mtls`. Access requires the matching client certificate and private key.

Start with an existing installation. UDP 443 must be available and reachable. Use a Linux build of the new server for your architecture. Run these commands on the server only when the two new paths are unused. Keep the existing TCP binary and unit in place.

```sh
sudo install -m 0755 ./fastway-server /usr/local/bin/fastway-hysteria2
sudo install -m 0644 ./deploy/fastway-hysteria2.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl start fastway-hysteria2.service
sudo systemctl is-active fastway-server.service
sudo systemctl is-active fastway-hysteria2.service
```

On the Mac, save this profile outside the checkout as `~/.config/fastway/trial.yaml`. Replace the example IPv4 address and port with the values for your existing identity. Keep one private node and omit providers, standby, passwords, and certificate options. The manual group below schedules no probes. If you omit the group, Fastway creates the same type of group automatically.

```yaml
mode: rule
proxies:
  - {name: Trial, type: fastway-mtls, server: 192.0.2.10, port: 443, network: hysteria2}
proxy-groups:
  - {name: AUTO, type: select, proxies: [Trial]}
rules:
  - MATCH,AUTO
```

From the repository root, validate the local profile and identity, then start a separate core. The offline check does not contact the gateway. If TUN is active, first set `FASTWAY_TUN_EGRESS` to the physical interface name and `FASTWAY_TUN_DNS` to its comma-separated DNS server addresses. This keeps the test path out of the active tunnel.

```sh
trial="$HOME/.config/fastway/trial.yaml"
Core/target/release/fastway-core --config "$trial" --check &&
  Core/target/release/fastway-core --config "$trial" --proxy-port 0
```

Leave the core running. In a second terminal, set `ip` to the expected public exit IPv4 address and `trial_port` to the printed `proxyPort`. The following optional check sends HTTPS requests through HTTP CONNECT and SOCKS5 to `www.cloudflare.com` and to `www.gstatic.com` or `cp.cloudflare.com`. It leaves system proxy settings unchanged.

```sh
python3 -B scripts/verify-private.py "$ip" --port "$trial_port"
```

The client reuses separate authenticated QUIC sessions for application TCP and UDP on the same uplink. Each session carries up to 64 concurrent streams. When at least 60 seconds have passed since the last stream request, the next request opens a fresh session. Existing streams continue. The gateway closes a TCP stream after five minutes without progress and ends the session when either peer certificate expires.

A failed request is never replayed over TCP or another node. If the QUIC transport fails, a later request can authenticate a new session. To resume TCP, stop the trial core and use your original profile.

To start the service at boot, run `sudo systemctl enable fastway-hysteria2.service`. To turn off only the UDP service, run `sudo systemctl disable --now fastway-hysteria2.service`. If you renew certificates later, restart each enabled service to load them. Both transports depend on the same IP. A successful request does not establish long-term availability.

## First deployment

Use a dedicated Linux host with systemd, OpenSSL, iproute2, tar, coreutils, and TCP port 443 available. Verify its SSH host key against the provider console, then configure an SSH alias for noninteractive login. Deployment requires root or `--sudo` with noninteractive sudo. The script installs and enables a service. It does not configure SSH or your firewall.

On the Mac, build the app from the repository root.

```sh
./scripts/build-app.sh release
```

In a Linux environment matching the server architecture, build the server from the repository root. A macOS binary will not run on Linux.

```sh
(cd Server && cargo build --release --locked)
```

Copy the Linux executable to a separate directory on the Mac. The example uses `$HOME/fastway-linux/`. Install Python 3.9 or later and OpenSSL 3. If `openssl` selects LibreSSL, set `OPENSSL` to the OpenSSL 3 executable.

Replace both the SSH alias and documentation address below before running the [installer](../scripts/deploy-server.py).

```sh
host=your-ssh-alias
ip=192.0.2.1
binary="$HOME/fastway-linux/fastway-server"
python3 -B scripts/deploy-server.py "$host" "$ip" "$binary"
```

The installer refuses to overwrite an existing service, binary, credentials directory, or local identity. The server keeps its own private key and returns a certificate request. The Mac uses two temporary issuer keys for signing. The installer verifies file digests and starts a [systemd service](fastway-server.service) with a dynamic user and restricted privileges.

If SSH disconnects during activation, inspect `systemctl status fastway-server`, `ss -ltnp 'sport = :443'`, and `/etc/.fastway-*` on the host before retrying. Keep the local identity until you know the remote state.

## Connect and verify

1. Save your previous profile and its referenced files. Disconnect in Fastway and choose **导入配置**. Press ⇧⌘G in the file picker, enter `~/.fastway/identities/`, and choose `fastway.yaml` under the matching `IP-443` directory.
2. Select **系统代理** or **TUN 代理**. The app should show the **Private** node.
3. Run the matching command below. The [verifier](../scripts/verify-private.py) checks the public exit IP with Cloudflare, then requests a Google or Cloudflare 204 endpoint. For a server behind NAT, use the expected public exit IP. For the proxy check, replace 7890 with the port shown in the app.

```sh
python3 -B scripts/verify-private.py "$ip" --tun
```

```sh
python3 -B scripts/verify-private.py "$ip" --port 7890
```

## Time-limited standby

Standby is available to private HTTP/1.1 and HTTP/2 profiles only. It is off by default. You can explicitly allow one or two nodes from an existing subscription cache. The provider can see destinations and traffic patterns on those connections. Choose nodes you trust. Fastway cannot guarantee availability or prevent blocks.

Add these fields to the top level of your private profile. Use your local cache under `~/Library/Application Support/Fastway/subscriptions/`. Replace all example values. Do not share the cache.

```yaml
x-fastway-standby:
  cache: "<64 lowercase hexadecimal characters from the filename without .yaml>"
  sha256: "<lowercase SHA-256 digest of the entire cache file>"
  until: 1900000000
  indices: [0, 1]
```

- Set `until` in Unix seconds. The earlier of this value and `Expire` in the cache's `Fastway-Usage` header wins. Indices are zero-based, distinct, and tried in order.
- The cache must be a regular file owned by your account with mode `0400` or `0600`. Fastway checks the digest at connection time. It neither downloads a new subscription nor runs cached rules. A missing, modified, expired, or invalid cache disables standby.
- Each new eligible connection tries the private node first. A network failure before authentication or three full seconds spent on TCP and TLS setup can trigger standby. Queueing and backoff do not count toward those three seconds. Each standby dial has a 1.25-second limit. Certificate failures, CONNECT errors after authentication, and website responses never trigger standby.
- Standby nodes do not participate in scheduled probes or preconnection. **连接** shows standby state and active connections. **备用待命** means local validation passed. It does not confirm remote reachability.
- When the primary recovers, new connections prefer it. Existing requests are never replayed. The deadline closes active standby connections and prevents new ones. To disable standby early, disconnect and reimport the original private profile.
- Standby profiles add domestic direct rules only with `x-fastway-domestic-direct: true` and reject `DIRECT` as a group member or empty fallback. Explicit direct rules, direct mode, and quitting the app still affect routing.

## Stop, renew, or recover

On the server, `systemctl disable --now fastway-server` stops TCP sessions and disables TCP startup. If you installed the UDP service, run `systemctl disable --now fastway-hysteria2.service` as well before retiring an identity. If installed, also run `systemctl disable --now fastway-multi.service`. Each process holds its own copy of the credentials. To return to an old profile, disconnect and import that profile. To restore the application files manually, quit Fastway and restore `profile.yaml` and `profile.json` from the same backup.

Device certificates last 365 days. The second command returns a nonzero status when the client certificate expires within 30 days.

```sh
cert="$HOME/.fastway/identities/$ip-443/client.crt"
openssl x509 -in "$cert" -noout -enddate
openssl x509 -in "$cert" -noout -checkend 2592000
```

Renew both identities if a key is lost, a certificate expires, or the server IP changes. Stop the service first. Move the local `IP-443` directory, the remote `/etc/fastway-server`, the remote binary under `/usr/local/bin/`, and the systemd unit to restricted backups. Run `systemctl daemon-reload` on the host. Repeat deployment, import, and verification. Never restore a compromised identity.

## QUIC BBR

Use the 0.3.3 Linux build and existing certificates. Verify that both new UDP ports and install paths are free and restrict inbound sources as needed. Run from the repository root with the Linux binary in the current directory. Leave the original services running.

```sh
for unit in fastway-quic-bbr fastway-hysteria2-bbr; do
  sudo install -m 0755 fastway-server "/usr/local/bin/$unit" || exit 1
  sudo install -m 0644 "deploy/$unit.service" /etc/systemd/system/ || exit 1
done
sudo systemctl daemon-reload
sudo systemctl enable --now fastway-quic-bbr fastway-hysteria2-bbr
sudo journalctl -u fastway-quic-bbr -u fastway-hysteria2-bbr -o cat | grep '^fastway_quic '
```

UDP 9443 serves H3, TUIC and Hysteria 1. UDP 9444 serves Hysteria 2. Verify each protocol before [configuring client ports](../docs/guide.md#quic-bbr). Restore client ports before rolling back with `sudo systemctl disable --now fastway-quic-bbr fastway-hysteria2-bbr`.

The units enable `--quic-stats` for cumulative per-connection counters after authentication in the local journal, excluding addresses and destinations. Aggregate only `final=1` rows. Rate limits and crashes can omit records. Congestion events and packets declared lost are separate counters. Only retransmitted STREAM payload counts towards `retransmitted_stream_bytes`. To turn off statistics, remove the flag, reload units and restart the affected parallel service.
