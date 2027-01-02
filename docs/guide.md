# Configure and troubleshoot Fastway

[Back to the README](../README.md) · [简体中文](guide.zh-CN.md) · [Private gateway](../deploy/private-proxy.en.md)

## Android or Mac?

| Task | Android | Mac |
| --- | --- | --- |
| Start forwarding | Approve the system VPN. [Select apps](../Android/README.md#profiles-and-traffic-scope) before connecting. | Choose the system proxy or TUN. |
| Import local rules | Preview one self-contained file up to 8 MiB. Use inline rules or remote rule sets. | [Import local files and optional scripts](#local-clash-profiles). |
| Choose a gateway | [Pair one device](../Android/README.md#private-gateway) separately from the subscription profile. | [Combine paired gateways](#route-gateways-and-subscriptions-separately) using distinct node names. |
| Diagnose UDP | In profile mode, check the route, group and outbound. Private mode blocks app UDP. | Check [UDP eligibility](#udp-forwarding) and the configured gateway ports. |
| Recover from an interruption | [Automatic recovery](../Android/README.md#profiles-and-traffic-scope) starts off. Revoking VPN permission can restore direct access. | Review the [TUN recovery log](#tun-recovery). |

### Check a phone connection

First check the app, then the destination. In **设置 → 应用分流 → 选择应用**, **仅选中** sends only checked apps into the VPN. **排除选中** leaves them outside it. Disconnect before saving a change and reconnect before testing.

| What you see | What it means | What to check |
| --- | --- | --- |
| No entry for the new request | The app may be outside the VPN | Clear the search and check its package against the saved mode. |
| `DIRECT` despite a remembered node | The connection entered the VPN and matched a direct rule | Inspect the matching suffix or GeoIP rule. A pin controls a group only after routing selects it. |
| The same policy after importing YAML | The mobile core recognizes the standard profile by its content | Use an explicit rule list for custom routing. To disable the other optimized additions too, set `x-fastway-optimized: false`. |
| Adding a source fails before download | The required GeoIP data may be missing or invalid | Verify the installation and bundled data before retrying. Keep the previous profile. |

1. Compare one included app with one excluded app. Only included traffic appears in Fastway. Check **流量** for the actual route and matched rule.
2. If a domain rule misses, check whether the app resolves names itself or uses encrypted DNS. In rule mode, standard subscriptions [route literal mainland China IPs and selected WeChat domains directly](../Android/README.md#changes-in-build-7). Check a new connection for `GEOIP` or `DOMAIN-SUFFIX` and a `DIRECT` route. Use global mode or explicit rules to change that behavior.
3. If a provider changes a pinned node, check the refresh result before clearing the cache. [Subscription management](../Android/README.md#connect-a-subscription) describes how to release a pin.

### Set up the SwiftUI client

Fastway applies your saved company targets to traffic that reaches the running core. Decide which apps use Fastway first. Then choose where each request should go.

1. [Choose a local profile or subscription](#choose-a-profile).
2. If your organization permits it, [save company targets](#company-vpn) while disconnected.
3. [Start TUN or the system proxy](#connect-and-disconnect). Sign in to the VPN separately.
4. Check a fresh connection before [changing group policies](#how-fastway-chooses-a-route).

## When a TCP transfer ends

**If the Android notification stops showing a rate**, wake the phone and check whether the VPN is still active. With speed display enabled, sampling resumes on wake. A gap longer than 2.5 seconds resets the chart history. Check the byte totals and the receiving node to verify a transfer across that gap.

**If a large transfer pauses**, the receiver may have closed its TCP window. Android VPN and Mac TUN allow up to 64 KiB of unacknowledged data, subject to the receiver’s window. A zero window pauses sending until the peer allows more data. [Compare bulk and rate-limited transfers](benchmarks.md#android-023-on-a-local-vpn) before changing nodes.

These cases apply to the Android VPN and macOS TUN packet worker. A TCP connection has two directions. When one peer finishes sending, the other can still send data. This is a half-close.

| What you observe | What the relay does |
| --- | --- |
| The app finishes an upload and waits for a reply | Keeps the receive direction open. An orderly close lets buffered upload data drain. |
| The receiver pauses and later accepts more bytes | Respects the advertised receive window and resumes when space is available. |
| One direction has closed and data still arrives | Restarts the 60-second idle timer on each transfer. |
| A half-closed connection has no data for 60 seconds | Releases that connection. This timer does not limit a fully open connection or the VPN session. |
| The app resets a connection while the upstream is silent | Stops the waiting relay. No retry or change of node is needed. |

If the entire VPN drops, check the [Android recovery setting](../Android/README.md#profiles-and-traffic-scope) or [Mac TUN events](#tun-recovery). For one stalled transfer, check the app and the receiving peer before restarting the VPN. The [packet tests](benchmarks.md#tun-packet-worker) reproduce the difference without changing system routes.

## Check the route before adding traffic

| Question | Where to look | What to do |
| --- | --- | --- |
| Which source supplied the node? | **Settings → Subscription** | Select the provider and check its refresh result. Two providers can publish the same display name. |
| Why does a slow node still win? | **Nodes** | Check for a manual pin, the group's policy and its tolerance. Release a pin to resume automatic selection. |
| Why did the connection fail after a good probe? | [Adaptive selection](#selection-and-recovery) | A probe checks its own URL. Test a new connection after the next successful probe. |
| Can the node carry a call? | [UDP forwarding](#udp-forwarding) | Check the ingress, route, node and gateway ports separately. |
| Why did the exit IP change? | **Route Details**, rules and **TUN History** | Check explicit direct routes, standby and any gap in tunnel coverage. Pause sensitive traffic until the expected route returns. |

## Choose a profile

| Goal | How to start | Network activity |
| --- | --- | --- |
| Pick a node yourself | Copy the [example](../examples/subscription.example.yaml) outside the repository, replace the URL, and import it | The `select` group has no scheduled latency probes. Subscription refreshes and connectivity checks still run. |
| Compare nodes automatically | Save a subscription URL and refresh interval under **Settings** → **Subscription** | New profiles enable optimized rules, scheduled probes, and eligible site checks. |
| Keep your existing rules | Disconnect and choose **Import Configuration** to import YAML or JSON | The profile controls providers, groups, and optimizations. |
| Use your own server | Import the `fastway.yaml` generated by [`fastway-server profile`](../deploy/private-proxy.en.md#first-deployment) | The profile contains one private H2 node and enables website preconnection. Standby requires separate configuration. |

Subscription URLs can contain credentials. Use a trusted HTTPS source. Fastway contacts the provider directly, even while connected. When disconnected, **Refresh Now** refreshes only the selected provider. Viewing the cache does not trigger a download. Fastway keeps the previous cache if download or validation fails.

Keep files referenced by relative paths beside the original profile. Fastway stores the imported profile and metadata under `~/Library/Application Support/Fastway/` and resolves local providers against the original directory. Import, editing, and offline refresh share a session lock. Quit other instances if the profile is busy. After an interrupted write, Fastway attempts recovery the next time it obtains the lock.

## Connect and disconnect

- **System Proxy** covers apps that respect macOS proxy settings. Fastway first checks HTTPS connectivity through the local proxy to `www.gstatic.com` and `cp.cloudflare.com`. At least one must return HTTP 204 before Fastway applies the proxy settings. Disconnecting restores the settings owned by this session. A separate process attempts recovery if the app crashes.
- **TUN** routes TCP, UDP, and DNS for apps that ignore system proxy settings. Installing or upgrading the launchd service requires administrator approval. The root service manages the device, routes and DNS. Its packet worker drops privileges to the session user. Update the service when prompted so the worker and core agree on the flow protocol. Only the installing user at the local console can start a session. Starting directly in TUN mode leaves system proxy settings intact. If you decline authorization when switching to the system proxy, TUN stays active.
- TUN verifies four IPv4 and IPv6 `/1` routes before publishing temporary DNS. It rechecks them every 10 seconds. If the routes fail, the tunnel exits and withdraws its DNS settings. Virtual DNS preserves hostnames for routing. Node connections, provider downloads, and upstream DNS use the physical interface. The worker and core exchange the original socket addresses over a restricted local Unix socket to identify the process.
- Click **Connect** or **Disconnect** in **Overview**, or press **⌘K**. If you set **Settings → General → Run Mode** to stay in the menu bar, **⌘Q** keeps the connection active. Use **⌥⌘Q** to quit completely. If Fastway reports a restore failure, retry recovery and keep the recovery record.

After quitting the app, use this command to connect once with the saved method. Normal launches still require a manual connection.

```sh
dist/Fastway.app/Contents/MacOS/Fastway --connect
```

### TUN recovery

Open **TUN History** in the menu bar to see the most recent events, newest first. Fastway stores up to 32 entries in `~/Library/Application Support/Fastway/tun-events.json`. Each entry contains a time, event type and, when applicable, a reason code and attempt number. The file excludes addresses, node names, subscription URLs and raw helper output.

**Automatically Recover TUN** is on by default. If an active tunnel loses its routes, DNS or physical network, Fastway releases the old tunnel and waits for its DNS settings to disappear. It keeps the running core, proxy port, routing mode and pinned nodes. Before each attempt it waits 5, 10 or 20 seconds, respectively. Repeated drops share that limit until the tunnel stays healthy for one minute.

Fastway checks the routes and DNS before it tests HTTPS through the new tunnel. It contacts `www.gstatic.com/generate_204` and `cp.cloudflare.com/generate_204` in up to three rounds per attempt. At least one endpoint must return HTTP 204. Turn off **Automatically Recover TUN** to skip automatic retries and these extra requests. Choose **Cancel Recovery** to stop the current attempt and disconnect.

While TUN is down, apps can use the underlying network outside Fastway. Existing connections can break. Recovery never switches to the system proxy or prompts for administrator approval. If the core exits, the service needs installation or the retry limit is reached, reconnect manually. Disconnecting or quitting stops recovery.

## Company VPN

Use this option if your IT team permits OpenConnect and split tunneling with Cisco AnyConnect SSL VPN. Ask IT for the HTTPS gateway, the server CA in PEM format, a client identity in P12 or PFX format, and the approved domain suffixes and IPv4 networks. This login does not support IKEv2, browser SSO, interactive second prompts or device posture checks.

### Prepare the local configuration

| Field | Accepted input |
| --- | --- |
| Gateway | HTTPS URL with an optional port and path. Leave out credentials, queries and fragments. |
| Certificates | PEM CA file (`.pem`, `.crt` or `.cer`) and a client identity (`.p12` or `.pfx`). Keep both at their saved paths. |
| Company targets | 1–64 lowercase domain suffixes or IPv4 networks. The encoded list must fit in 4,096 bytes. Use a network address with a prefix from `/1` to `/32`. |

For example, `corp.example.com` includes `wiki.corp.example.com`. A request to a literal address needs a matching range such as `10.42.0.0/16`. Use `10.42.0.8/32` for just that host. Ask IT which targets to enter. Do not send a list of real company targets in a support request.

### Save, connect and test

1. Install [OpenConnect](https://www.infradead.org/openconnect/manual.html) with `brew install openconnect`. Fastway also checks `~/Library/Application Support/Fastway/Tools/openconnect` if it cannot find a standard installation. OpenConnect runs as your user. Fastway does not bundle it.
2. With Fastway disconnected, keep your existing proxy profile and open **Company VPN** with **⌘6**. Enter the full gateway address, such as `https://vpn.example.com/team`. Enter a username and authentication group if required. Select the CA and client files.
3. Enter **Company destinations**, for example `corp.example.com, 10.42.0.0/16`. Use up to 64 lowercase suffixes or IPv4 networks. A suffix includes the domain itself and its subdomains. Use `/32` for one IP. Click **Save Settings**.
4. Press **⌘1** to open **Overview**, choose **TUN** or **System Proxy**, and click **Connect**. You can also start the saved mode from the **Company VPN** page. Enabling TUN for the first time may require administrator approval.
5. Press **⌘6** and check the current mode. Enter the certificate passphrase and account password in their separate fields as needed. Click **Connect Company VPN**. Check for **Company VPN connected** on this page or in the menu bar. Try one internal site and one site that normally uses your proxy.
6. Click **Disconnect Company VPN** to keep TUN or the system proxy running. To switch between the two modes, disconnect the company VPN first and sign in again after switching. To release the protected destinations, disconnect Fastway and choose **Remove Settings**.

Fastway stores the settings and file paths in `company-vpn.json` beside the profile. Keep both certificate files in place. Passwords travel through private pipes for this login only. Fastway never starts VPN authentication from a subscription or reconnects it on app launch.

### Where a matching request goes

| Condition | Result while Fastway is running |
| --- | --- |
| VPN offline or authentication fails | Block the request. Ordinary proxy failure policies do not take over. |
| VPN connected, global or direct mode | Matching traffic uses the company tunnel. Selecting `REJECT` in the global group still blocks it. |
| Rule mode, explicit rejection or conflicting specific `DIRECT` | Block the request. A final `MATCH,DIRECT` alone does not override the company list. |
| Group has `disable-udp` | Block matching UDP. A TCP-only proxy node alone does not prevent company UDP. |
| No company match | Use the ordinary proxy profile, including its explicit direct rules. |

### DNS and physical network changes

**TUN mode** uses Fastway's virtual DNS to preserve the requested name. The core resolves matching names inside the VPN. OpenConnect reaches the gateway through a temporary SOCKS5 listener on loopback. It uses separate credentials for each login and accepts only the configured gateway host and port. Gateway DNS and TCP use the physical interface directly. The outer connection uses TLS with DTLS disabled. When the gateway requests a key update, OpenConnect can reconnect to that gateway within the same session without resubmitting the account password. If the gateway redirects to a different host or port, ask IT for the final gateway address.

**System proxy mode** lets OpenConnect contact the gateway directly. For apps with their own proxy settings, use an HTTP proxy or SOCKS5 with remote DNS. In either mode, OpenConnect verifies the gateway using the selected CA and makes no additional changes to macOS routes or DNS.

Only requests that reach Fastway are covered. Apps can bypass the system proxy, use their own DNS or follow more specific local routes outside TUN. IP ranges match literal addresses. List both suffixes and ranges when apps use both. If TUN recovers on a different physical network, Fastway ends the previous VPN session. Sign in again after TUN recovers.

Company connections carry IPv4 TCP and UDP. Use TUN or SOCKS5 UDP ASSOCIATE for application datagrams.

### Diagnose a connection without exposing internal names

Fastway includes VPN transfers in traffic totals and omits company destinations from the local `/connections` response. Fastway resolves protected names only through the VPN's first usable IPv4 DNS server. If you see **Company VPN connected without DNS**, the gateway supplied no usable IPv4 DNS server. You can still reach listed IP addresses.

The gateway must assign IPv4 and an MTU between 1280 and 9000. If login fails, verify the CA, gateway name, group and both passwords with IT. Use the official client if your company requires it.

If you see **Network changed. Sign in again.**, wait for the physical connection to stabilize and sign in again. For a support report, include only the mode, the status text and whether a name or an IP failed. Omit `company-vpn.json`, certificate files, addresses and credentials.

## Multiple subscriptions and adaptive routing

1. Disconnect and open **Settings → Subscription**. Choose **Add Subscription** to enter the URL and interval. Check the destination group before adding each additional source. Different URLs from the same service can coexist. The editor rejects duplicate URLs.
2. In a standard subscription profile, choose **Adaptive** under **Routing Policy** for all sources. Switch back to **Speed Test** to allow eligible `url-test` groups to stagger dials again. Both choices preserve rules, remembered nodes and refresh intervals. For a custom layout, specify each group's `type` and `use` in YAML.
3. Connect and open **Nodes**. Look for the primary, a separate bulk route when available, and temporarily excluded nodes. A manual pin overrides automatic choices, even after a failed probe. Release the pin to resume automatic selection. To remove a subscription from a standard profile, clear saved pins first and leave at least one source.

Each provider has its own `interval` in seconds, from 60 to 86,400, defaulting to 3,600. The app takes minutes. The running core refreshes at most four providers concurrently. For temporary network failures and selected server errors, retries follow after 15, 30, 60 and 120 seconds, each capped at the regular interval. The regular schedule then resumes. Invalid content, updates that would break a pin, and HTTP errors with `Retry-After` skip the accelerated retries. Other sources continue on schedule. Unchanged nodes keep their measurements and exclusions.

### Route gateways and subscriptions separately

Copy the [two-subscription profile](../examples/adaptive.example.yaml) or the [two-gateway and two-subscription profile](../examples/multiple-gateways.example.yaml) outside the repository and replace the example addresses and ports. The second profile sends `work-b.example.com` to VPS-B and `downloads.example.com` to the public subscription group. All other targets stay in the private group. Edit these rules to fit your destinations. Different connections can use different protocols at the same time. Each connection uses a single path.

Pair each VPS separately. Private nodes use `type: fastway-mtls`. Keep the paired primary IP address in `server` and the primary port in `port`. To add another protocol, first check the [auxiliary listener](../deploy/private-proxy.en.md#add-the-multi-protocol-service). Give each path its own node name, set `network` and `x-fastway-transport-port`, and add it to the private group. The auxiliary port must differ from the primary port. For H2 and H3 on one VPS, only the H3 node needs the auxiliary port.

| Listener | Supported `network` values |
| --- | --- |
| Primary TCP | `h2` (prefer HTTP/2), `tcp` (HTTP/1.1). Omit `x-fastway-transport-port` for both. |
| Auxiliary TCP | `anytls`, `vless`, `trojan`, `ss`, `naive`, `trusttunnel`, `socks5`, `socks4a`, `socks4`, `vmess`, `ssr`, `snell`, `mieru`, `ssh` |
| Auxiliary QUIC | `h3`, `hysteria`, `tuic`, `tuic4` |

All these paths use the local device identity. SOCKS4 requires an IPv4 target, so a hostname probe fails. Application UDP still needs node opt-in and an allowed gateway destination port. Adaptive groups cannot nest or mix private gateways with ordinary nodes. Omit the empty fallback or use `empty-fallback: REJECT`. Keep single-gateway comparisons, top-level listener overrides, WireGuard, privacy modes, private Hysteria 2 and time-limited standby in separate profiles.

**Check the local identities before testing traffic.** The sample IPs belong to a documentation range. Running `--check` on the unchanged multi-gateway example can report `invalid Fastway mTLS endpoint or identity`. Supply your own paired endpoints and keep their keys outside the profile. A successful offline check validates local inputs. It does not prove reachability.

| New destination in the sample | Rule result | If the path is unavailable |
| --- | --- | --- |
| `work-b.example.com` | VPS-B directly by name | Inspect VPS-B. The rule bypasses the private group's choice. |
| `downloads.example.com` | `Public` | Check both provider refreshes. The empty group rejects traffic. |
| Any other domain | `Private` | Check each pairing and the most recent probes. No subscription node joins this group. |

### Selection and recovery

- **Probes.** Group `interval` is independent of provider refresh. It defaults to 300 seconds, with a range of 60 to 86,400. The default target is `https://cp.cloudflare.com/generate_204`. Set `url` and `expected-status` to customize it. Optimized subscriptions keep the special OpenAI probe described below. Adaptive groups skip extra site checks, speculative connections and automatic download tests. Use `select` to stop a group's scheduled probes.
- **Primary.** Measured paths take priority. Selection considers latency, failures and variation over the last five probes together with actual TCP setup times. The current path stays selected within `tolerance`, which defaults to 40 ms. Without measurements, configuration order wins.
- **Bulk traffic.** The core uses the existing destination name, port and byte counts. It does not decrypt content or rewrite domains using `sniffer`. For public hostnames on ports 80 and 443 it measures the first 8 MiB of a real download. Known media and download hosts use the fastest measured eligible path. So do new connections to the same hostname and port for ten minutes after a large transfer. Recognized AI destinations stay on the primary. The core remembers up to 128 download targets in memory per group. Each new sample contributes 25% to the smoothed setup time or download rate. Each estimate expires after 30 minutes without a sample.
- **Failures.** A failed latest probe or two consecutive network setup failures exclude a path from automatic selection. Probing continues. A new successful probe can restore the path. The core never sends a failed request to another node, replays data or silently switches to direct. New choices affect future connections. If all paths fail, wait for recovery or intervene manually. Explicit routing rules still take precedence in rule mode.

When probes pass but real connections keep failing, the first two requests may fail. If you want a second attempt for the same request and trust all candidates, use `url-test` for ordinary subscriptions. [Compare the two policies during an outage](benchmarks.md#when-probes-pass-but-real-connections-fail).

The standalone core accepts `--add-subscription MINUTES`, `--remove-subscription NAME`, `--set-auto-policy adaptive` and `--set-auto-policy url-test` with `--config PATH`. Pass the new URL on standard input. Edits emit the full profile on standard output. Keep it private and avoid redirecting it over the input file. For multiple subscriptions on the same origin, edit one explicitly with `--provider NAME`.

## How Fastway chooses a route

| Policy | Decision for a new TCP connection | Destination disclosure |
| --- | --- | --- |
| `select` | Use the selected member. | The chosen path. |
| `adaptive` | Choose one eligible path. Exclude failed paths until a successful probe. | One node per attempt. A later connection can choose another node. |
| `url-test` | Compare probe results and stagger eligible dials. | Up to three candidate nodes. |
| `fallback` | Follow the configured order. | Each attempted node can see the target. |

Rule mode evaluates rules in order. Global and direct modes skip the rule table. Direct traffic uses your current network. The nodes page shows the latest latency. A `url-test` group also considers failures and sustained variation over the last five probes. Changes to the network path or node configuration invalidate old measurements.

For TCP, only unpinned `url-test` groups made entirely of nodes with available alternatives can stagger connection attempts. If the first attempt stalls, Fastway can try a different endpoint after 400 ms. A clear failure advances immediately. It tries at most three candidates. A private gateway among the candidates disables staggered dials. Private certificate errors and authenticated CONNECT denials end the attempt. Each candidate can learn the destination, but only the winning connection receives application data. Fastway never migrates an established stream or replays a request. A `fallback` group tries candidates in order.

In **Nodes**, select a row and click **Test Download** in the inspector. Confirm the node name, then click the **Download** column heading to sort the results. Each confirmed test downloads 1 MiB from `speed.cloudflare.com` over verified HTTPS through that exact node. The rate in MB/s excludes connection setup. The test consumes subscription data, allows one request at a time, and times out after 15 seconds. It never pins a node or tries an alternative. Skip the test to avoid this request. The result reflects one transfer to one host. Lower latency and faster failover cannot raise a node's bandwidth.

### Optimization switches

Place these keys at the top level of a profile to disable all three optimizations. Ordinary automatic groups still run latency probes. Use the example's `select` group for manual selection.

```yaml
x-fastway-optimized: false
x-fastway-mux: false
x-fastway-preconnect: false
```

- A new subscription profile sets `x-fastway-optimized` to `true`. Imported profiles without this field retain their rules. When an `AUTO` group and a final `MATCH,AUTO` rule exist, the optimization inserts direct routes for `.cn` and [selected domains](../Core/src/config.rs) before that rule. Earlier rules win. Private standby profiles skip these additions. [HTTP/2 reuse and domestic direct routing](../deploy/private-proxy.en.md#reuse-connections-and-choose-direct-routes) are independent opt-ins for private profiles. Direct sites use the local network and DNS.
- A new optimized subscription gets a separate **域名策略 · OpenAI / Codex** group for ChatGPT, OpenAI, and related resources. Eligible default checks expect HTTP 200 from `https://chatgpt.com/robots.txt`. Fastway respects custom URLs, nonstandard status expectations, and filters.
- In rule mode, when that `url-test` group handles both `chatgpt.com` and `openai.com`, Fastway can retest up to four healthy candidates. ChatGPT, Codex, sign-in, and API connections prefer the same primary node. The website and static assets can use a different node based on their own results. Pinning the group stops this extra evaluation.
- Each evaluation can add up to 24 requests without login credentials. These include both sites' `robots.txt`, the public Codex page, and the OpenAI home page. Multiplexing trials can add six small requests and one Codex page download with a 1 MiB validation limit.
- Fastway tests Xray Mux.Cool on eligible VMess and VLESS TCP nodes. The primary can use it after a latency comparison and a full-page check. A pool has at most four streams. The first web page connection stays separate. New connections can use plain, separate streams if the pool fills, slows down, or fails.
- Eligible preconnections start only after a real response. Fastway can hold one spare connection each for `chatgpt.com`, `api.openai.com`, and `openai.com` on port 443. The timing adapts to previous replies. The [private gateway](../deploy/private-proxy.en.md#what-the-gateway-covers) also pauses preconnection for a host when repeated spares expire unused. Idle limits are 10 seconds for VMess and VLESS, 8 for SSR, and 6 for other protocols. Changing networks or route plans discards stale spares. Preconnection reveals a destination to the upstream without sending a page request.

## Window and menu bar

| Page | Actions |
| --- | --- |
| **Overview** | Switch between rule, global, and direct modes. Choose a node or copy the local proxy address. |
| **Traffic** | View 30 seconds, one minute, or five minutes of samples. Pausing the chart keeps sampling and forwarding active. |
| **Nodes** | Search the offline cache. Once connected, test latency, measure a single node's download speed, sort, or pin a node with a double-click or Return. |
| **Rules** | Filter by type, target, or keyword. Both views preserve rule order. Copy the filtered results. |
| **Settings** | Manage subscriptions, appearance, and menu bar rates. Clearing the field does not delete a saved subscription. |
| **Private Server** | Compare private transports, review recent measurements, and select a mode for new connections. |
| **Company VPN** | Choose company destinations, sign in with OpenConnect or disconnect the VPN. |

Check the protocol and transport under **Overview → Route Details** or **Nodes**. Hover over the protocol to see `type` and the configured `network`, when present. For example, `type: fastway-mtls` means the client and gateway authenticate each other with certificates. With `network: h2`, the client prefers HTTP/2 and can negotiate HTTP/1.1 with an older gateway. The value `network: hysteria2` selects Hysteria 2. The label describes the configuration. To check what the most recent private connection negotiated, open **Private Server** and look for **Last Negotiated**.

Press `⌘1` through `⌘6` to switch pages and `⌘,` for Settings. Use `⌘F` on the nodes and rules pages. Disconnect before editing a subscription. Changing only the refresh interval preserves the URL. If a provider removes a pinned node or changes it to an unsupported protocol, Fastway rejects the refresh. Choose another node or release the pin, then refresh again.

### Remember a node

Pins normally last for the current connection. In **Nodes**, double-click a node, then enable **Remember on reconnect** in the inspector to keep it for the next connection. You can save one node per group for up to 64 groups and 64 KiB in total. Fastway saves the names and a digest in the local profile metadata. The option applies to individual proxy nodes. It excludes nested groups, built-in actions, global overrides and private gateways.

Fastway checks the source, server, port, protocol and transport settings, including TLS verification, on refresh and before applying system proxy or TUN settings. If a saved node changes, Fastway rejects the live refresh or stops the new connection. With multiple pins, every pin must match. Verify the provider first. While disconnected, **Clear Selections** clears all saved pins after confirmation.

Turning off **Remember on reconnect** keeps the pin until you disconnect. Selecting a different node or restoring automatic selection clears the saved choice for that group. Importing a profile or replacing a subscription address clears all saved pins. Adding a source, switching the routing policy or changing only the refresh interval keeps them.

### QUIC BBR

The Server page shows UDP ports. After [deploying and verifying the parallel listeners](../deploy/private-proxy.en.md#quic-bbr), set `x-fastway-quic-port: 9443` and `x-fastway-hy2-port: 9444` at the top level of the paired local single-node H2 profile and reconnect. Remove both fields to restore the original ports. TCP and default H2 are unchanged. Successful H3 data transfers refresh the reuse timer. Reuse ends after about 75 seconds of inactivity and can end earlier if the connection closes.

## Subscription formats and node protocols

Paste a trusted subscription URL under **Settings** → **Subscription** and save it. Click **Refresh Now** to see the results under **Nodes**, or wait until you connect. Fastway detects the format from each response and converts the entries to a common node model. You do not need to select a format or edit the URL parameters.

| Source | What Fastway reads |
| --- | --- |
| Clash, Stash | The `proxies` list in YAML or JSON |
| Surge, Surfboard | The `[Proxy]` section or standalone node lines |
| Quantumult X | The `[server_local]` section or standalone node lines. As in the [official sample](https://github.com/crossutility/Quantumult-X/blob/master/sample.conf), the deprecated `tls13` field does not set the minimum TLS version. |
| Shadowrocket, v2rayN | One share link per line, in plain text or a Base64-encoded list |

Subscriptions supply nodes only. Fastway keeps the groups and rules in your local profile. It ignores scripts and nested subscription references. Use **Import Configuration** to import local rules.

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

Subscriptions are limited to 20 MiB and 16,384 node records. Text records are limited to 64 KiB per line. **Settings** shows how many text records were skipped. **Nodes** marks incompatible nodes as **Unsupported**. A refresh with no compatible nodes, duplicate names, or an invalidated pin keeps the existing cache. Private standby uses saved indices, so every node record must parse to keep each index pointing at its intended server.

Fastway requires certificate verification for TLS. TLS obfuscation in simple-obfs and Snell only imitates record framing and provides no certificate verification. Subscriptions cannot load device identities, import WireGuard private keys, join a Tailscale network, or launch external programs.

### ShadowsocksR

Use `type: ssr` or an `ssr://` link for a public SSR node. This path carries application TCP. Fastway accepts the following settings. Match the server's combination exactly. Many peers implement only a subset.

| Field | Values |
| --- | --- |
| `cipher` | `none`, `table`, `rc4`, `rc4-md5-6`, `rc4-md5`, `aes-128-cfb`, `aes-192-cfb`, `aes-256-cfb`, `aes-128-ctr`, `aes-192-ctr`, `aes-256-ctr`, `bf-cfb`, `camellia-128-cfb`, `camellia-192-cfb`, `camellia-256-cfb`, `cast5-cfb`, `des-cfb`, `idea-cfb`, `rc2-cfb`, `seed-cfb`, `salsa20`, `chacha20`, `chacha20-ietf`, `aes-128-gcm`, `aes-192-gcm`, `aes-256-gcm`, `chacha20-ietf-poly1305`, `xchacha20-ietf-poly1305` |
| `protocol` | `origin`, `verify_simple`, `auth_simple`, `auth_sha1`, `auth_sha1_v2`, `auth_sha1_v4`, `auth_aes128_md5`, `auth_aes128_sha1`, `auth_chain_a`, `auth_chain_b`, `auth_chain_c`, `auth_chain_d`, `auth_chain_e`, `auth_chain_f` |
| `obfs` | `plain`, `http_simple`, `http_post`, `http_mix`, `tls1.2_ticket_auth`, `tls1.2_ticket_fastauth` |

The defaults are `origin` and `plain`. Keep the supplied `protocol-param` and `obfs-param` values. The AES authentication and chain variants accept a numeric user ID and secret separated by `:`. A trailing `#seconds` can set the `auth_chain_f` interval. Use a comma-separated host list for HTTP or ticket obfuscation. HTTP modes accept additional headers after `#`, separated by escaped newlines. The host list controls the Host header.

For `verify_simple` and `auth_simple`, Fastway uses the framing of the early SSR reference server by default. If your server expects the original Fastway format, set `protocol-param: fastway-legacy` on that node. That layout uses a different CRC-32 convention and a 2,000-byte payload limit. With `auth_simple`, the server sends its own 12-byte introduction. Fastway selects the layout before connecting. A failed check ends the connection without retrying the request in another format.

These settings preserve access to older servers. `none` leaves the cipher layer unencrypted. Several legacy methods lack authentication. Ticket obfuscation does not validate a TLS certificate. Prefer authenticated encryption when you control both ends. The private gateway's **SSR** option runs inside the paired, mutually authenticated connection.

## Local Clash profiles

1. Disconnect, select **Import Configuration**, and choose local YAML or JSON. For an offline example, open [this profile](../examples/clash-rules.example.yaml). Replace `127.0.0.1:1081` with a trusted SOCKS5 node before connecting.
2. To apply a trusted [Clash Verge script](https://www.clashverge.dev/guide/script.html) once, check **Choose a local script for this import**. Choose a local `.js` and click **Run and Preview**. The [example script](../examples/clash-rules.example.js) lets `ExampleVPN` connect directly to `corp.test` and its subdomains. Its other requests and other processes' requests to those domains still hit the original deny rules.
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

| What you want | What to configure |
| --- | --- |
| Reach an IPv6-only site over an existing IPv4 gateway connection | Check IPv6 egress on the gateway and send the hostname. Keep the existing entry and certificate. |
| Reach the same gateway over either IP family | Pair both addresses on one certificate. A delayed handshake can start another attempt after 250 ms. Remove `x-fastway-alternate-ip` to pin the entry. |
| Route traffic to different servers | Configure separate nodes with their own identities and check the selected group. |

An entry change can alter the path without changing the selected node. The gateway chooses the destination address separately. A service that restricts access by source IP may see either public exit address.

For several VPS endpoints, use [one node per path](#route-gateways-and-subscriptions-separately). For one H2 gateway, use the transport controls below. Keep [dedicated privacy modes](../deploy/privacy.en.md) in their own profiles. A subscription cannot create a device pairing.

Use `type: fastway-mtls` in a local profile for a [paired gateway](../deploy/private-proxy.en.md). Fastway looks up the device identity by the primary IPv4 or IPv6 address and port. To enable [dual stack](../deploy/private-proxy.en.md#dual-stack), add the other address of the same gateway. Fastway chooses an authenticated connection before sending the destination. Keep keys outside the profile. A subscription entry with `type: hysteria2` uses the subscription's credentials.

| Setting on the private node | Gateway service | When to use it |
| --- | --- | --- |
| `network: fwp-wg` | Dedicated TCP and UDP port | Use a separate WireGuard device key, authenticated control, and in-place header protection. |
| `network: fwp-h3` | Dedicated UDP port | Use mutual TLS over QUIC, HTTP/3 CONNECT for TCP, and CONNECT-UDP for app datagrams. |
| Omit `network` | TCP 443 | Open a separate HTTP/1.1 CONNECT tunnel for each connection. Older profiles can keep this setting. |
| `network: h2` | Same TCP service | New profiles use H2 to share authenticated connections. Older gateways can negotiate HTTP/1.1. |
| `network: hysteria2` | Separate UDP 443 service | [Test QUIC alongside TCP](../deploy/private-proxy.en.md#test-hysteria-2-alongside-tcp) with the same certificates. Each session carries up to 64 concurrent streams. |

[Pair a privacy gateway](../deploy/privacy.en.md) before importing its local profile. The **Private Server** page shows the fixed mode. Change profiles to switch modes. A private connection that fails cannot try another transport, bare WireGuard, or a direct route. The direct mode and explicit `DIRECT` rules still send traffic outside the gateway. Connection details are hidden, including direct flows. Aggregate counters remain available.

The earlier names `privacy-wg` and `privacy-h3` remain valid inputs. The app shows `fwp-wg` and `fwp-h3`. Select strict DNS over TLS for `fwp-wg` at pairing time to protect queries all the way to your resolver. If verification fails, the query fails. Compatible port 53 settings keep their original behavior. The HTTP/3 gateway resolves names with its system resolver. Both modes expose traffic sizes, timing and the gateway IP to observers. See the [browser comparison](fwp-validation.zh-CN.md).

Only the TCP options support [time-limited standby](../deploy/private-proxy.en.md#time-limited-standby). A private Hysteria 2 profile must contain one node and no providers, standby policy, or group fallback. Omit the group to get a manual `select` group with no scheduled probes. Fastway returns an error without retrying over TCP or another node. Explicit `DIRECT` and `REJECT` rules still apply.

For an existing profile, add `network: h2` to the private node. Set `x-fastway-preconnect: false` at the top level to open website tunnels only on demand. Both changes are local. Keep your rules and standby deadline. You do not need to deploy the gateway again.

## Compare private transports

Connect with one local `fastway-mtls` node, `network: h2`, and no providers. Open **Private Server** or press **⌘5**. The page lists client capabilities. Check which [listeners the gateway runs](../deploy/private-proxy.en.md#add-the-multi-protocol-service) before selecting one. [One systemd service](../deploy/private-proxy.en.md#run-one-service-with-multiple-workers) can run all 21 TLS 1.3 transports with the same paired identity. [Pair WireGuard](../deploy/wireguard-mac/README.md) to add a public-key authenticated option.

1. In the protocol list, hold ⌘ to select H2 and at least one other row. Click **Test Selected** to compare them or **Test All** to test all rows. **Test H2 + WireGuard** tests just that pair. Cancel at any time.
2. Compare download and upload rates, first byte latency, jitter, success rate, reuse, and the last failure. **Test History** keeps the last eight samples per transport on the current network. The separate live counters describe real connections.
3. Choose **Specific Protocol** to pin a transport or choose an automatic mode. Click **Apply**. Check **New Connections** for the choice and **Last Negotiated** after a new private connection succeeds. `network: h2` still describes the profile.
4. Choose **Default (H2)** and apply to restore the profile’s negotiation, preconnections, and time-limited standby. Restarting the core also restores this default.

Only new private flows use the new choice. Existing TCP streams can finish. Changing the private transport or selection mode closes its UDP associations. Explicit direct flows stay open. Manual and automatic modes bypass old preconnections, standby, and protocol retries. Routing rules, including explicit direct and reject decisions, still apply. SOCKS4 accepts IPv4 literals only. Choose SOCKS4a for hostnames.

WireGuard uses the current TUN or local proxy and carries TCP and UDP to public IPv4 addresses. Proxied hostnames use IPv4 DNS queries to `1.1.1.1:53` inside WireGuard. Direct routes keep local resolution. Node and group restrictions still apply to application UDP. Reuse counts shared device use, not handshakes. A change of physical network can interrupt existing WireGuard flows. Remove the top-level `x-fastway-wireguard-port` setting and reconnect to disable it.

### Route by traffic

After [pairing WireGuard](../deploy/wireguard-mac/README.md), open **Private Server** with **⌘5**. Select **By Traffic Type** and click **Apply**. No speed test is required. To keep Chinese and LAN destinations local, use rule mode with [direct rules before the final MATCH](../deploy/wireguard-mac/README.md#pair-the-mac). The classifier only handles traffic that the rules send to the private gateway. Global mode skips direct rules.

| New connection | Transport |
| --- | --- |
| Browsing, recognized AI hosts, IP literals, and ports other than 80 and 443 | H2 |
| Known media hosts such as `*.googlevideo.com` and `*.nflxvideo.net` on ports 80 and 443 | WireGuard |
| Download hosts such as `release-assets.githubusercontent.com` and `dl.google.com` on ports 80 and 443 | WireGuard |
| Another connection to a recently learned download host on the same port | WireGuard |

Fastway sees the destination and byte count. It does not decrypt HTTPS to inspect files. An unrecognized host starts on H2. If one ordinary TCP connection to port 80 or 443 on that host receives 8 MiB, Fastway remembers that exact host and port for 10 minutes. The current transfer stays on H2. Other requests to that host and port can also use WireGuard during that time. Recognized AI hosts such as ChatGPT, Claude, and Gemini never enter this list. The [host list](../Core/src/state/private/traffic.rs) cannot identify every service.

**Last Negotiated** and **Last Traffic Type** show the protocol and traffic class of the last successful private connection, excluding probes. **Recent Large Transfer** indicates that a connection to this host and port reached 8 MiB.

Fastway keeps up to 128 learned entries in memory. Switching policies, clearing the comparison history, or changing networks clears them. Existing TCP streams keep their original transport. UDP permissions still apply. This mode bypasses standby and preconnections and never retries through another protocol. Select **Default (H2)** or restart the core to turn it off.

### Automatic modes

| Mode | Ranking |
| --- | --- |
| **Smart** | 45% throughput, 35% latency, 20% stability |
| **Fastest** | 80% download, 20% upload, relative to the best observed rates |
| **Lowest Latency** | Lowest median time to first byte |
| **Most Stable** | Higher success rate and less variation between consecutive latency samples |

The core starts with H2 and updates its choice using a completed comparison from the last 30 minutes. Include H2 and the current transport. An eligible result needs both transfers and at least two successful latency probes. SOCKS4 cannot win. A switch needs a score improvement over 5%. The core rechecks a pending result after the 60-second hold and returns to H2 when the evidence expires. A change of core egress or a detected change in the Mac’s primary IPv4 or IPv6 interface, service, address, or router clears samples, cancels the test, and returns automatic modes to H2. Retest if two networks have the same settings. A manual pin stays in place.

### What a test sends

A comparison runs only when you request one. It uses the chosen private transports in sequence to reach `https://speed.cloudflare.com`. Each row sends three single-byte GETs and one 1 MiB GET to `/__down`, plus a 256 KiB synthetic POST to `/__up`. Payload totals about 2.5 MiB for the pair, 26.25 MiB for 21 rows or 27.5 MiB for all 22 including WireGuard, plus protocol overhead. Only the SOCKS4 test resolves that fixed hostname through the local egress DNS resolver. No browsing data is uploaded.

Each probe has a 15-second limit. First byte timing includes the private dial and HTTPS handshake. Transfer rates use the interval from sending the HTTP request to verifying the response. The test measures the path through the gateway to Cloudflare. It cannot predict access to another site or future network restrictions. To avoid this traffic, leave the speed tests unused. Profile group checks and connection checks have separate settings.

## Read private connection statistics

In **Overview → Route Details**, open **Connection Quality** to inspect the last 64 private connection outcomes. Fastway excludes direct traffic and probes. It keeps the results in memory without destination names.

- **New Primary Connections 8 / 10** means eight of ten new connection attempts succeeded on the primary route. The other two used standby or failed. Preconnection hits count separately. The median covers successful primary setup through the destination connection and excludes page loading.
- **Primary Failures by Stage** shows TCP, TLS, and CONNECT failures on a TCP gateway. On a private Hysteria 2 gateway, **QUIC** covers session setup and authentication. **Target Connection** covers the request after authentication and the gateway's connection to the destination.
- **Backoff Waits** counts requests that waited after repeated failures. A request can wait and still succeed. A successful standby connection still counts as a primary failure. These figures alone cannot identify a network block.

## Local installer

To keep an existing installer when testing another build of the same version, run `FASTWAY_PACKAGE_DIR=.build/test-installer ./scripts/package-app.sh`. The package and its checksum go to that directory.

Fastway requires an Apple silicon Mac running macOS 26 or later. Install Xcode 27, XcodeGen, rustup and Python 3, then run the following commands from the repository root. Disconnect and fully quit Fastway before upgrading. The installer places the app in `/Applications` and keeps existing profiles. Updating the TUN service can require administrator approval.

```sh
brew install xcodegen
./scripts/package-app.sh
(cd dist && shasum -a 256 -c Fastway-macos-*-arm64.pkg.sha256)
```

Run `./scripts/build-app.sh release` to build `dist/Fastway.app`. After a release build, `./Client/scripts/package-client.sh` creates a drag-to-install disk image and checksum in `Client/.build/dist/`. The app, Control Center extension, core, TUN service and both helper tools target arm64 and macOS 26.0.

The default build signs the app ad hoc and produces an unsigned local package. To sign with your identities, set `SIGNING_IDENTITY` for the app and `INSTALLER_IDENTITY` for the package. [Apple notarization](https://developer.apple.com/documentation/security/notarizing-macos-software-before-distribution) is a separate distribution step. An adjacent checksum checks integrity. Verify the source of an installer independently.

Release builds use the files and hashes listed in [bundle-rules.py](../scripts/bundle-rules.py). Use `FASTWAY_RULES_DIR` for a prefilled cache, `FASTWAY_OFFLINE_BUILD=1` to disable asset downloads, and `CARGO_NET_OFFLINE=true` with a populated Cargo cache. Debug builds bundle rule data only with `FASTWAY_BUNDLE_RULES=1`.

## Remove the TUN service

Disconnect TUN and quit Fastway first. These administrator commands remove the Fastway service and helper. A future TUN session will request installation again.

```sh
sudo launchctl bootout system/com.aiomni.fastway.tun
sudo rm -f /Library/LaunchDaemons/com.aiomni.fastway.tun.plist \
    /Library/PrivilegedHelperTools/com.aiomni.fastway.tun
```
