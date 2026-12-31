<img src="docs/fastway.png" align="right" width="88" alt="">

# Fastway

English · [简体中文](README.zh-CN.md) · [User guide](docs/guide.md) · [Private gateway](deploy/private-proxy.en.md) · [Benchmarks](docs/benchmarks.md)

Fastway is a native macOS proxy client built with Swift 6 and AppKit. Its Rust core also runs on Linux. Use the macOS system proxy, route TCP, UDP, and DNS through TUN, or run the core as a local HTTP, CONNECT, and SOCKS5 proxy.

Bring your own nodes or run the optional Linux gateway. Fastway focuses on **fast connection setup and network security**. You can choose which nodes may see a destination, pin a route, and decide whether a private connection may use standby.

## Subscriptions and 21 node protocols

Paste a trusted HTTPS subscription URL into **设置** → **订阅管理** and save it. **You don’t need to choose a format.** On each refresh, Fastway detects the format and converts entries to a common node model. It keeps your local groups and routing rules.

Fastway reads [common subscription formats](docs/guide.md#subscription-formats-and-node-protocols) used by **Clash, Surge, Shadowrocket, Stash, Quantumult X, v2rayN, and Surfboard**.

| Node protocols | Connection details |
| --- | --- |
| Hysteria, Hysteria 2, TUIC v4/v5 | All three use QUIC. TUIC v4 uses a token and v5 uses a UUID and password. |
| AnyTLS v2, Snell v1–v5, Mieru v3 | Each TCP flow uses a separate connection. |
| Shadowsocks, ShadowsocksR | Shadowsocks also supports simple-obfs and the WebSocket mode of v2ray-plugin. [SSR over TCP](docs/guide.md#shadowsocksr) supports 28 ciphers, 14 protocols and 6 obfuscation modes. |
| VMess, VLESS, Trojan | Transports include WebSocket, gRPC, HTTPUpgrade, and XHTTP. VLESS supports Reality and the Vision flow. |
| SSH | Pin the server's Ed25519 host key or its SHA256 fingerprint. |
| HTTP, HTTPS, SOCKS4, SOCKS4a, SOCKS5 | SOCKS4 requires an IPv4 address. SOCKS4a can send the hostname to the proxy for resolution. |
| HTTP/2 CONNECT, MASQUE, TrustTunnel, NaiveProxy | MASQUE uses HTTP/3. TrustTunnel and NaiveProxy support HTTP/2 and HTTP/3. |

See the node protocol and configured transport under **连接 → 当前线路** (Connection → Current route) or **节点** (Nodes). On private nodes, `mTLS` identifies mutual certificate authentication and `network: h2` requests HTTP/2 when the gateway supports it.

For a full local Clash profile, disconnect and choose **导入配置**. Fastway checks process rules, GEOIP, GEOSITE, and rule providers before saving. You can [apply a local routing script once](docs/guide.md#local-clash-profiles) and preview its effects. URL subscriptions still supply nodes only.

**App UDP** works through TUN or SOCKS5 UDP ASSOCIATE on [eligible routes](docs/guide.md#udp-forwarding). Check the UDP label in **节点**. A QUIC connection to a node alone says nothing about its ability to forward app UDP.

## Multiple subscriptions and gateways

Disconnect, then use **设置 → 订阅管理 → 新增订阅** to add each source with its own refresh interval. For a standard subscription profile, select **自适应** under **选路策略**. The core uses probes, actual connection setup times and observed download rates to pick one node per new connection. Failed nodes sit out until a successful probe. If all fail, automatic forwarding stops. Manual pins take precedence.

Start with [two subscriptions](examples/adaptive.example.yaml) or [two private VPS gateways and two subscriptions](examples/multiple-gateways.example.yaml). Pair each gateway separately. Keep gateways and subscription nodes in separate groups and route destinations to each with rules. Different connections can use different protocols concurrently. A single connection uses one path. See [setup, probe traffic and recovery](docs/guide.md#multiple-subscriptions-and-adaptive-routing).

## Performance

| Workload | Observed result | Why it changes |
| --- | --- | --- |
| [12 concurrent private H2 tunnels](docs/benchmarks.md#concurrent-private-h2-tunnels) at 120 ms simulated RTT | Median time to the last 1 KiB echo fell from **407.32 ms to 274.91 ms** | The updated pool used one authenticated gateway connection instead of two in all seven rounds. At seven tunnels the results were similar. |
| Primary proxy accepts TCP but stalls on CONNECT | Median time to a response fell from **6.00 s to 405 ms** between 0.2.3 and 0.2.10 | Eligible automatic groups start a second connection after 400 ms. A healthy primary needed no backup. |
| Polling 200 nodes, 6 groups, and 20,001 rules | **1,050,428 bytes** for a full snapshot, **136 bytes** for an unchanged update | The app reuses the node catalog and rules until their revisions change. |
| Testing the same 200 nodes across 1, 3, or 6 groups | **200 probes** per round in each case | Groups share probes when the node, request, expected status, and network path match. |

These are local release-build measurements on a Mac with Apple silicon. The H2 comparison used seven rounds, the failover test used six per version, and the polling and probe tests used five each. They measure failover and local overhead. Internet throughput depends on the network and upstream. To compare transfer speeds, click **下载** beside an eligible node and confirm the 1 MiB request to `speed.cloudflare.com`. This test uses only that node and leaves your selection intact. See [results, ranges, and reproduction steps](docs/benchmarks.md).

Linux can use `splice` for direct SOCKS5 TCP relays. Encrypted paths keep their protocol handlers. On eligible routes, Fastway also tests multiplexing and prepares short-lived connections after real replies. [Review the extra requests and disable individual optimizations](docs/guide.md#optimization-switches).

## Private gateway

Two [paired privacy modes](deploy/privacy.en.md) are available in this development build. Select `network: fwp-wg` for protected WireGuard or `network: fwp-h3` for HTTP/3 MASQUE. Both require a dedicated gateway and a single local node. A failed private connection stops. Explicit direct routes still apply, and Fastway hides connection details for the profile.

For `fwp-wg`, keep backend UDP port 51821 closed to the public network. The public WireGuard instructions below apply only to the older H2 profile. At pairing time, you can enable strict DNS over TLS inside the WireGuard tunnel. The HTTP/3 gateway uses its system resolver. See the [Safari and Chrome comparison](docs/fwp-validation.zh-CN.md) and the [earlier call and recovery study](docs/privacy-validation.zh-CN.md) in Chinese.

Manage the Linux gateway directly with `fastway-server` or over SSH from Windows, Linux or macOS. The Rust binary includes the service and its CLI. It needs no Python or management port. [First deployment](deploy/private-proxy.en.md#first-deployment) covers pairing and installation.

Profiles from `fastway-server profile` use `network: h2` to share authenticated TCP connections. Existing profiles keep their settings. Omitting `network` selects HTTP/1.1.

With one paired H2 node and no subscription providers, open **服务器** (Server) or press **⌘6** to [compare transports](docs/guide.md#compare-private-transports). Changes apply to new connections without restarting TUN. Choose **默认 H2** to use the profile’s routing and standby settings.

| Goal | Setup |
| --- | --- |
| Run 21 paired transports in one systemd service | [Deploy a unified Linux gateway](deploy/private-proxy.en.md#run-one-service-with-multiple-workers). Preview two workers per group and one supervisor with `fastway-server plan --unified --workers 2 --json`. Agents can use [`$fastway-vps`](.agents/skills/fastway-vps/SKILL.md). |
| Choose H2 or WireGuard per connection in 0.3.5 | [Pair WireGuard](deploy/wireguard-mac/README.md) with its own keys on UDP 51821. Select [按流量分流](docs/guide.md#route-by-traffic) and click **应用设置**. Browsing and recognized AI services use H2. Known video and download hosts use WireGuard. Earlier direct and reject rules still apply in rule mode. |
| Compare more transports | The [multi-protocol service](deploy/private-proxy.en.md#add-the-multi-protocol-service) uses the existing certificates on TCP and UDP 8443. You can also run [QUIC BBR listeners](deploy/private-proxy.en.md#quic-bbr) alongside it. |
| Test Hysteria 2 separately | Keep the TCP service running and [test UDP 443](deploy/private-proxy.en.md#test-hysteria-2-alongside-tcp) with the same certificates. The dedicated [single-node profile](docs/guide.md#choose-a-private-gateway-transport) has no TCP fallback or standby. |
| Forward application UDP | All 21 private TLS transports support [UDP forwarding](deploy/private-proxy.en.md#forward-app-udp). Set `udp: true` on the local node and allow destination ports with `--udp-ports` on each gateway service. Both settings default to off. |

New profiles enable [website preconnection](deploy/private-proxy.en.md#what-the-gateway-covers) after real replies. Fastway pauses refills when spare connections to a host repeatedly expire unused. Set `x-fastway-preconnect: false` at the top of the profile to disable website preconnection while keeping gateway reuse.

After repeated network failures, Fastway delays the next handshake. On **连接**, [connection statistics](docs/guide.md#read-private-connection-statistics) show where attempts failed and how often requests waited. These figures come from real requests without extra probes.

The optional `x-fastway-domestic-direct: true` setting sends [listed domains](deploy/private-proxy.en.md#reuse-connections-and-choose-direct-routes) through your local network and DNS in rule mode. The generated private profile leaves it off.

## Network security and limits

- **Control the exit.** The [manual profile](examples/subscription.example.yaml) has no automatic direct route or scheduled group probes. A new subscription created in the app enables optimizations that can route selected domains directly. Review **规则** before relying on a route.
- **Know who sees the destination.** A TCP connection through `url-test` can disclose its destination to up to three candidates. Only the winner receives application data. An `adaptive` group selects one node per attempt. Fastway does not replay requests. Pin a trusted node to keep a group on one route.
- **Verify both peers.** The TLS transports of the private gateway require mutual TLS 1.3. The client checks the server IP against its certificate and stores private keys outside the profile. These transports accept public IPv4 destinations on TCP ports 80 and 443 and any UDP ports the operator explicitly enables. Certificate failures and authenticated CONNECT denials do not trigger [optional standby](deploy/private-proxy.en.md#time-limited-standby).
- **Plan for tunnel interruptions.** [TUN recovery](docs/guide.md#tun-recovery) is on by default. While the core is running, Fastway waits 5, 10 and 20 seconds before successive attempts. Apps may use the underlying network while the tunnel is down. Turn off **TUN 自动恢复** to disable retries and their HTTPS checks.
- **Keep local data private.** The mixed proxy listens on `127.0.0.1`. Other local processes can use it. The TCP control API requires a token. Never publish subscriptions, profiles, keys, caches, or raw connection logs.

Fastway cannot guarantee anonymity or prevent IP blocks, rate limits, or account suspension. Follow the network and service rules that apply to you. Use HTTPS to the destination. A proxy can still observe destination metadata. Apps can bypass system proxy settings, and disconnecting can restore direct access.

## Build and connect

### macOS

The app targets macOS 13 or later. Building it requires a macOS SDK, Swift 6, Python 3, and rustup. The Rust crates pin 1.100.0. The first release build fetches Cargo dependencies and [versioned geographic data](THIRD_PARTY.md). Run these commands at the repository root.

```sh
./scripts/build-app.sh release
open dist/Fastway.app
```

The script builds the app, core, recovery helper, local script runner, and TUN helper. It uses ad hoc signing by default. The interface is in Simplified Chinese.

Run `./scripts/package-app.sh` to produce a local installer and SHA-256 file under `dist/`. It expands the package and verifies the payload before copying it there. The default build targets the current Mac. Set `FASTWAY_ARCH` to `universal` for both architectures, `arm64` for Apple silicon or `x86_64` for Intel. Installing the app does not activate the privileged TUN service. The default package has no Developer ID Installer signature or notarization. [Build targets, signing and offline options](docs/guide.md#local-installer)

1. Save your subscription URL under **设置** → **订阅管理**. Click **立即刷新** to preview the nodes before connecting. For a local YAML or JSON profile, choose **导入配置**.
2. On **连接**, choose **系统代理** for apps that use macOS proxy settings. Choose **TUN 代理** to route TCP, UDP, and DNS across apps. Installing or upgrading the TUN service needs administrator approval.
3. Check the route and local port. Open **节点** to test or pin a node. To keep a pin across restarts, click **记住节点**. [Check which pins can be saved](docs/guide.md#remember-a-node). Click the active connection method to disconnect. Closing the window leaves Fastway in the menu bar.

If the tunnel drops, check **TUN 事件记录** in the menu bar. The [user guide](docs/guide.md) covers routing, subscription refresh, recovery, and TUN removal.

### Standalone core

On Linux or macOS, build the core and validate the example offline.

```sh
(cd Core && cargo build --release --locked)
Core/target/release/fastway-core --config examples/subscription.example.yaml --check
```

Copy the example to `~/.config/fastway/config.yaml` outside the checkout. Replace the placeholder URL with a trusted HTTPS subscription. The core detects the [feed format](docs/guide.md#subscription-formats-and-node-protocols) automatically. Restrict the file to your account. Then start the core.

```sh
Core/target/release/fastway-core --config "$HOME/.config/fastway/config.yaml"
```

The example listens on `127.0.0.1:7890`. The macOS app allocates its own port. An offline check does not download providers or test reachability. Fastway supports a subset of Clash configurations. See [Linux builds and network monitoring](deploy/linux.md) for cross-compilation and the optional migration tools. You can [package the Linux core and gateway](deploy/linux.md#package-the-core-and-private-gateway) with notices and SHA-256 checksums for ARM64 and x86_64.

## Development

Run the [local checks](AGENTS.md#verify-the-change) and [performance tests](docs/benchmarks.md) from the repository root. [CI](.github/workflows/verify.yml) covers macOS, Linux, and ARM64 cross-builds. Use synthetic data in reports and pull requests.

The [0.3.4 verification report in Chinese](docs/network-regressions.zh-CN.md) covers SSR downloads, private HTTP/1.1 connection setup and public UDP interoperability. See the [paired measurements](docs/network-regressions.csv).

See the [0.3.3 private UDP and SSR verification report in Chinese](docs/private-udp-verification.zh-CN.md) and [benchmark data](docs/private-udp-benchmarks.csv).

The [0.3.1 compatibility report in Chinese](docs/compatibility-verification.zh-CN.md) covers the installer, routing, UDP, scripts, dependency changes and remaining test gaps. [Download the benchmark data](docs/compatibility-benchmarks.csv).

## License

Original Fastway material is source-available under [MIT + No Claude 1.0](LICENSE) (`LicenseRef-MITNC-1.0`). Its recipient restrictions fall outside the [Open Source Definition](https://opensource.org/osd). Third-party code retains its own licenses. Review the [dependency checks, data licenses, and notices](THIRD_PARTY.md) before redistributing the core, TUN helper, or app bundle.
