# Using Fastway

[Back to the README](../README.md) · [简体中文](guide.zh-CN.md) · [Private gateway](../deploy/private-proxy.en.md)

## Choose a profile

| Goal | How to start | Network activity |
| --- | --- | --- |
| Pick a node yourself | Copy the [example](../examples/subscription.example.yaml) outside the repository, replace the URL, and import it | The `select` group has no scheduled latency probes. Subscription refreshes and connectivity checks still run. |
| Compare nodes automatically | Save a subscription URL and refresh interval under **设置** → **订阅管理** | New profiles enable optimized rules, scheduled probes, and eligible site checks. |
| Keep your existing rules | Disconnect and choose **导入配置** to import YAML or JSON | The profile controls providers, groups, and optimizations. |
| Use your own server | Import the `fastway.yaml` produced by the [deployment script](../deploy/private-proxy.en.md) | The generated profile uses one private node with preconnection enabled. Standby requires separate configuration. |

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
| Shadowsocks, ShadowsocksR | Common stream ciphers, AEAD, and Shadowsocks 2022. Shadowsocks supports simple-obfs in HTTP and TLS modes and v2ray-plugin WebSocket with multiplexing off. |
| VMess AEAD, VLESS, Trojan | TCP, TCP with HTTP headers, WebSocket, gRPC, HTTPUpgrade, and XHTTP. VMess accepts `auto`, `aes-128-gcm`, and `chacha20-poly1305` with `alterId` zero or omitted. VLESS supports Reality. Vision requires raw TCP with TLS or Reality. |
| Hysteria, Hysteria 2 | Version 1 uses standard QUIC and requires upload and download rates. Version 2 supports Salamander, Gecko, and port hopping. |
| TUIC | v4 uses a token. v5 uses a UUID and password. Both require a fixed port. |
| AnyTLS | v2 with a separate verified TLS connection per TCP flow. |
| Snell | v1 through v5, one TCP flow per connection. HTTP obfuscation works with all five versions. TLS obfuscation works with v1 through v3. Specify the version explicitly. Surge entries default to v1 and `snell://` links default to v4. |
| Mieru | v3 over TCP, optionally with TLS. Supports a single fixed port, standard handshake, username and password, and one session per connection. Accepts `mierus://` simple links. |
| SSH | Password authentication with a pinned Ed25519 host key or SHA256 fingerprint. Only TCP forwarding is available. |

Fastway forwards TCP application traffic only. Hysteria, Hysteria 2, TUIC, and HTTP/3 nodes require outbound UDP. On networks that block UDP, pin a node that uses TCP to reach the upstream. TrustTunnel sends the platform and Fastway app name to the node.

Subscriptions are limited to 20 MiB and 16,384 node records. Text records are limited to 64 KiB per line. **设置** shows how many text records were skipped. **节点** marks incompatible nodes as **不支持**. A refresh with no compatible nodes, duplicate names, or an invalidated pin keeps the existing cache. Private standby uses saved indices, so every node record must parse to keep each index pointing at its intended server.

Fastway requires certificate verification for TLS. TLS obfuscation in simple-obfs and Snell only imitates record framing and provides no certificate verification. Subscriptions cannot load device identities, import WireGuard private keys, join a Tailscale network, or launch external programs.

## Choose a private gateway transport

Use `type: fastway-mtls` in a local profile for a [paired gateway](../deploy/private-proxy.en.md). Fastway looks up the device identity by the server's IPv4 address and port. Keep keys outside the profile. A subscription entry with `type: hysteria2` uses the subscription's credentials.

| Setting on the private node | Gateway service | When to use it |
| --- | --- | --- |
| Omit `network` | TCP 443 | The generated profile opens a separate HTTP/1.1 CONNECT tunnel for each connection. |
| `network: h2` | Same TCP service | Share an authenticated connection across requests. An older gateway can negotiate HTTP/1.1. |
| `network: hysteria2` | Separate UDP 443 service | [Test QUIC alongside TCP](../deploy/private-proxy.en.md#test-hysteria-2-alongside-tcp) with the same certificates. Each session carries up to 64 concurrent TCP streams. |

Only the TCP options support [time-limited standby](../deploy/private-proxy.en.md#time-limited-standby). A private Hysteria 2 profile must contain one node and no providers, standby policy, or group fallback. Omit the group to get a manual `select` group with no scheduled probes. Fastway returns an error without retrying over TCP or another node. Explicit `DIRECT` and `REJECT` rules still apply.

## Compare private transports

Connect with one local `fastway-mtls` node, `network: h2`, and no providers. Open **服务器** (Server) or press **⌘6**. The page lists client capabilities. Check which [services the gateway runs](../deploy/private-proxy.en.md#add-the-multi-protocol-service) before selecting one. All choices use TLS 1.3 and the paired device identity.

1. Under **性能对比**, hold ⌘ to select H2 and at least one other row. Click **测速所选** to compare them or **全部测速** to test all 21 rows. Cancel at any time.
2. Compare download and upload rates, first byte latency, jitter, success rate, reuse, and the last failure. **测速历史** keeps the last eight samples per transport on the current network. The separate live counters describe real connections.
3. Choose **手动指定** to pin a transport or choose an automatic mode. Click **应用设置**. Check **新连接** for the choice and **最近协商** after a new private connection succeeds. `network: h2` still describes the profile.
4. Choose **默认 H2** and apply to restore the profile’s negotiation, preconnections, and time-limited standby. Restarting the core also restores this default.

Only new private flows use the new choice. Existing streams can finish. Manual and automatic modes bypass old preconnections, standby, and protocol retries. Routing rules, including explicit direct and reject decisions, still apply. SOCKS4 accepts IPv4 literals only. Choose SOCKS4a for hostnames.

### Automatic modes

| Mode | Ranking |
| --- | --- |
| **智能选择** | 45% throughput, 35% latency, 20% stability |
| **极速优先** | 80% download, 20% upload, relative to the best observed rates |
| **低延迟优先** | Lowest median time to first byte |
| **稳定优先** | Higher success rate and less variation between consecutive latency samples |

The core starts with H2 and updates its choice using a completed comparison from the last 30 minutes. Include H2 and the current transport. An eligible result needs both transfers and at least two successful latency probes. SOCKS4 cannot win. A switch needs a score improvement over 5%. The core rechecks a pending result after the 60-second hold and returns to H2 when the evidence expires. A change of core egress or a detected change in the Mac’s primary IPv4 interface, service, address, or router clears samples, cancels the test, and returns automatic modes to H2. Retest if two networks have the same settings. A manual pin stays in place.

### What a test sends

A comparison runs only when you request one. It uses the chosen private transports in sequence to reach `https://speed.cloudflare.com`. Each row sends three single-byte GETs and one 1 MiB GET to `/__down`, plus a 256 KiB synthetic POST to `/__up`. A full run transfers about 26.25 MiB of payload plus protocol overhead. Only the SOCKS4 test resolves that fixed hostname through the local egress DNS resolver. No browsing data is uploaded.

Each probe has a 15-second limit. First byte timing includes the private dial and HTTPS handshake. Transfer rates use the interval from sending the HTTP request to verifying the response. The test measures the path through the gateway to Cloudflare. It cannot predict access to another site or future network restrictions. To avoid this traffic, leave the speed tests unused. Profile group checks and connection checks have separate settings.

## Connect and disconnect

- **系统代理** covers apps that respect macOS proxy settings. Fastway first checks HTTPS connectivity through the local proxy to `www.gstatic.com` and `cp.cloudflare.com`. At least one must return HTTP 204 before Fastway applies the proxy settings. Disconnecting restores the settings owned by this session. A separate process attempts recovery if the app crashes.
- **TUN 代理** routes TCP and DNS for apps that ignore system proxy settings. Installing the launchd service requires administrator approval. Only the installing user at the local console can start a session. Starting directly in TUN mode leaves system proxy settings intact. If you decline authorization when switching to the system proxy, TUN stays active.
- TUN verifies four IPv4 and IPv6 `/1` routes before publishing temporary DNS. It rechecks them every 10 seconds. If the routes fail, the tunnel exits and withdraws its DNS settings. Virtual DNS preserves hostnames for routing. Node connections, provider downloads, and upstream DNS use the physical interface. General UDP and QUIC forwarding are outside the tunnel's scope.
- Click the selected connection method to disconnect. Closing the window hides the window and Dock icon. The menu bar stays active. Choose **退出 Fastway** to quit. If Fastway reports a restore failure, retry recovery and keep the recovery record.

After quitting the app, use this command to connect once with the saved method. Normal launches still require a manual connection.

```sh
dist/Fastway.app/Contents/MacOS/Fastway --connect
```

## Window and menu bar

| Page | Actions |
| --- | --- |
| **连接** · Connection | Switch between rule, global, and direct modes. Open **管理节点** to manage nodes or copy the current local proxy address. |
| **流量** · Traffic | View 30 seconds, one minute, or five minutes of samples. Pausing the chart keeps sampling and forwarding active. |
| **节点** · Nodes | Search the offline cache. Once connected, test latency, cancel tests, sort, or pin a node with a double-click or Return. |
| **规则** · Rules | Filter by type, target, or keyword. Both views preserve rule order. Copy the filtered results. |
| **设置** · Settings | Manage subscriptions, appearance, and menu bar rates. Clearing the field does not delete a saved subscription. |
| **服务器** · Server | Compare private transports, review recent measurements, and select a mode for new connections. |

Check the protocol and transport under **连接 → 当前线路** (Connection → Current route) or **节点** (Nodes). Hover over the protocol to see `type` and the configured `network`, when present. For example, `type: fastway-mtls` means the client and gateway authenticate each other with certificates. With `network: h2`, the client prefers HTTP/2 and can negotiate HTTP/1.1 with an older gateway. The value `network: hysteria2` selects Hysteria 2. The label describes the configuration. To check what the most recent private connection negotiated, open **服务器** and look for **最近协商**.

Press `⌘1` through `⌘6` to switch pages. Use `⌘F` on the nodes and rules pages. Disconnect before editing a subscription. Changing only the refresh interval preserves the URL. If a provider removes a pinned node or changes it to an unsupported protocol, Fastway rejects the refresh. Choose another node or release the pin, then refresh again.

## Read private connection statistics

On **连接**, hover over **主线新建连接** to inspect the last 64 private connection outcomes. Fastway excludes direct traffic and probes. It keeps the results in memory without destination names.

- **成功 8/10** means eight of ten new connection attempts succeeded on the primary route. The other two used standby or failed. Preconnection hits count separately. The median covers successful primary setup through the destination connection and excludes page loading.
- **主线失败** shows TCP, TLS, and CONNECT failures on a TCP gateway. On a private Hysteria 2 gateway, **QUIC** covers session setup and authentication. **目标连接** covers the request after authentication and the gateway's connection to the destination.
- **退避等待** counts requests that waited after repeated failures. A request can wait and still succeed. A successful standby connection still counts as a primary failure. These figures alone cannot identify a network block.

## How Fastway chooses a route

Rule mode evaluates rules in order. Global and direct modes skip the rule table. Direct traffic uses your current network. The nodes page shows the latest latency. A `url-test` group also considers failures and sustained variation over the last five probes. Changes to the network path or node configuration invalidate old measurements.

Only unpinned `url-test` groups made entirely of nodes with available alternatives can stagger connection attempts. If the first attempt stalls, Fastway can try a different endpoint after 400 ms. A clear failure advances immediately. It tries at most three candidates. Each candidate can learn the destination, but only the winning connection receives application data. Fastway never migrates an established stream or replays a request. A `fallback` group tries candidates in order.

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
