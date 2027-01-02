<img src="docs/fastway.png" align="right" width="88" alt="">

# Fastway

English · [简体中文](README.zh-CN.md) · [User guide](docs/guide.md) · [Private gateway](deploy/private-proxy.en.md) · [Benchmarks](docs/benchmarks.md)

Fastway routes traffic through subscription nodes or a gateway you operate. The Android VPN and Mac clients share a Rust core that also runs on Linux. Choose which apps enter the tunnel, then decide which nodes may see each destination.

**On Mac**, the [SwiftUI client](#start-on-macos) brings subscriptions, route details and company VPN into one app for Apple silicon on macOS 26 or later. Disconnect and fully quit the old app before upgrading. Existing profiles stay in place.

**On Android and Mac**, a [dual-stack private gateway](deploy/private-proxy.en.md#dual-stack) can accept connections over IPv4 or IPv6. Entry and exit addresses are independent. An IPv4 client can reach an IPv6-only site by name through a gateway with IPv6 connectivity.

**Check your route before upgrading.** In rule mode, standard Android subscriptions now send connections to mainland China IPs and selected WeChat domains directly over the device network, even if you turned this off in 0.2.4. Those destinations can see your network’s public IP. A pinned proxy only handles traffic routed to its group. To use the proxy for new VPN connections, select **全局** (global) or [define your own rules](docs/guide.md#check-a-phone-connection).

| Device | Start here | Traffic entry point |
| --- | --- | --- |
| Android 13+ on ARM64 | [Build the APK](Android/README.md#build) · [Connect](#start-on-android) | Android VPN with per-app selection |
| Apple silicon, macOS 26+ | [SwiftUI client](#start-on-macos) | System proxy or TUN, plus optional [company VPN](#connect-to-a-company-vpn) |
| Linux | [Standalone core](deploy/linux.md) · [Private gateway](deploy/private-proxy.en.md) | Local HTTP and SOCKS proxy or a paired server |

## Start on Android

1. Use an ARM64 phone running Android 13 or later. Verify the APK signer before installing. [Build instructions](Android/README.md#build) cover the debug APK and the unsigned release output.
2. Tap **添加订阅** and save a trusted HTTPS URL. Fastway fetches nodes immediately. For a local YAML or JSON file, tap **导入配置** and review the preview before replacing the profile.
3. In **设置 → 应用分流**, choose which apps enter the VPN. Tap **连接** and approve the system prompt. Check the selected node under **节点** and inspect a new connection under **流量**.

The default covers all apps except Fastway. Excluded apps and provider refreshes use the device network. [Check DNS, recovery and URL visibility](Android/README.md#profiles-and-traffic-scope).

For a server you operate, disconnect and [pair the phone](Android/README.md#private-gateway) separately. The gateway can use IPv4 or IPv6 independently on each side. This mode forwards TCP to public IPv4 and IPv6 destinations on ports 80 and 443. Use a compatible subscription or imported profile for application UDP.

## Start on macOS

Use an Apple silicon Mac running macOS 26 or later. Install Xcode 27, Python 3 and rustup. Build the [SwiftUI client](docs/macos-client.zh-CN.md) from the repository root. The first release build downloads dependencies and pinned rule data.

```sh
brew install xcodegen
./scripts/build-app.sh release
open dist/Fastway.app
```

1. In **Overview**, choose **Add Subscription** and save a trusted HTTPS address, or press **⌘O** to import local YAML or JSON. Press **⌘,** and select **Subscription** to manage sources, routing policy and refresh intervals.
2. In **Overview**, choose **System Proxy** for apps that honor macOS proxy settings or **TUN** for TCP, UDP and DNS across apps. Click **Connect**. Installing or updating the TUN service requires administrator approval.
3. Check **Route Details** and the local port. Use **⌘K** to connect or disconnect. To keep the connection running when you quit to the menu bar, change **Settings → General → Run Mode**.

The app supports English, Simplified Chinese and Traditional Chinese. Shortcuts, Control Center and Focus use the main app’s session. Under **Settings → Network**, you can turn off [automatic TUN recovery and its extra connectivity checks](docs/guide.md#tun-recovery).

Disconnect and quit Fastway before upgrading. The SwiftUI app keeps the existing profile directory. See [installation and offline builds](docs/guide.md#local-installer), [isolated Debug setup](docs/macos-client.zh-CN.md#71-启动和本地验证) or [run the standalone core](deploy/linux.md#build-the-standalone-core).

## Connect to a company VPN

These steps use the macOS SwiftUI client. Android does not include OpenConnect.

Use this with an IT-approved Cisco AnyConnect SSL VPN that permits split tunneling. Install OpenConnect separately. While Fastway is disconnected, press **⌘6** and save the gateway, certificates and approved destinations. Connect the system proxy or TUN, then sign in under **Company VPN**.

**Which traffic is protected?** Fastway blocks matching requests it receives while the VPN is offline. It does not send them to a subscription or private gateway. Apps that bypass Fastway fall outside this protection. Disconnecting Fastway ends enforcement. [Check routing, DNS and login requirements](docs/guide.md#company-vpn).

## Who receives a connection?

For destinations outside the company list, rules decide which group can handle a destination in rule mode. A manual pin overrides automatic selection within the group.

| Goal | Choose | What happens on failure |
| --- | --- | --- |
| Choose the node yourself | [`select`](examples/subscription.example.yaml) | No scheduled group probes. Change the selection yourself. |
| Limit disclosure to one chosen node per new TCP connection | [`adaptive`](examples/adaptive.example.yaml) | A failed probe or two consecutive network setup failures exclude the node. The current request can fail. A successful probe can restore eligibility. |
| Try another eligible node during setup | `url-test` | Up to three candidates can see the destination. Only the winner receives application data. |

Add another source under **Settings → Subscription → Add Subscription**. Each source refreshes independently. Choose **Routing Policy → Adaptive** for a standard subscription profile. If every automatic candidate is excluded, forwarding stops. [Read how probes, real connections and download rates affect selection](docs/guide.md#multiple-subscriptions-and-adaptive-routing).

For [two gateways and two subscriptions](examples/multiple-gateways.example.yaml), pair each gateway separately. Keep private and subscription nodes in separate adaptive groups. The example sends `work-b.example.com` to VPS-B and `downloads.example.com` to the subscription group. All other destinations use the private group. Replace the sample addresses, URLs and rules in a private copy.

## Subscription formats and 21 node protocols

Fastway detects common Clash, Surge, Shadowrocket, Stash, Quantumult X, v2rayN and Surfboard feeds. Refreshes import nodes into a common model and preserve local rules. [Check protocol options and limits](docs/guide.md#subscription-formats-and-node-protocols).

| Node protocols | Connection details |
| --- | --- |
| Hysteria, Hysteria 2, TUIC v4/v5 | All three use QUIC. TUIC v4 uses a token and v5 uses a UUID and password. |
| AnyTLS v2, Snell v1–v5, Mieru v3 | Each TCP flow uses a separate connection. |
| Shadowsocks, ShadowsocksR | Shadowsocks also supports simple-obfs and the WebSocket mode of v2ray-plugin. [SSR over TCP](docs/guide.md#shadowsocksr) supports 28 ciphers, 14 protocols and 6 obfuscation modes. |
| VMess, VLESS, Trojan | Transports include WebSocket, gRPC, HTTPUpgrade, and XHTTP. VLESS supports Reality and the Vision flow. |
| SSH | Pin the server's Ed25519 host key or its SHA256 fingerprint. |
| HTTP, HTTPS, SOCKS4, SOCKS4a, SOCKS5 | SOCKS4 requires an IPv4 address. SOCKS4a can send the hostname to the proxy for resolution. |
| HTTP/2 CONNECT, MASQUE, TrustTunnel, NaiveProxy | MASQUE uses HTTP/3. TrustTunnel and NaiveProxy support HTTP/2 and HTTP/3. |

Check **Nodes** for application UDP support. QUIC to a node alone does not establish that it can forward UDP. Use [TUN or SOCKS5 UDP ASSOCIATE](docs/guide.md#udp-forwarding).

## Run a private gateway

The server can serve different client capabilities. The following transport and UDP controls apply to the Mac. [Android pairing](Android/README.md#private-gateway) has a narrower destination policy.

- [Pair a device](deploy/private-proxy.en.md#first-deployment) with `fastway-server`. The generated H2 profile reuses TLS 1.3 connections with mutual authentication. A private node without `network` uses HTTP/1.1.
- [Preview one Linux service with several workers](deploy/private-proxy.en.md#run-one-service-with-multiple-workers). Management runs locally or over SSH. For [application UDP](deploy/private-proxy.en.md#forward-app-udp), enable `udp: true` on the node and allow destination ports on the gateway.
- For a single paired H2 node, [compare transports](docs/guide.md#compare-private-transports) or [pair native WireGuard](deploy/wireguard-mac/README.md). The dedicated [`fwp-wg` and `fwp-h3` profiles](deploy/privacy.en.md) use separate listeners and stop on private path failure. Keep the `fwp-wg` backend off the public network.

## Performance under load

For large profiles, [measure startup, control latency and memory](docs/benchmarks.md#startup-control-requests-and-socket-memory) separately. A faster status refresh does not establish higher forwarding throughput.

**Android bulk transfers.** In [nine rounds on an Android 16 emulator](docs/benchmarks.md#android-023-on-a-local-vpn), median throughput through a local HTTP CONNECT node rose from 788 to 2,078 Mbps for a 128 MiB download and from 882 to 2,412 Mbps for a 64 MiB upload between 0.2.2 and 0.2.3. Each version completed 2,682 timed requests without errors. Sequential 4 KiB downloads showed no clear gain. With the sender capped at 40 Mbps and the screen off, both versions delivered about 39.5 Mbps.

**Mac TUN latency.** The same TCP change had little effect on short echoes. Across [120 paired rounds](docs/benchmarks.md#packet-worker-comparison-for-android-023), the median TCP p50 was 29.50 µs before and 29.54 µs after. These local tests measure different workloads. Neither predicts Internet speed or phone battery life.

The results below cover local proxy and paired gateway workloads. They do not measure Android or company VPN throughput. Check which peers received a destination along with the time and failure count.

[When probes passed but CONNECT failed](docs/benchmarks.md#when-probes-pass-but-real-connections-fail), `adaptive` failed twice and sent the remaining 22 requests only to the backup. `url-test` completed all 24 requests and disclosed each destination to both nodes.

| Workload | Observed result | Why it changes |
| --- | --- | --- |
| [12 concurrent private H2 tunnels](docs/benchmarks.md#concurrent-private-h2-tunnels) at 120 ms simulated RTT | Median time to the last 1 KiB echo fell from **407.32 ms to 274.91 ms** | The updated pool used one authenticated gateway connection instead of two in all seven rounds. At seven tunnels the results were similar. |
| Primary proxy accepts TCP but stalls on CONNECT | Median time to a response fell from **6.00 s to 405 ms** between 0.2.3 and 0.2.10 | Eligible automatic groups start a second connection after 400 ms. A healthy primary needed no backup. |
| Polling 200 nodes, 6 groups, and 20,001 rules | **1,050,428 bytes** for a full snapshot, **136 bytes** for an unchanged update | The app reuses the node catalog and rules until their revisions change. |
| Testing the same 200 nodes across 1, 3, or 6 groups | **200 probes** per round in each case | Groups share probes when the node, request, expected status, and network path match. |

These are controlled measurements. [Methods and ranges](docs/benchmarks.md) distinguish simulated latency, local work and live network tests.

## Network exposure

| Action | Network request | How to limit it |
| --- | --- | --- |
| Enable the system proxy | HTTPS checks through the proxy to `www.gstatic.com` and `cp.cloudflare.com` | At least one must return 204 before settings change. |
| Schedule group probes | The default target is `cp.cloudflare.com/generate_204`. Optimized profiles can include site checks. | Inspect each group's URL or use a manual `select` group. |
| Confirm **Test Download** | 1 MiB from `speed.cloudflare.com` through the chosen node | Leave the test unconfirmed to skip it. |
| Check for a new SwiftUI client | `latest.json` from `github.com` at most once a day, with hourly retries after a failure | Turn off **Check for updates automatically** under **Settings → Advanced**. |

Subscriptions refresh directly. Probes and optional optimizations generate traffic. [Review destinations and switches](docs/guide.md#optimization-switches) before connecting. Other local processes can use the loopback proxy. Apps that ignore system proxy settings or run during a TUN outage may connect directly. Use HTTPS and keep keys, subscription URLs and raw logs private. Fastway cannot guarantee anonymity or prevent account or IP blocks.

[Build and test](AGENTS.md) · [Documentation index](docs/README.md) · [Release tags](docs/releases.zh-CN.md)

## License

Original Fastway material is source-available under [MIT + No Claude 1.0](LICENSE) (`LicenseRef-MITNC-1.0`). Its recipient restrictions fall outside the [Open Source Definition](https://opensource.org/osd). Third-party code retains its own licenses. Review the [dependency checks, data licenses, and notices](THIRD_PARTY.md) before redistributing the core, TUN helper, or app bundle.
