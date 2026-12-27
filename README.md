<img src="docs/fastway.png" align="right" width="88" alt="">

# Fastway

English · [简体中文](README.zh-CN.md) · [User guide](docs/guide.md) · [Private gateway](deploy/private-proxy.en.md) · [Benchmarks](docs/benchmarks.md)

Fastway is a native macOS proxy client built with Swift 6 and AppKit. Its Rust core also runs on Linux. Use the macOS system proxy, route TCP and DNS through TUN, or run the core as a local HTTP, CONNECT, and SOCKS5 proxy.

Bring your own nodes or run the optional Linux gateway. Fastway focuses on **fast connection setup and network security**. You can choose which nodes may see a destination, pin a route, and decide whether a private connection may use standby.

## Performance

| Workload | Observed result | Why it changes |
| --- | --- | --- |
| Primary proxy accepts TCP but stalls on CONNECT | Median time to a response fell from **6.00 s to 405 ms** between 0.2.3 and 0.2.10 | Eligible automatic groups start a second connection after 400 ms. A healthy primary needed no backup. |
| Polling 200 nodes, 6 groups, and 20,001 rules | **1,050,428 bytes** for a full snapshot, **136 bytes** for an unchanged update | The app reuses the node catalog and rules until their revisions change. |
| Testing the same 200 nodes across 1, 3, or 6 groups | **200 probes** per round in each case | Groups share probes when the node, request, expected status, and network path match. |

These are local release-build measurements on a Mac with Apple silicon. The first test used six rounds per version. The other tests ran five times. They measure failover and local overhead. Internet throughput depends on the network and upstream. See [results, ranges, and reproduction steps](docs/benchmarks.md).

Linux can use `splice` for direct SOCKS5 TCP relays. Encrypted paths keep their protocol handlers. On eligible routes, Fastway also tests multiplexing and prepares short-lived connections after real replies. [Review the extra requests and disable individual optimizations](docs/guide.md#optimization-switches).

For a [private gateway](deploy/private-proxy.en.md#reuse-connections-and-choose-direct-routes), add `network: h2` to the node to share authenticated connections. The separate profile option `x-fastway-domestic-direct: true` routes listed Chinese domains directly in rule mode. Both are opt-in. The overview shows primary failures by stage and how many requests waited after repeated network failures. These counts use real requests and require no extra probes.

## Network security and limits

- **Control the exit.** The [manual profile](examples/subscription.example.yaml) has no automatic direct route or scheduled group probes. A new subscription created in the app enables optimizations that can route selected domains directly. Review **规则** before relying on a route.
- **Know who sees the destination.** An automatic group can try up to three candidates. Each can learn the destination. Only the winner receives application data. Fastway does not replay requests. Pin a trusted node to keep a group on one route.
- **Verify both peers.** The optional private gateway requires mutual TLS 1.3. The client checks the server IP against its certificate and stores private keys outside the profile. The gateway accepts public IPv4 destinations on TCP ports 80 and 443. Certificate failures and authenticated CONNECT denials do not trigger [optional standby](deploy/private-proxy.en.md#time-limited-standby).
- **Keep local data private.** The mixed proxy listens on `127.0.0.1`. Other local processes can use it. The TCP control API requires a token. Never publish subscriptions, profiles, keys, caches, or raw connection logs.

Fastway cannot guarantee anonymity or prevent IP blocks, rate limits, or account suspension. Follow the network and service rules that apply to you. Use HTTPS to the destination. A proxy can still observe destination metadata. Apps can bypass system proxy settings, and disconnecting can restore direct access.

## Build and connect

### macOS

Use macOS 15 or later, Swift 6, and rustup. The Rust crates pin 1.100.0. The first build needs access to Cargo dependencies and GitHub. Run these commands at the repository root.

```sh
./scripts/build-app.sh release
open dist/Fastway.app
```

The script builds the app, core, recovery helper, and TUN helper. It uses ad hoc signing by default. The interface is in Simplified Chinese.

1. In **设置** → **订阅管理**, save a trusted Clash YAML subscription URL. Alternatively, choose **导入配置** to import a YAML or JSON profile.
2. On **连接**, choose **系统代理** for apps that use macOS proxy settings. Choose **TUN 代理** for TCP and DNS routing across apps. The first TUN installation needs administrator approval.
3. Check the current route and local port. Choose **节点** to test or pin a node. Click the active connection method to disconnect. Closing the window leaves Fastway in the menu bar.

General UDP and QUIC forwarding are unsupported. See the [guide](docs/guide.md) for routing, subscription refresh, recovery, and TUN removal.

### Standalone core

On Linux or macOS, build the core and validate the example offline.

```sh
(cd Core && cargo build --release --locked)
Core/target/release/fastway-core --config examples/subscription.example.yaml --check
```

Copy the example to `~/.config/fastway/config.yaml` outside the checkout. Replace the placeholder URL with a trusted HTTPS subscription that returns a `proxies` list. Restrict the file to your account. Then start the core.

```sh
Core/target/release/fastway-core --config "$HOME/.config/fastway/config.yaml"
```

The example listens on `127.0.0.1:7890`. The macOS app allocates its own port. An offline check does not download providers or test reachability. Fastway supports a subset of Clash configurations. See [Linux ARM64 and network monitoring](deploy/linux.md) for cross-compilation and the optional migration tools.

## Development

Run the [local checks](AGENTS.md#verify-the-change) and [performance tests](docs/benchmarks.md) from the repository root. [CI](.github/workflows/verify.yml) covers macOS, Linux, and ARM64 cross-builds. Use synthetic data in reports and pull requests.

## License

Original Fastway material is source-available under [MIT + No Claude 1.0](LICENSE) (`LicenseRef-MITNC-1.0`). Its recipient restrictions fall outside the [Open Source Definition](https://opensource.org/osd). Third-party code retains its own licenses. Review the [GPL distribution conflict and dependency notices](THIRD_PARTY.md) before redistributing the core, TUN helper, or app bundle.
