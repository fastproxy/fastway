# Using Fastway

[Back to the README](../README.md) · [简体中文](guide.zh-CN.md) · [Private gateway](../deploy/private-proxy.en.md)

## Local installer

The app targets macOS 13 and later. On a build Mac, run `./scripts/package-app.sh` in the repository root. The result is a package for the build architecture plus its `.sha256` file. Run `shasum -a 256 -c Fastway-*.pkg.sha256` from `dist/`. The installer places the app in `/Applications`. Quit Fastway and disconnect before upgrading.

The `universal` package runs natively on both Mac architectures. For a smaller package, choose `arm64` on Apple silicon or `x86_64` on Intel. On Apple silicon the Intel-only package runs under Rosetta, which can [slow down the first launch](private-udp-verification.zh-CN.md#新路径直接启动内核).

Building the universal package on Apple silicon requires a macOS SDK with Intel support. To make only the Intel package, replace `universal` with `x86_64` below. That build also needs Rosetta to run the package checks.

```sh
(cd Core && rustup target add x86_64-apple-darwin)
FASTWAY_ARCH=universal ./scripts/package-app.sh
```

The default build signs the app ad hoc and produces an unsigned local package. To sign with your identities, set `SIGNING_IDENTITY` for the app and `INSTALLER_IDENTITY` for the package. [Apple notarization](https://developer.apple.com/documentation/security/notarizing-macos-software-before-distribution) is a separate distribution step. An adjacent checksum checks integrity. Verify the source of an installer independently.

Release builds use the files and hashes listed in [bundle-rules.py](../scripts/bundle-rules.py). Use `FASTWAY_RULES_DIR` for a prefilled cache, `FASTWAY_OFFLINE_BUILD=1` to disable asset downloads, and `CARGO_NET_OFFLINE=true` with a populated Cargo cache. Debug builds bundle rule data only with `FASTWAY_BUNDLE_RULES=1`.

## Choose a profile

| Goal | How to start | Network activity |
| --- | --- | --- |
| Pick a node yourself | Copy the [example](../examples/subscription.example.yaml) outside the repository, replace the URL, and import it | The `select` group has no scheduled latency probes. Subscription refreshes and connectivity checks still run. |
| Compare nodes automatically | Save a subscription URL and refresh interval under **设置** → **订阅管理** | New profiles enable optimized rules, scheduled probes, and eligible site checks. |
| Keep your existing rules | Disconnect and choose **导入配置** to import YAML or JSON | The profile controls providers, groups, and optimizations. |
| Use your own server | Import the `fastway.yaml` produced by the [deployment script](../deploy/private-proxy.en.md) | The script configures one private H2 node and enables website preconnection. Standby requires separate configuration. |

Subscription URLs can contain credentials. Use a trusted HTTPS source. Fastway contacts the provider directly, even while connected. When disconnected, **立即刷新** refreshes only the selected provider. Viewing the cache does not trigger a download. Fastway keeps the previous cache if download or validation fails.

Keep files referenced by relative paths beside the original profile. Fastway stores the imported profile and metadata under `~/Library/Application Support/Fastway/` and resolves local providers against the original directory. Import, editing, and offline refresh share a session lock. Quit other instances if the profile is busy. After an interrupted write, Fastway attempts recovery the next time it obtains the lock.

## Subscription formats and node protocols

Paste a trusted subscription URL under **设置** → **订阅管理** and save it. Click **立即刷新** to see the results under **节点**, or wait until you connect. Fastway detects the format from each response and converts the entries to a common node model. You do not need to select a format or edit the URL parameters.

| Source | What Fastway reads |
| --- | --- |
| Clash, Stash | The `proxies` list in YAML or JSON |
| Surge, Surfboard | The `[Proxy]` section or standalone node lines |
| Quantumult X | The `[server_local]` section or standalone node lines. As in the [official sample](https://github.com/crossutility/Quantumult-X/blob/master/sample.conf), the deprecated `tls13` field does not set the minimum TLS version. |
| Shadowrocket, v2rayN | One share link per line, in plain text or a Base64-encoded list |

Subscriptions supply nodes only. Fastway keeps the groups and rules in your local profile. It ignores scripts and nested subscription references. Use **导入配置** to import local rules.

The table covers **21 node protocols**. Hysteria and Hysteria 2 count separately. TUIC v4 and v5 count as one protocol, as do Snell v1 through v5. The private `fastway-mtls` protocol requires local configuration and is excluded from this count.

| Node protocol | Supported settings |
| --- | --- |
| HTTP, HTTPS, SOCKS5 | Optional username and password. SOCKS5 also supports TLS. |
| SOCKS4, SOCKS4a | SOCKS4 accepts IPv4 destinations. SOCKS4a also sends domain names to the proxy for resolution. Both accept a user ID without a password. |
| HTTP/2 CONNECT, MASQUE, TrustTunnel | `h2-connect` requires HTTP/2. MASQUE uses HTTP/3 CONNECT. TrustTunnel requires a username and password and uses HTTP/2 by default or HTTP/3 with `h3=true`. |
| NaiveProxy | `naive+https` uses HTTP/2 and `naive+quic` uses HTTP/3. Both require a username, password, and the original NaiveProxy padding format. |
| Shadowsocks, ShadowsocksR | Shadowsocks supports common stream ciphers, AEAD, and 2022. Shadowsocks supports simple-obfs in HTTP and TLS modes and v2ray-plugin WebSocket with multiplexing off. [SSR settings](#shadowsocksr) cover 28 ciphers, 14 protocols and 6 obfuscation modes. |
| VMess AEAD, VLESS, Trojan | TCP, TCP with HTTP headers, WebSocket, gRPC, HTTPUpgrade, and XHTTP. VMess accepts `auto`, `aes-128-gcm`, and `chacha20-poly1305` with `alterId` zero or omitted. VLESS supports Reality. Vision requires raw TCP with TLS or Reality. |
| Hysteria, Hysteria 2 | Version 1 uses standard QUIC and requires upload and download rates. Version 2 supports Salamander, Gecko, and port hopping. |
| TUIC | v4 uses a token. v5 uses a UUID and password. Both require a fixed port. |
| AnyTLS | v2 with a separate verified TLS connection per TCP flow. |
| Snell | v1 through v5, one TCP flow per connection. HTTP obfuscation works with all five versions. TLS obfuscation works with v1 through v3. Specify the version explicitly. Surge entries default to v1 and `snell://` links default to v4. |
| Mieru | v3 over TCP, optionally with TLS. Supports a single fixed port, standard handshake, username and password, and one session per connection. Accepts `mierus://` simple links. |
| SSH | Password authentication with a pinned Ed25519 host key or SHA256 fingerprint. Only TCP forwarding is available. |

[Check UDP support](#udp-forwarding) separately for each transport.

Subscriptions are limited to 20 MiB and 16,384 node records. Text records are limited to 64 KiB per line. **设置** shows how many text records were skipped. **节点** marks incompatible nodes as **不支持**. A refresh with no compatible nodes, duplicate names, or an invalidated pin keeps the existing cache. Private standby uses saved indices, so every node record must parse to keep each index pointing at its intended server.

Fastway requires certificate verification for TLS. TLS obfuscation in simple-obfs and Snell only imitates record framing and provides no certificate verification. Subscriptions cannot load device identities, import WireGuard private keys, join a Tailscale network, or launch external programs.

### ShadowsocksR

Use `type: ssr` or an `ssr://` link for a public SSR node. This path carries application TCP. Fastway 0.3.3 accepts the following settings. Match the server's combination exactly. Many peers implement only a subset.

| Field | Values |
| --- | --- |
| `cipher` | `none`, `table`, `rc4`, `rc4-md5-6`, `rc4-md5`, `aes-128-cfb`, `aes-192-cfb`, `aes-256-cfb`, `aes-128-ctr`, `aes-192-ctr`, `aes-256-ctr`, `bf-cfb`, `camellia-128-cfb`, `camellia-192-cfb`, `camellia-256-cfb`, `cast5-cfb`, `des-cfb`, `idea-cfb`, `rc2-cfb`, `seed-cfb`, `salsa20`, `chacha20`, `chacha20-ietf`, `aes-128-gcm`, `aes-192-gcm`, `aes-256-gcm`, `chacha20-ietf-poly1305`, `xchacha20-ietf-poly1305` |
| `protocol` | `origin`, `verify_simple`, `auth_simple`, `auth_sha1`, `auth_sha1_v2`, `auth_sha1_v4`, `auth_aes128_md5`, `auth_aes128_sha1`, `auth_chain_a`, `auth_chain_b`, `auth_chain_c`, `auth_chain_d`, `auth_chain_e`, `auth_chain_f` |
| `obfs` | `plain`, `http_simple`, `http_post`, `http_mix`, `tls1.2_ticket_auth`, `tls1.2_ticket_fastauth` |

The defaults are `origin` and `plain`. Keep the supplied `protocol-param` and `obfs-param` values. The AES authentication and chain variants accept a numeric user ID and secret separated by `:`. A trailing `#seconds` can set the `auth_chain_f` interval. Use a comma-separated host list for HTTP or ticket obfuscation. HTTP modes accept additional headers after `#`, separated by escaped newlines. The host list controls the Host header.

For `verify_simple` and `auth_simple`, Fastway uses the framing of the early SSR reference server by default. If your server expects the original Fastway format, set `protocol-param: fastway-legacy` on that node. That layout uses a different CRC-32 convention and a 2,000-byte payload limit. With `auth_simple`, the server sends its own 12-byte introduction. Fastway selects the layout before connecting. A failed check ends the connection without retrying the request in another format.

These settings preserve access to older servers. `none` leaves the cipher layer unencrypted. Several legacy methods lack authentication. Ticket obfuscation does not validate a TLS certificate. Prefer authenticated encryption when you control both ends. The private gateway's **SSR** option runs inside the paired, mutually authenticated connection.

## Local Clash profiles

1. Disconnect, select **导入配置**, and choose local YAML or JSON. For an offline example, open [this profile](../examples/clash-rules.example.yaml). Replace `127.0.0.1:1081` with a trusted SOCKS5 node before connecting.
2. To apply a trusted [Clash Verge script](https://www.clashverge.dev/guide/script.html) once, check **选择本地 Clash Verge 脚本（仅本次导入）**. Choose a local `.js` and click **运行并预览**. The [example script](../examples/clash-rules.example.js) lets `ExampleVPN` connect directly to `corp.test` and its subdomains. Its other requests and other processes' requests to those domains still hit the original deny rules.
3. Review the group, rule, and direct-route warnings. Confirm to save the result. Cancel to leave your current profile in place. Fastway never runs the script during connection or subscription refresh.

A script receives the full profile, including passwords and provider URLs. Read it before running it. Define synchronous `main(config, profileName)` and return the configuration object. `profileName` is the filename including its extension. Only `rules` and `proxy-groups` may change. The validator blocks new probe URLs, private identity profiles, and standby profiles. Automatic groups without a URL use `cp.cloudflare.com`. Scripts can change which proxy sees your traffic.

The optional JavaScriptCore helper runs in a separate process with a deny-by-default sandbox. File, network, shell, native modules, and asynchronous extensions are unavailable. Isolation failure stops the import. Limits include 20 MiB for the profile, 1 MiB for the script, 2 CPU seconds, and a 5-second alarm. The helper samples memory use against a 256 MiB threshold. Brief overshoots are possible.

### Routing and data files

The importer supports a subset of [Mihomo rules](https://wiki.metacubex.one/config/rules/). Unknown predicates and missing targets stop import. A warning identifies ignored settings such as embedded scripts, external controllers and custom DNS. Test offline with `fastway-core --config examples/clash-rules.example.yaml --check-import`. Use `--asset-dir DIR` when the files live in a different directory.

| Rule | Behavior |
| --- | --- |
| `PROCESS-NAME`, `PROCESS-PATH` | Match the local socket owner's executable or full path, ignoring ASCII case. The `-WILDCARD` variants support `*` and `?`. The `-REGEX` variants use Rust regex syntax and preserve case by default. |
| `NETWORK,tcp`, `NETWORK,udp` | Match the application's traffic. Combine conditions with `AND`, `OR` and `NOT`. |
| `GEOIP,CN`, `GEOIP,private`, `GEOSITE,cn` | Use a local country table, built-in private and reserved ranges, or local domain data. Prefix a country or category with `!` to negate it. The built-in ranges can differ from other clients' private lists. |
| `RULE-SET,internal` | Reference a named [rule provider](https://wiki.metacubex.one/config/rule-providers/). Use `domain`, `ipcidr` or `classical` with YAML or text. MRS supports domain and IP lists. A classical list contains predicates without policy targets or nested providers. |

The core looks up a process only when evaluation reaches its rule. It uses socket and process information for the same user on macOS and Linux. A browser helper, VPN client, or intermediate proxy may own the socket. Unavailable or ambiguous ownership blocks that flow, including within `NOT`. Rules above it can still match. Place narrower exceptions first. Use process matching for routing only. Other executables can share a name.

A hostname that reaches an IP rule can be sent to the local resolver. If a required lookup fails, the flow stops. With `no-resolve`, that rule only tests literal IP destinations. Use it to leave names for a later domain rule or remote resolution. A later direct connection can still require local DNS. TUN virtual DNS retains names for the rule engine.

Release apps include pinned `geoip.dat` and `geosite.dat`. The standalone core needs local files for external categories. Place V2Fly data or `Country.mmdb` (`country.iso_code`) beside the profile. Alternatively set `x-fastway-geoip` and `x-fastway-geosite` to relative paths. Local files take precedence. Live reloads keep the selected local paths. A missing or invalid file leaves the previous rules active. Reconnecting checks the defaults again. Set explicit paths to require those files at every start. Use category-to-list YAML or `category,value` text for small custom databases. Fastway ignores `geox-url` and never fetches geographic databases at runtime.

Use `type: inline` with `payload`, or `type: file` with a relative `path`, to avoid rule downloads. Paths stay below the profile directory and may not traverse symlinks. `type: http` contacts each referenced source directly over the physical network. Use trusted HTTPS sources. Plain HTTP is restricted to literal loopback addresses. Redirects are disabled. A provider can observe your IP and change which destinations match. A missing cache requires a successful first download. Refresh runs every `interval` seconds (default 86,400, bounded to 60–604,800). Failed refreshes retain the last validated data. Disconnect and reconnect after changing remote sources. Limits include 64 providers, 20 MiB per list, and a 128 MiB estimated provider index budget.

## UDP forwarding

Use TUN or a local client that supports [SOCKS5 UDP ASSOCIATE](https://datatracker.ietf.org/doc/html/rfc1928). The HTTP system proxy alone cannot capture arbitrary app UDP. Keep the SOCKS5 TCP association open. The UDP relay binds to loopback and accepts one client endpoint. SOCKS fragmentation is unsupported. Idle UDP flows expire after 60 seconds.

| Route | App UDP support |
| --- | --- |
| `DIRECT` | Uses the current physical network when explicitly selected. |
| SOCKS5, Shadowsocks | Plain SOCKS5 with the relay on the same IP as its control peer. Raw Shadowsocks AEAD or 2022 without plugins. |
| VLESS, VMess, Trojan | Compatible stream transports. VMess and Trojan support raw TCP, WebSocket and HTTPUpgrade. VMess and VLESS can use XUDP. Vision still enforces its UDP/443 policy. |
| Public Hysteria 2, TUIC v4/v5 | The upstream must permit datagrams. TUIC supports native and QUIC stream relay modes. Path MTU and protocol packet limits apply. |
| Paired `fwp-wg` or `fwp-h3` | Set `udp: true`. The WireGuard backend enforces the UDP port list after decryption. MASQUE uses CONNECT-UDP with native QUIC datagrams. Packets above the path limit can be lost. |
| Private `fastway-mtls`, TLS transports | [Enable both ends](../deploy/private-proxy.en.md#forward-app-udp) to send datagrams over the selected authenticated stream, including private Hysteria 2. Multiplexed transports use separate connections for application TCP and UDP. The first datagram requires a new handshake. |
| [Paired WireGuard](../deploy/wireguard-mac/README.md) | Uses its own UDP channel and keys. The TLS gateway port list does not apply. Set `udp: false` on the node or `disable-udp: true` on the group to block application UDP. |
| Other node types, including public SSR | No app UDP. |

The UDP label reports local capability. It cannot confirm that a provider allows the traffic. Set `udp: false` on a node, `override: {udp: false}` on a provider, or [`disable-udp: true`](https://wiki.metacubex.one/config/proxy-groups/) on a group to opt out. A provider cannot re-enable UDP disabled by a node. A disabled group blocks UDP through that group even for a pinned member. To reject all UDP in rule mode, put `NETWORK,udp,REJECT` first.

Unsupported UDP-over-TCP settings and packet encodings block that UDP route. In automatic groups, a TCP-only member can be skipped in favor of an eligible proxy before sending. A selected private gateway with UDP off blocks the datagram. A pin takes priority. UDP never races, retries a sent packet on another path, or falls back to direct because a proxy lacks UDP. Policy changes retire existing flows. The TUN worker uses an MTU of 1,500 bytes, drops IP fragments and discards UDP replies that exceed the MTU.

Hysteria, Hysteria 2, TUIC, and HTTP/3 nodes themselves need outbound UDP. TrustTunnel sends the platform and Fastway app name to the node.

## Choose a private gateway transport

Use `type: fastway-mtls` in a local profile for a [paired gateway](../deploy/private-proxy.en.md). Fastway looks up the device identity by the server's IPv4 address and port. Keep keys outside the profile. A subscription entry with `type: hysteria2` uses the subscription's credentials.

| Setting on the private node | Gateway service | When to use it |
| --- | --- | --- |
| `network: fwp-wg` | Dedicated TCP and UDP port | Use a separate WireGuard device key, authenticated control, and in-place header protection. |
| `network: fwp-h3` | Dedicated UDP port | Use mutual TLS over QUIC, HTTP/3 CONNECT for TCP, and CONNECT-UDP for app datagrams. |
| Omit `network` | TCP 443 | Open a separate HTTP/1.1 CONNECT tunnel for each connection. Older profiles can keep this setting. |
| `network: h2` | Same TCP service | New profiles use H2 to share authenticated connections. Older gateways can negotiate HTTP/1.1. |
| `network: hysteria2` | Separate UDP 443 service | [Test QUIC alongside TCP](../deploy/private-proxy.en.md#test-hysteria-2-alongside-tcp) with the same certificates. Each session carries up to 64 concurrent streams. |

[Pair a privacy gateway](../deploy/privacy.en.md) before importing its local profile. The **服务器** page shows the fixed mode. Change profiles to switch modes. A private connection that fails cannot try another transport, bare WireGuard, or a direct route. The direct mode and explicit `DIRECT` rules still send traffic outside the gateway. Connection details are hidden, including direct flows. Aggregate counters remain available.

The earlier names `privacy-wg` and `privacy-h3` remain valid inputs. The app shows `fwp-wg` and `fwp-h3`. Select strict DNS over TLS for `fwp-wg` at pairing time to protect queries all the way to your resolver. If verification fails, the query fails. Compatible port 53 settings keep their original behavior. The HTTP/3 gateway resolves names with its system resolver. Both modes expose traffic sizes, timing and the gateway IP to observers. See the [browser comparison](fwp-validation.zh-CN.md).

Only the TCP options support [time-limited standby](../deploy/private-proxy.en.md#time-limited-standby). A private Hysteria 2 profile must contain one node and no providers, standby policy, or group fallback. Omit the group to get a manual `select` group with no scheduled probes. Fastway returns an error without retrying over TCP or another node. Explicit `DIRECT` and `REJECT` rules still apply.

For an existing profile, add `network: h2` to the private node. Set `x-fastway-preconnect: false` at the top level to open website tunnels only on demand. Both changes are local. Keep your rules and standby deadline. You do not need to deploy the gateway again.

## Compare private transports

Connect with one local `fastway-mtls` node, `network: h2`, and no providers. Open **服务器** (Server) or press **⌘6**. The page lists client capabilities. Check which [services the gateway runs](../deploy/private-proxy.en.md#add-the-multi-protocol-service) before selecting one. The original 21 options use TLS 1.3 and the paired device identity. [Pair WireGuard](../deploy/wireguard-mac/README.md) to add a public-key authenticated option.

1. Under **性能对比**, hold ⌘ to select H2 and at least one other row. Click **测速所选** to compare them or **全部测速** to test all rows. **对比 H2 与 WireGuard** tests just that pair. Cancel at any time.
2. Compare download and upload rates, first byte latency, jitter, success rate, reuse, and the last failure. **测速历史** keeps the last eight samples per transport on the current network. The separate live counters describe real connections.
3. Choose **手动指定** to pin a transport or choose an automatic mode. Click **应用设置**. Check **新连接** for the choice and **最近协商** after a new private connection succeeds. `network: h2` still describes the profile.
4. Choose **默认 H2** and apply to restore the profile’s negotiation, preconnections, and time-limited standby. Restarting the core also restores this default.

Only new private flows use the new choice. Existing TCP streams can finish. Changing the private transport or selection mode closes its UDP associations. Explicit direct flows stay open. Manual and automatic modes bypass old preconnections, standby, and protocol retries. Routing rules, including explicit direct and reject decisions, still apply. SOCKS4 accepts IPv4 literals only. Choose SOCKS4a for hostnames.

WireGuard uses the current TUN or local proxy and carries TCP and UDP to public IPv4 addresses. Proxied hostnames use IPv4 DNS queries to `1.1.1.1:53` inside WireGuard. Direct routes keep local resolution. Node and group restrictions still apply to application UDP. Reuse counts shared device use, not handshakes. A change of physical network can interrupt existing WireGuard flows. Remove the top-level `x-fastway-wireguard-port` setting and reconnect to disable it.

### Route by traffic

After [pairing WireGuard](../deploy/wireguard-mac/README.md), open **服务器** with **⌘6**. Select **按流量分流** and click **应用设置**. No speed test is required. To keep Chinese and LAN destinations local, use rule mode with [direct rules before the final MATCH](../deploy/wireguard-mac/README.md#pair-the-mac). The classifier only handles traffic that the rules send to the private gateway. Global mode skips direct rules.

| New connection | Transport |
| --- | --- |
| Browsing, recognized AI hosts, IP literals, and ports other than 80 and 443 | H2 |
| Known media hosts such as `*.googlevideo.com` and `*.nflxvideo.net` on ports 80 and 443 | WireGuard |
| Download hosts such as `release-assets.githubusercontent.com` and `dl.google.com` on ports 80 and 443 | WireGuard |
| Another connection to a recently learned download host on the same port | WireGuard |

Fastway sees the destination and byte count. It does not decrypt HTTPS to inspect files. An unrecognized host starts on H2. If one ordinary TCP connection to port 80 or 443 on that host receives 8 MiB, Fastway remembers that exact host and port for 10 minutes. The current transfer stays on H2. Other requests to that host and port can also use WireGuard during that time. Recognized AI hosts such as ChatGPT, Claude, and Gemini never enter this list. The [host list](../Core/src/state/private/traffic.rs) cannot identify every service.

**最近协商** and **最近流量类型** show the protocol and traffic class of the last successful private connection, excluding probes. **近期大流量** indicates that a connection to this host and port reached 8 MiB.

Fastway keeps up to 128 learned entries in memory. Switching policies, clearing the comparison history, or changing networks clears them. Existing TCP streams keep their original transport. UDP permissions still apply. This mode bypasses standby and preconnections and never retries through another protocol. Select **默认 H2** or restart the core to turn it off.

### Automatic modes

| Mode | Ranking |
| --- | --- |
| **智能选择** | 45% throughput, 35% latency, 20% stability |
| **极速优先** | 80% download, 20% upload, relative to the best observed rates |
| **低延迟优先** | Lowest median time to first byte |
| **稳定优先** | Higher success rate and less variation between consecutive latency samples |

The core starts with H2 and updates its choice using a completed comparison from the last 30 minutes. Include H2 and the current transport. An eligible result needs both transfers and at least two successful latency probes. SOCKS4 cannot win. A switch needs a score improvement over 5%. The core rechecks a pending result after the 60-second hold and returns to H2 when the evidence expires. A change of core egress or a detected change in the Mac’s primary IPv4 interface, service, address, or router clears samples, cancels the test, and returns automatic modes to H2. Retest if two networks have the same settings. A manual pin stays in place.

### What a test sends

A comparison runs only when you request one. It uses the chosen private transports in sequence to reach `https://speed.cloudflare.com`. Each row sends three single-byte GETs and one 1 MiB GET to `/__down`, plus a 256 KiB synthetic POST to `/__up`. Payload totals about 2.5 MiB for the pair, 26.25 MiB for 21 rows or 27.5 MiB for all 22 including WireGuard, plus protocol overhead. Only the SOCKS4 test resolves that fixed hostname through the local egress DNS resolver. No browsing data is uploaded.

Each probe has a 15-second limit. First byte timing includes the private dial and HTTPS handshake. Transfer rates use the interval from sending the HTTP request to verifying the response. The test measures the path through the gateway to Cloudflare. It cannot predict access to another site or future network restrictions. To avoid this traffic, leave the speed tests unused. Profile group checks and connection checks have separate settings.

## Connect and disconnect

- **系统代理** covers apps that respect macOS proxy settings. Fastway first checks HTTPS connectivity through the local proxy to `www.gstatic.com` and `cp.cloudflare.com`. At least one must return HTTP 204 before Fastway applies the proxy settings. Disconnecting restores the settings owned by this session. A separate process attempts recovery if the app crashes.
- **TUN 代理** routes TCP, UDP, and DNS for apps that ignore system proxy settings. Installing or upgrading the launchd service requires administrator approval. The root service manages the device, routes and DNS. Its packet worker drops privileges to the session user. Update the service when prompted so the worker and core agree on the flow protocol. Only the installing user at the local console can start a session. Starting directly in TUN mode leaves system proxy settings intact. If you decline authorization when switching to the system proxy, TUN stays active.
- TUN verifies four IPv4 and IPv6 `/1` routes before publishing temporary DNS. It rechecks them every 10 seconds. If the routes fail, the tunnel exits and withdraws its DNS settings. Virtual DNS preserves hostnames for routing. Node connections, provider downloads, and upstream DNS use the physical interface. The worker and core exchange the original socket addresses over a restricted local Unix socket to identify the process.
- Click the selected connection method to disconnect. Closing the window hides the window and Dock icon. The menu bar stays active. Choose **退出 Fastway** to quit. If Fastway reports a restore failure, retry recovery and keep the recovery record.

After quitting the app, use this command to connect once with the saved method. Normal launches still require a manual connection.

```sh
dist/Fastway.app/Contents/MacOS/Fastway --connect
```

### TUN recovery

Open **TUN 事件记录** in the menu bar to see the most recent events, newest first. Fastway stores up to 32 entries in `~/Library/Application Support/Fastway/tun-events.json`. Each entry contains a time, event type and, when applicable, a reason code and attempt number. The file excludes addresses, node names, subscription URLs and raw helper output.

**TUN 自动恢复** is on by default. If an active tunnel loses its routes, DNS or physical network, Fastway releases the old tunnel and waits for its DNS settings to disappear. It keeps the running core, proxy port, routing mode and pinned nodes. Before each attempt it waits 5, 10 or 20 seconds, respectively. Repeated drops share that limit until the tunnel stays healthy for one minute.

Fastway checks the routes and DNS before it tests HTTPS through the new tunnel. It contacts `www.gstatic.com/generate_204` and `cp.cloudflare.com/generate_204` in up to three rounds per attempt. At least one endpoint must return HTTP 204. Turn off **TUN 自动恢复** to skip automatic retries and these extra requests. Choose **取消恢复** to stop the current attempt and disconnect.

While TUN is down, apps can use the underlying network outside Fastway. Existing connections can break. Recovery never switches to the system proxy or prompts for administrator approval. If the core exits, the service needs installation or the retry limit is reached, reconnect manually. Disconnecting or quitting stops recovery.

## Window and menu bar

| Page | Actions |
| --- | --- |
| **连接** · Connection | Switch between rule, global, and direct modes. Open **管理节点** to manage nodes or copy the current local proxy address. |
| **流量** · Traffic | View 30 seconds, one minute, or five minutes of samples. Pausing the chart keeps sampling and forwarding active. |
| **节点** · Nodes | Search the offline cache. Once connected, test latency, measure a single node's download speed, sort, or pin a node with a double-click or Return. |
| **规则** · Rules | Filter by type, target, or keyword. Both views preserve rule order. Copy the filtered results. |
| **设置** · Settings | Manage subscriptions, appearance, and menu bar rates. Clearing the field does not delete a saved subscription. |
| **服务器** · Server | Compare private transports, review recent measurements, and select a mode for new connections. |

Check the protocol and transport under **连接 → 当前线路** (Connection → Current route) or **节点** (Nodes). Hover over the protocol to see `type` and the configured `network`, when present. For example, `type: fastway-mtls` means the client and gateway authenticate each other with certificates. With `network: h2`, the client prefers HTTP/2 and can negotiate HTTP/1.1 with an older gateway. The value `network: hysteria2` selects Hysteria 2. The label describes the configuration. To check what the most recent private connection negotiated, open **服务器** and look for **最近协商**.

Press `⌘1` through `⌘6` to switch pages. Use `⌘F` on the nodes and rules pages. Disconnect before editing a subscription. Changing only the refresh interval preserves the URL. If a provider removes a pinned node or changes it to an unsupported protocol, Fastway rejects the refresh. Choose another node or release the pin, then refresh again.

### Remember a node

Pins normally last for the current connection. In **节点**, double-click a node, then click **记住节点** to keep it for the next connection. You can save one node per group for up to 64 groups and 64 KiB in total. Fastway saves the names and a digest in the local profile metadata. The option applies to individual proxy nodes. It excludes nested groups, built-in actions, global overrides and private gateways.

Fastway checks the source, server, port, protocol and transport settings, including TLS verification, on refresh and before applying system proxy or TUN settings. If a saved node changes, Fastway rejects the live refresh or stops the new connection. With multiple pins, every pin must match. Verify the provider first. While disconnected, **清除固定记录** clears all saved pins after confirmation.

**取消记住** keeps the pin until you disconnect. Selecting a different node or restoring automatic selection clears the saved choice for that group. Importing a profile or setting a subscription address clears all saved pins. Changing only the refresh interval keeps them.

### QUIC BBR

In 0.3.1 the Server page shows UDP ports. After [deploying and verifying the parallel listeners](../deploy/private-proxy.en.md#quic-bbr), set `x-fastway-quic-port: 9443` and `x-fastway-hy2-port: 9444` at the top level of the paired local single-node H2 profile and reconnect. Remove both fields to restore the original ports. TCP and default H2 are unchanged. Successful H3 data transfers refresh the reuse timer. Reuse ends after about 75 seconds of inactivity and can end earlier if the connection closes.

## Read private connection statistics

On **连接**, hover over **主线新建连接** to inspect the last 64 private connection outcomes. Fastway excludes direct traffic and probes. It keeps the results in memory without destination names.

- **成功 8/10** means eight of ten new connection attempts succeeded on the primary route. The other two used standby or failed. Preconnection hits count separately. The median covers successful primary setup through the destination connection and excludes page loading.
- **主线失败** shows TCP, TLS, and CONNECT failures on a TCP gateway. On a private Hysteria 2 gateway, **QUIC** covers session setup and authentication. **目标连接** covers the request after authentication and the gateway's connection to the destination.
- **退避等待** counts requests that waited after repeated failures. A request can wait and still succeed. A successful standby connection still counts as a primary failure. These figures alone cannot identify a network block.

## How Fastway chooses a route

Rule mode evaluates rules in order. Global and direct modes skip the rule table. Direct traffic uses your current network. The nodes page shows the latest latency. A `url-test` group also considers failures and sustained variation over the last five probes. Changes to the network path or node configuration invalidate old measurements.

For TCP, only unpinned `url-test` groups made entirely of nodes with available alternatives can stagger connection attempts. If the first attempt stalls, Fastway can try a different endpoint after 400 ms. A clear failure advances immediately. It tries at most three candidates. Each candidate can learn the destination, but only the winning connection receives application data. Fastway never migrates an established stream or replays a request. A `fallback` group tries candidates in order.

To check a slow download, use **节点** → **下载**, confirm the node name, and choose **下载优先** to compare results. Each confirmed test downloads 1 MiB from `speed.cloudflare.com` over verified HTTPS through that exact node. The rate in MB/s excludes connection setup. The test consumes subscription data, allows one request at a time, and times out after 15 seconds. It never pins a node or tries an alternative. Skip the test to avoid this request. The result reflects one transfer to one host. Lower latency and faster failover cannot raise a node's bandwidth.

### Optimization switches

Place these keys at the top level of a profile to disable all three optimizations. Ordinary automatic groups still run latency probes. Use the example's `select` group for manual selection.

```yaml
x-fastway-optimized: false
x-fastway-mux: false
x-fastway-preconnect: false
```

- A new subscription profile sets `x-fastway-optimized` to `true`. Imported profiles without this field retain their rules. When an `AUTO` group and a final `MATCH,AUTO` rule exist, the optimization inserts direct routes for `.cn` and [selected domains](../Core/src/config.rs) before that rule. Earlier rules win. Private standby profiles skip these additions. [HTTP/2 reuse and domestic direct routing](../deploy/private-proxy.en.md#reuse-connections-and-choose-direct-routes) are independent opt-ins for private profiles. Direct sites use the local network and DNS.
- A new optimized subscription gets a separate **域名策略 · OpenAI / Codex** group for ChatGPT, OpenAI, and related resources. Eligible default checks expect HTTP 200 from `https://chatgpt.com/robots.txt`. Fastway respects custom URLs, nonstandard status expectations, and filters.
- In rule mode, when that automatic group handles both `chatgpt.com` and `openai.com`, Fastway can retest up to four healthy candidates. ChatGPT, Codex, sign-in, and API connections prefer the same primary node. The website and static assets can use a different node based on their own results. Pinning the group stops this extra evaluation.
- Each evaluation can add up to 24 requests without login credentials. These include both sites' `robots.txt`, the public Codex page, and the OpenAI home page. Multiplexing trials can add six small requests and one Codex page download with a 1 MiB validation limit.
- Fastway tests Xray Mux.Cool on eligible VMess and VLESS TCP nodes. The primary can use it after a latency comparison and a full-page check. A pool has at most four streams. The first web page connection stays separate. New connections can use plain, separate streams if the pool fills, slows down, or fails.
- Eligible preconnections start only after a real response. Fastway can hold one spare connection each for `chatgpt.com`, `api.openai.com`, and `openai.com` on port 443. The timing adapts to previous replies. The [private gateway](../deploy/private-proxy.en.md#what-the-gateway-covers) also pauses preconnection for a host when repeated spares expire unused. Idle limits are 10 seconds for VMess and VLESS, 8 for SSR, and 6 for other protocols. Changing networks or route plans discards stale spares. Preconnection reveals a destination to the upstream without sending a page request.

## Remove the TUN service

Disconnect TUN and quit Fastway first. These administrator commands remove the Fastway service and helper. A future TUN session will request installation again.

```sh
sudo launchctl bootout system/com.aiomni.fastway.tun
sudo rm -f /Library/LaunchDaemons/com.aiomni.fastway.tun.plist \
    /Library/PrivilegedHelperTools/com.aiomni.fastway.tun
```
