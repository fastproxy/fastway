# Fastway private gateway

[Back to the README](../README.md) · [简体中文](private-proxy.md) · [User guide](../docs/guide.md)

Use this guide to run your own Fastway server. For an organization’s Cisco AnyConnect gateway, use the [company VPN guide](../docs/guide.md#company-vpn). No Fastway server installation is required for that connection.

Pair one client with a Linux VPS that has a public IPv4 or IPv6 address. TLS 1.3 authenticates both peers. The client checks the IP in the gateway certificate. Keep each private key on the machine that generated it.

| Deployment | Start here | Public listeners in the examples |
| --- | --- | --- |
| First device | [Pair and install](#first-deployment), then [verify](#connect-and-verify) | For HTTPS only, omit `--unified --workers 2` throughout and allow TCP 443 |
| More workers or protocols on one VPS | [Plan a unified service](#run-one-service-with-multiple-workers) before installation | TCP and UDP 443 plus TCP and UDP 8443 |
| More than one VPS | Repeat pairing for each endpoint, then [combine paths](#combine-paired-gateways) | Use each gateway's configured primary and auxiliary ports |
| Dedicated WireGuard or MASQUE | [Use a dedicated listener](privacy.en.md) | Separate from the H2 service |

Preview the intended flags with `fastway-server plan --unified --workers 2 --json` for a unified deployment. Keep a copy of the plan. A preview does not inspect the VPS or prove that ports are free. Run preflight on the target before installing. Never start a second service on ports already owned by a unified group.

## What the gateway covers

- Each listener group admits up to 32 pending handshakes, with at most eight per source IP. Devices behind one public address share that limit. Authentication, failure, cancellation, or an eight-second timeout releases the slot. The primary and Hysteria 2 groups have independent limits. The multi-protocol group shares one budget across TCP and UDP.
- The server requires a trusted client certificate and omits the list of client CA names in the TLS certificate request. A connecting peer can still read the server certificate and its issuer.
- The generated profile has one private node, no subscription, and no direct fallback. In rule mode a failed connection returns an error. Direct mode, quitting Fastway, or leaving TUN can allow direct access. Some apps ignore system proxy settings.
- The gateway resolves hostnames and accepts public IPv4 and IPv6 destinations on TCP ports 80 and 443. It rejects local, private, metadata, and other reserved addresses. Destination port 22 is unavailable. [App UDP](#forward-app-udp) requires an explicit allowlist.
- The server can see destinations and traffic patterns. Use HTTPS to the final site. The Fastway server does not log destination names, but the host, DNS provider, and cloud provider have separate logging policies.
- The generated profile sets `x-fastway-preconnect: true`. After a real reply, Fastway can prepare one spare connection per host for `chatgpt.com`, `api.openai.com`, and `openai.com` on port 443. Each connection uses mutual TLS. The client sends no early page request. Unused spares expire after six seconds. After two unused spares for one host, Fastway pauses refills for that host. A predictable request interval allows one delayed refill. Two replies within six seconds can restart refills. A usable spare resets the expiry count when a request takes it. Set this field to `false` to disable spares while keeping H2 reuse. A spare sends another CONNECT for the same site even if you never return.
- Private keys are stored in restricted files. Processes running under your account and administrators may be able to read them. Other local processes can use the running loopback proxy. The YAML file alone cannot connect a new device. Keep identity directories out of repositories, reports, and subscription providers.

## Pair an Android phone

Check **设置 → 应用分流** before connecting. Choose a test app by its package name and verify that the saved mode includes it. Pairing does not import the [automatic rules for standard subscriptions](../Android/README.md#changes-in-build-7).

After pairing, request a known public IPv4 or IPv6 web resource with the screen on and again with it off. Check delivery at the receiver. When live rates pause, the notification can show the 80/443 restriction. Wake the phone and check the total bytes before changing the listener.

Start with a new listener and the [phone pairing screen](../Android/README.md#private-gateway). The phone generates its own key. In step 2 below, use the exported `client.csr` in place of the desktop request. Never provision the phone with another client's key.

After issuance, return only `pair/client/client.crt` and `pair/client/server-ca.crt`. Enter the same IP address and primary port on the phone. For dual stack, separate the two IPs with a comma. Check a public web destination of each family over TCP 443. The phone's private mode blocks LAN, reserved addresses, application UDP and other TCP ports. Selecting a QUIC transport does not change that policy. The multi-gateway profile and standby instructions below apply to desktop clients.

## Dual stack

For an IPv4 client reaching an IPv6-only site, start with the gateway’s outbound route. For a phone that cannot reach the gateway over IPv6, check the listener, inbound firewall and certificate first. Use the [loopback checks](../docs/benchmarks.md#dual-stack-checks) to isolate address selection from public network conditions.

The two sides of a gateway choose addresses independently. With IPv6 egress, an upgraded gateway can reach IPv6-only sites by name for clients with an existing IPv4 profile and certificate. Check both public exit addresses if a site uses an allowlist.

For a single IPv6 listener, use `--listen '[2001:db8::10]:443'`. Omit brackets in the certificate and profile. Use the canonical primary IP in the identity directory, for example `2001:db8::10-443`. Quote IPv6 addresses in YAML.

To use both addresses of one VPS, make these changes to the initial deployment steps below. Replace the example addresses.

1. Check routing and firewall rules for both families. Add `--listen '[::]:443'` to preflight, validation and installation. This binds the same ports on all IPv4 and IPv6 interfaces. The default remains `0.0.0.0:443`.
2. Use `identity issue --ip 192.0.2.10 --alternate-ip 2001:db8::10` with the same `--client-csr` and `--out` arguments. Generate the profile with `profile 192.0.2.10 --alternate-ip 2001:db8::10 --installed`. If the old certificate covers only one IP, pair again for both addresses in a fresh directory. Retain the previous credentials and profile for rollback.
3. Check the local node below. Both addresses share the same ports and device identity. On Android, enter `192.0.2.10,2001:db8::10` in the address field.

```yaml
proxies:
  - name: Private
    type: fastway-mtls
    server: 192.0.2.10
    x-fastway-alternate-ip: "2001:db8::10"
    port: 443
    network: h2
rules:
  - MATCH,Private
```

Fastway tries `server` first. It tries the second address immediately on a network failure or after 250 ms if authentication is still pending. Only the first authenticated connection receives the destination. Fastway verifies the IP it connects to. Certificate errors and gateway denials never trigger address fallback. Remove `x-fastway-alternate-ip` to pin the entry address. Private Hysteria 2 stays on QUIC and stops if it cannot distinguish a certificate error from a network failure.

The gateway rejects the entire DNS answer if any address is local, private or reserved. TCP starts with the resolver's preferred family and tries the other family on failure or after 250 ms. UDP can switch only if socket setup fails, before sending any data. SOCKS4 and SOCKS4a cannot encode literal IPv6 addresses. Separately paired WireGuard tunnels can use one IPv4 or IPv6 endpoint and still carry only IPv4 destinations. Automatic mode skips incompatible protocols for literal IPv6 destinations. Manual selections stay fixed.

## First deployment

The commands below install a unified service. For HTTPS only, omit `--unified --workers 2` from preflight, validation and installation. Stop if any step fails. Keep an existing gateway running until you have reviewed the [migration procedure](#move-an-existing-gateway).

Use a Linux VPS with systemd, procfs, `/usr/bin/systemctl` and `/usr/bin/install`. Log queries use `/usr/bin/journalctl`. The service and administration CLI share one Rust binary. Python and a Mac are unnecessary for VPS management. No command changes SSH or firewall settings.

### 1. Prepare the VPS

Obtain a verified Linux build for the VPS architecture. To build from source on matching Linux, run `(cd Server && cargo build --release --locked)` and use `Server/target/release/fastway-server`. Verify the SSH host key against the provider console. The examples use the alias `gateway` and documentation IP `192.0.2.10`. Substitute your host and its public IPv4 address.

From the management computer, copy the binary to a new private working directory. Compare its SHA-256 hash with your trusted build before running it. Restrict inbound traffic to intended sources on TCP and UDP 443 and 8443 for unified mode. For HTTPS only, omit `--unified --workers 2` throughout and allow TCP 443.

```sh
ssh gateway 'mkdir -m 700 fastway-setup'
scp ./fastway-server gateway:fastway-setup/fastway-server
ssh gateway 'cd fastway-setup && chmod 700 fastway-server && sha256sum fastway-server'
```

On the VPS, check for existing installations and busy ports. Preflight briefly binds new sockets without listening for requests. Use [migration](#move-an-existing-gateway) for an existing service.

```sh
cd ~/fastway-setup
sudo ./fastway-server preflight --unified --workers 2 --json
```

### 2. Create the client request

On the device that will run the Fastway client, create the key and public signing request in a new identity directory. Keep `client.key` on this device. If the operator uses a separate machine, exchange only the public CSR and public certificates over a trusted channel.

```sh
umask 077
ip=192.0.2.10
dir="$HOME/.fastway/identities/$ip-443"
mkdir -p "$HOME/.fastway/identities"
./fastway-server identity request --out "$dir"
scp "$dir/client.csr" gateway:fastway-setup/client.csr
```

Use a build for the client OS here. If the device lacks a local Fastway server binary, replace the `identity request` line with these OpenSSL 3 commands.

```sh
mkdir -m 700 "$dir" &&
  openssl req -new -newkey ec -pkeyopt ec_paramgen_curve:P-256 -noenc -sha256 \
    -subj /CN=fastway-client -keyout "$dir/client.key" -out "$dir/client.csr"
```

### 3. Issue certificates and install on the VPS

Verify that the CSR came from the intended device. As the setup user, issue the identities and check the staged credentials. The server key remains on the VPS. The CLI uses separate temporary issuer keys for each side and saves neither issuer key.

```sh
cd ~/fastway-setup
./fastway-server identity issue --ip 192.0.2.10 --client-csr client.csr --out pair
./fastway-server config validate --credentials-dir pair/server --unified --workers 2
sudo ./fastway-server install --credentials-dir pair/server --unified --workers 2 --json
sudo /usr/local/bin/fastway-server doctor --json
/usr/local/bin/fastway-server profile 192.0.2.10 --installed > pair/client/fastway.yaml
```

Stop on any error. The installer copies itself to `/usr/local/bin/fastway-server`, stores credentials in `/etc/fastway-server`, and enables and starts `/etc/systemd/system/fastway-server.service`. The unit uses a dynamic user. The installer refuses to replace an existing unit, credentials directory or different binary. After verification, protect or remove the staged server key in `pair/server`. Preserve the installed credentials.

### 4. Retrieve the public client files

On the client device, use the same `dir` from step 2. Check that the key is owner-only and the endpoint directory has mode 0700. If the primary port differs from 443, use the matching `IP-PORT` directory throughout.

```sh
scp gateway:fastway-setup/pair/client/client.crt gateway:fastway-setup/pair/client/server-ca.crt gateway:fastway-setup/pair/client/fastway.yaml "$dir/"
```

## Connect and verify

**Verify each path independently.** Choose a test destination outside the saved company list and any direct rules. Check the selected gateway and the reply. A company target can remain blocked while this gateway is healthy. Never add internal company names to a public reachability test.

1. Save your previous profile and its referenced files. Disconnect in Fastway and choose **导入配置**. Press ⇧⌘G in the file picker, enter `~/.fastway/identities/`, and choose `fastway.yaml` under the matching `IP-443` directory.
2. Select **系统代理** or **TUN 代理**. The app should show the **Private** node.
3. Optionally check external reachability from the client with the Python commands below. The [verifier](../scripts/verify-private.py) checks the public exit IP with Cloudflare, then requests a Google or Cloudflare 204 endpoint. For a server behind NAT, use the expected public exit IP. For a dual-stack exit, add `--alternate-ip 2001:db8::10` to the verification command, replacing the example address with the second public exit IP. For the proxy check, replace 7890 with the port shown in the app.

```sh
python3 -B scripts/verify-private.py "$ip" --tun
```

```sh
python3 -B scripts/verify-private.py "$ip" --port 7890
```

## Diagnose a cancelled download

Check the individual connection before restarting the gateway. Under Android VPN or macOS TUN, a reset from the app can release a relay even when the upstream is silent. A normal end of sending leaves room for the response. The client releases a half-closed flow after 60 seconds without data.

1. Confirm which node handled the request. Avoid sending internal destinations to a public test service.
2. Check whether another request through the same gateway succeeds. A shared H2 connection may outlive one stream.
3. Reproduce the behavior with the [local packet tests](../docs/benchmarks.md#tun-packet-worker). The client timer does not change gateway authorization or listener configuration.

## Combine paired gateways

1. Verify each generated profile on its own. Retain its primary IP address, port and local identity directory.
2. Copy the [multi-gateway example](../examples/multiple-gateways.example.yaml) outside the checkout. Replace the endpoints and provider URLs. Give every path a distinct name.
3. For H3, verify the auxiliary UDP listener first. Keep `port` at the primary value and set `x-fastway-transport-port` on the H3 node. The primary port identifies the pairing.
4. Check the rules before connecting. The explicit VPS-B rule bypasses automatic selection. A destination in the public group may be visible to a subscription node. The final rule stays private.

See [group restrictions and recovery](../docs/guide.md#route-gateways-and-subscriptions-separately). Use separate profiles for single-gateway comparisons, time-limited standby and private Hysteria 2.

## Run one service with multiple workers

Use a Linux release build from this checkout and the [first deployment prerequisites](#first-deployment). One `fastway-server.service` runs one supervisor and three groups of workers. The groups share a binary and a paired identity. The table below lists the [21 transports](#add-the-multi-protocol-service).

| Group | Default listeners | With `--workers 2` |
| --- | --- | --- |
| HTTPS | TCP 443 | 2 workers for HTTP/2 and HTTP/1.1 |
| Hysteria 2 | UDP 443 | 2 workers for private Hysteria 2 |
| Multi-protocol | TCP and UDP 8443 | 2 workers, each handling both listeners |

The example runs seven processes. Without `--workers`, unified mode uses one worker per group. Omit all unified options for the original TCP-only deployment. WireGuard, dedicated privacy modes, and optional BBR listeners remain separate.

### Preview the service

Run the Linux binary on the VPS or use a local build to preview settings. These commands make no network requests or file changes.

```sh
./fastway-server plan --unified --workers 2 --json
./fastway-server unit --unified --workers 2
./fastway-server profile 192.0.2.10 --unified --workers 2
```

Use the same flags for [first deployment](#first-deployment). To replace 8443, add `--multi-port 18443`. The generated H2 profile stores the auxiliary port in `x-fastway-multi-port`. Identity lookup uses the primary port. The three groups share one optional [UDP destination list](#forward-app-udp). QUIC works with application UDP forwarding off.

### Manage the service

Run `fastway-server --help` on the VPS. From Windows PowerShell, Linux or macOS, run the same CLI over SSH. Replace `gateway` with your verified SSH alias. Use `sudo -n` only for a user with noninteractive privileges. Otherwise sign in and run `sudo` interactively. The CLI uses local systemd and opens no management port.

```sh
ssh gateway 'fastway-server status --json'
ssh gateway 'sudo -n /usr/local/bin/fastway-server doctor --json'
```

PowerShell can read a field directly with `(ssh gateway 'fastway-server status --json' | ConvertFrom-Json).running_workers`. In automation, also check the SSH exit code. A connection failure may produce no JSON.

| Command after `fastway-server` | Effect |
| --- | --- |
| `status`, `workers list` | Show service and boot state, worker PIDs and groups. Compare `running_workers` with `workers_per_group`. Status can succeed on a missing or stopped unit. |
| `protocols list`, `protocols list --installed` | List all paired protocols or those configured in the managed unit. |
| `config show`, `config validate` | Read the installed plan or validate its unit and credentials. Use sudo for validation. |
| `verify`, `doctor` | With sudo, check the running executable, arguments, workers, socket ownership and the certificate copies in the runtime directory. Doctor also checks the installed credentials and reports individual failures. Check paired traffic separately. |
| `logs -n 50`, `logs --follow` | Read up to 1,000 recent journal entries or follow new events. Use sudo if journal access is restricted. |
| `start`, `stop`, `restart` | Control the running service. Stop and restart disconnect all groups. |
| `enable`, `disable` | Change startup at boot without starting or stopping the service. |
| `workers scale 4` | Set four workers per group on an active unified gateway. |
| `config set --multi-port 18443`, `config set --https-only` | Update selected options or return to one HTTPS listener. Check the firewall and client profile when changing listeners. |

Run changes with sudo. A changed configuration restarts all active groups and disconnects clients. A stopped unit stays stopped. Reapplying the same settings preserves the PID. If a restart or listener check fails, the CLI attempts to restore the previous unit and service state. After an interrupted change or failed rollback, inspect `status`, `logs` and the unit before retrying. The CLI refuses to rewrite customized units or units with drop-ins.

Every management command accepts `--json`. The exit code is 0 on success, 1 for an operational failure and 2 for invalid arguments. Standard output contains one object with `ok` and an `error` string on failure. `logs --follow --json` produces one object per line. Agents can use the [Fastway VPS skill](../.agents/skills/fastway-vps/SKILL.md).

Each worker owns its TCP or UDP sockets. Linux distributes new connections across workers sharing a port. One multiplexed connection stays with one worker. The supervisor keeps the sockets open when replacing a failed worker. Connections on that worker end. Fastway never replays them. More than eight replacements in one minute, or a failed worker startup, stops the supervisor. The unit limits automatic restarts.

Workers divide the per-group handshake limits. One busy worker can reach its share before the others. Session and application UDP quotas apply per worker. The unit limits all processes together to 576 MiB and 192 tasks. Measure resource use before increasing the count. Unified supervisors reserve both port numbers across the Linux network namespace.

### Move an existing gateway

Keep the client identity and `/etc/fastway-server`. Back up the binary, units, overrides, boot settings and profile. Keep separate units if each group needs a different application UDP policy.

1. Compare `fastway-server unit` with the current unit. Review any overrides before migrating. Replace the old binary with the matching Linux build during a maintenance window. A running process keeps its old executable until restart.
2. Stop and disable any separate `fastway-multi` or `fastway-hysteria2` units occupying the new ports. Retain their files for rollback.
3. For the standard HTTPS unit, run `sudo fastway-server restart` to load the new binary, then `sudo fastway-server config set --unified --workers 2`. Check `sudo fastway-server doctor --json` and test one protocol per group.
4. Keep existing routing rules and match `x-fastway-multi-port` and any port overrides to the new listeners. To roll back, stop the unified unit, restore the saved files, run `sudo systemctl daemon-reload` and restore the original boot and running states.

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
- **Gateway DNS.** For repeated host and port pairs the gateway keeps up to 256 successful answers for five seconds, with up to 16 vetted IP addresses each. It checks local and prohibited destinations again before each dial. Address changes can take up to five seconds to appear.
- **Connection attempts.** Two consecutive network failures before authentication delay the next new handshake to that gateway. Delays start at 250 ms, double up to two seconds, and reset on success or a network change. Fastway waits for demand and reuses healthy sessions. Waiting alone cannot trigger standby. The primary request deadline includes the wait.
- **Connection statistics.** Hover over **主线新建连接** on **连接** to [read recent outcomes](../docs/guide.md#read-private-connection-statistics). TCP profiles show TCP, TLS, and CONNECT failures. The private Hysteria 2 trial reports QUIC setup and destination connection failures separately. Reusing a session still exposes the gateway IP, timing, and traffic volume.

### Changes to direct routing

If you already enabled `x-fastway-domestic-direct`, upgrading from 0.2.11 adds the following 15 suffixes and their subdomains to the direct rules. To keep a particular host on the private route, place an explicit rule such as `DOMAIN,bbs.hupu.com,Private` before the final `MATCH`. Replace `Private` with your node name.

`c-ctrip.com`, `cctv.com`, `doubanio.com`, `dpfile.com`, `fliggy.com`, `goofish.com`, `hupu.com`, `iqiyipic.com`, `meituan.net`, `pddpic.com`, `qunarzz.com`, `suning.com`, `xiachufang.com`, `xinhuanet.com`, and `ykimg.com`.

## Forward app UDP

These settings apply to the 21 TLS transports. [Paired WireGuard](wireguard-mac/README.md) uses its own keys and forwarding settings.

Use Fastway 0.3.3 or later on both ends. The default remains off. Start with the destination ports your application actually needs. Any local process that can use Fastway's mixed proxy can use the ports you allow.

1. For a **new gateway**, add `--udp-ports 443,3478-3481` to the preflight, validation and installation commands. The installed profile generator sets `udp: true`. All worker groups share the allowlist.
2. For an **existing managed unit**, run `sudo fastway-server config set --udp-ports 443,3478-3481` during a maintenance window, then `sudo fastway-server doctor`. A change restarts the active service. Use `--no-udp` to disable forwarding. With separate services, configure each selected unit's `ExecStart` independently, preserving its mode and paths. The list controls outbound destination ports and opens no extra listener.
3. For an existing local profile, add `udp: true` to the paired node, keeping its real IP, port and transport. The address below is illustrative. Reconnect. Use TUN or a SOCKS5 client with UDP ASSOCIATE. Check the selected node, UDP traffic counters and a reply from a known destination. A successful TCP probe or a UDP label alone cannot confirm forwarding.

```yaml
proxies:
  - {name: Private, type: fastway-mtls, server: 192.0.2.10, port: 443, network: h2, udp: true}
```

Use a comma-separated list of ports and inclusive ranges without spaces or leading zeroes. The allowed choices are individual ports 80 and 443, plus ports from 1024 through 65535. The list allows up to 64 entries covering at most 4,096 ports, counting overlaps. The gateway resolves domain names and checks the returned IPv4 and IPv6 addresses and local interfaces before connecting a dedicated UDP socket to one approved destination. Private SOCKS4 needs a literal public IPv4 address.

All 21 paired transports can carry application datagrams in an authenticated stream. The gateway sends a version greeting before receiving the real destination and must accept it before receiving application bytes. A missing setting, older peer, failed authentication or denied destination stops that flow. UDP uses no standby, direct fallback, race or replay. Private Hysteria 2 keeps its stream-only QUIC negotiation. Packet loss on a reliable stream can delay later datagrams. Allow for the app and TUN size limits, even though the gateway frame permits up to 65,507 payload bytes.

H2, Hysteria 2, Hysteria, TUIC v4/v5 and HTTP/3 use separate connections for application TCP and UDP. The first UDP destination needs its own mutual authentication. Later UDP destinations can reuse the connection. Each H2 pool holds up to two connections per traffic type, with up to 96 concurrent streams on each. Each QUIC transport caches one session per traffic type, with up to 64 concurrent streams per session. Both traffic types share the device identity, handshake backoff and uplink bandwidth.

Each gateway process admits 128 UDP flows. It closes idle flows after 60 seconds. Traffic sent to destinations shares a 64 MiB/s budget with an 8 MiB burst and a minimum charge of 1 KiB per datagram. The usual certificate expiry rules apply. To disable forwarding, remove `udp: true` and reconnect. Remove the server option and restart the affected services to revoke access for all clients. The TCP policy stays on ports 80 and 443.

## Add the multi-protocol service

Fastway can [compare and select 21 options](../docs/guide.md#compare-private-transports) on one gateway. The original TCP service continues to handle H2 by default and HTTP/1.1 CONNECT. The table uses default ports. A selection fails if its service is absent.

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

On the Mac, save this profile outside the checkout as `~/.config/fastway/trial.yaml`. Replace the example IP address and port with the values for your existing identity. Keep one private node and omit providers, standby, passwords, and certificate options. The manual group below schedules no probes. If you omit the group, Fastway creates the same type of group automatically.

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

Leave the core running. In a second terminal, set `ip` to the expected public exit IP address and `trial_port` to the printed `proxyPort`. The following optional check sends HTTPS requests through HTTP CONNECT and SOCKS5 to `www.cloudflare.com` and to `www.gstatic.com` or `cp.cloudflare.com`. It leaves system proxy settings unchanged.

```sh
python3 -B scripts/verify-private.py "$ip" --port "$trial_port"
```

The client reuses separate authenticated QUIC sessions for application TCP and UDP on the same uplink. Each session carries up to 64 concurrent streams. When at least 60 seconds have passed since the last stream request, the next request opens a fresh session. Existing streams continue. The gateway closes a TCP stream after five minutes without progress and ends the session when either peer certificate expires.

A failed request is never replayed over TCP or another node. If the QUIC transport fails, a later request can authenticate a new session. To resume TCP, stop the trial core and use your original profile.

To start the service at boot, run `sudo systemctl enable fastway-hysteria2.service`. To turn off only the UDP service, run `sudo systemctl disable --now fastway-hysteria2.service`. If you renew certificates later, restart each enabled service to load them. Both transports depend on the same IP. A successful request does not establish long-term availability.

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

## QUIC BBR

Use the matching Linux build and existing certificates. Verify that both new UDP ports and install paths are free and restrict inbound sources as needed. Run from the repository root with the Linux binary in the current directory. Leave the original services running.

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

## Stop, renew, or recover

On the server, `sudo fastway-server stop` disconnects all managed groups. Run `sudo fastway-server disable` to disable startup at boot. If you installed the UDP service, run `systemctl disable --now fastway-hysteria2.service` as well before retiring an identity. If installed, also run `systemctl disable --now fastway-multi.service`. Each process holds its own copy of the credentials. To return to an old profile, disconnect and import that profile. To restore the application files manually, quit Fastway and restore `profile.yaml` and `profile.json` from the same backup.

Device certificates last 365 days. On the server, `sudo fastway-server doctor --json` and `sudo fastway-server config validate --json` report remaining lifetimes in `valid_for.server_seconds` and `valid_for.client_ca_seconds`. Check the client certificate separately on its device. The second command returns a nonzero status when that certificate expires within 30 days.

```sh
cert="$HOME/.fastway/identities/$ip-443/client.crt"
openssl x509 -in "$cert" -noout -enddate
openssl x509 -in "$cert" -noout -checkend 2592000
```

Renew both identities if a key is lost, a certificate expires, or the server IP changes. Stop the service first. Move the local `IP-443` directory, the remote `/etc/fastway-server`, the remote binary under `/usr/local/bin/`, and the systemd unit to restricted backups. Run `systemctl daemon-reload` on the host. Repeat deployment, import, and verification. Never restore a compromised identity.
