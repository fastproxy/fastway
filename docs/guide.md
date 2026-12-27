# Using Fastway

[Back to the README](../README.md) · [简体中文](guide.zh-CN.md) · [Private gateway](../deploy/private-proxy.en.md)

## Choose a profile

| Goal | How to start | Network activity |
| --- | --- | --- |
| Pick a node yourself | Copy the [example](../examples/subscription.example.yaml) outside the repository, replace the URL, and import it | The `select` group has no scheduled latency probes. Subscription refreshes and connectivity checks still run. |
| Compare nodes automatically | Save a Clash YAML subscription and refresh interval under **设置** → **订阅管理** | New profiles enable optimized rules, scheduled probes, and eligible site checks. |
| Keep your existing rules | Disconnect and choose **导入配置** to import YAML or JSON | The profile controls providers, groups, and optimizations. |
| Use your own server | Import the `fastway.yaml` produced by the [deployment script](../deploy/private-proxy.en.md) | The generated profile uses one private node with preconnection enabled. Standby requires separate configuration. |

Subscription URLs can contain credentials. Use a trusted HTTPS source. Fastway contacts the provider directly, even while connected. When disconnected, **立即刷新** refreshes only the selected provider. Viewing the cache does not trigger a download. Fastway keeps the previous cache if download or validation fails.

Keep files referenced by relative paths beside the original profile. Fastway stores the imported profile and metadata under `~/Library/Application Support/Fastway/` and resolves local providers against the original directory. Import, editing, and offline refresh share a session lock. Quit other instances if the profile is busy. After an interrupted write, Fastway attempts recovery the next time it obtains the lock.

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

Press `⌘1` through `⌘5` to switch pages. Use `⌘F` on the nodes and rules pages. Disconnect before editing a subscription. Changing only the refresh interval preserves the URL. If a provider removes a pinned node or changes it to an unsupported protocol, Fastway rejects the refresh. Choose another node or release the pin, then refresh again.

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
