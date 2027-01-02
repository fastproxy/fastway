# Choosing a transport for the Fastway private gateway

[Benchmarks](benchmarks.md) · [简体中文](private-browser-study.zh-CN.md) · [Compare private transports](guide.md#compare-private-transports)

**For the paired browser workload, start with H2.** Reusing an authenticated session helped pages that opened several tunnels together. A single long download stresses a different part of the path. Compare its completion time separately. The measurements below cover a paired gateway and the workloads named in each table.

To reproduce the setup, [pair one gateway](../deploy/private-proxy.en.md#first-deployment). For newer dedicated profiles, use the [FWP measurements](fwp-validation.zh-CN.md). For multiple gateways, [choose a routing policy](guide.md#multiple-subscriptions-and-adaptive-routing) before comparing protocols. A policy change can change which server handles the request.

The [H2 follow-up](#private-h2-follow-up) separates the benefit of switching from H1 from the gains for existing H2 users.

The study ranks paths by the time to complete the same work. Privacy and bandwidth decide close results. Each candidate must preserve authentication, routing rules, and recovery. H1, H2, and H3 refer to HTTP/1.1, HTTP/2, and HTTP/3. The names in these tests describe [Fastway's paired implementations](../Shared/private_transport.rs). Subscription clients and upstream programs need separate measurements.

**Control the route before comparing browsers.** Use a synthetic origin outside the saved company targets. A company hostname can use a different resolver and transport, and its absence from `/connections` is expected. Confirm the destination at the controlled test peer. The results below describe the paired Fastway gateway only.

| Workload or goal | Choice and tradeoff |
| --- | --- |
| Web pages, APIs, and uploads | For a paired profile with `network: h2`, keep **默认 H2** (Default H2). This retains any authorized time-limited standby and allows an older gateway to negotiate HTTP/1.1. Pinning H2 manually disables standby. |
| Repeated downloads | Compare private VLESS on the same route. It can finish files sooner despite a longer wait for the first byte. A change affects subsequent private connections. |
| Long round trips | Continue testing H3 with BBR on the server. The first download benefited more than mixed workloads. BBR was an experimental setting here. |
| Less disclosure before a visit | Set `x-fastway-preconnect: false` at the top of the local profile to avoid speculative tunnels to websites. A first visit can take longer. Fastway can still reuse a gateway session. |

## What carries over to a phone?

The timing tables use the browser and network stack named in each trial. Android uses a VPN service and an in-process packet relay. To repeat the workload, record the app selection, the actual protocol and whether the browser reused a session. In [phone gateway mode](../Android/README.md#private-gateway), a QUIC transport to the gateway does not carry browser UDP. Confirm whether the browser fell back to TCP before comparing page times.

For a repeat trial, hold the browser, entry family, destination family and connection reuse policy constant. A [dual-stack gateway](../deploy/private-proxy.en.md#dual-stack) can change its exit family while the selected node stays the same. Split these trials before comparing page times.

## Repeat the comparison with current profiles

1. Start with a single paired H2 node and a fixed target set. Record which endpoint received each connection.
2. Keep the browser cache state and preconnection setting constant across trials. Compare [browser completion times](#how-long-safari-and-chrome-took-to-finish) separately from the [H2 pool experiment](#private-h2-follow-up).
3. If you turn on adaptive routing, record the selected path again for every new connection. A different endpoint changes the test conditions. Report failures alongside timings.
4. Review [observable metadata](#what-remains-visible-after-encryption) before sharing results. Retain aggregate counts and timing ranges. Remove hostnames, device identifiers and raw traces.

## Count completed work

When repeating this study, separate cancelled requests from completed responses. Record the size received at the browser before calculating a completion time. A browser can cancel one stream while the authenticated H2 session remains available to others. For cancellation and half-close behavior, run the [packet worker checks](benchmarks.md#tun-packet-worker) separately. The historical page timings below do not measure release of a stalled relay.

## Where reuse saves time

The [connection benchmark](../Tests/Integration/measure_private.py) alternated transports using one Fastway 0.2.14 release build at `74f6989`. Each of 3 simulated round-trip times (RTTs) had 3 independent runs of 21 requests per transport. All 378 requests passed destination and response checks. H1 opened 21 gateway connections per run. H2 opened 1.

With 160 ms of added RTT, median first setup took 351.44 ms over H1 and 352.41 ms over H2. After the first request, each transport had 60 observations. The medians were 352.22 ms for H1 and 176.54 ms for H2. **The saving came when opening the next destination.** This test delayed data only after TCP setup.

A separate prototype made 189 fresh QUIC connections on the same revision. At 160 ms RTT, median setup took 344.87 ms when H3 sent the destination as soon as the local handshake completed. It took 511.16 ms when the test gateway waited for device authentication before allowing a stream. Private Hysteria 2 took 511.55 ms. Each condition had 21 samples. The timing of destination disclosure accounts for roughly one round trip. [QUIC distinguishes handshake completion from confirmation](https://www.rfc-editor.org/rfc/rfc9001.html#section-4.1). Stream credit alone cannot establish identity.

## How long Safari and Chrome took to finish

The main study used Fastway 0.3.0 at `3bb9a23`. Safari ran in isolated WebDriver sessions. Chrome ran headless with fresh profiles. Both browsers used HTTPS to reach the same synthetic H2 site. Direct runs bypassed Fastway. In private runs, Fastway opened a separate outer connection to the gateway. The two connections can use different protocols.

An initial screen used three short tasks across 21 private transports and 5 starts per browser. The detailed comparison covered H1, H2, H3, TUIC v4, TUIC v5, Hysteria 2, and Naive. Each browser started independently 7 times in the detailed comparison. Each run interleaved the paths across eight tasks. These covered a first connection, a new port, a reused site connection, continuous and spaced responses, four concurrent ports, six concurrent resources, and a 1 MiB download.

The timing columns show median totals per run in milliseconds, with the minimum and maximum in parentheses. The last column uses the median of the savings relative to H3 within each pair. The 40 ms link allowed 100 Mbit/s in each direction. The 120 ms link allowed 40 Mbit/s.

| Browser | RTT in ms | H2 | H3 CUBIC | H2 saving |
| --- | ---: | ---: | ---: | ---: |
| Safari | 40 | 974.0 (941.0 to 999.0) | 1171.0 (1097.0 to 1200.0) | 17.0% |
| Chrome | 40 | 936.6 (883.1 to 986.4) | 1099.1 (1080.3 to 1210.4) | 16.9% |
| Safari | 120 | 2438.0 (2388.0 to 2470.0) | 3060.0 (2930.0 to 3162.0) | 19.4% |
| Chrome | 120 | 2392.7 (2358.6 to 2440.8) | 3010.2 (2851.0 to 3076.9) | 20.8% |

H2 beat the original H3 in every round across all four conditions. A separate page load test used HTML, CSS, JavaScript, and six images. Each run combined a first load, a new port, and a reused connection. H2 saved 19.5% to 23.8% over the original H3. The load event measures page completion. It cannot tell us when the first content appeared.

### What server-side BBR changed

The test gateway switched its QUIC congestion controller from CUBIC to BBR. The client and system TCP settings stayed the same. A separate Chrome test ran 7 rounds at 160 ms RTT and 40 Mbit/s in each direction. Each round downloaded 4 MiB over a new connection, then downloaded the same file from a new port. A small request, six concurrent resources, and a 256 KiB upload followed. The table shows medians in milliseconds and the range for the five-task total.

| Path | First download | Second download | Upload and acknowledgment | Five-task total |
| --- | ---: | ---: | ---: | ---: |
| H2 | 1811.9 | 1489.2 | 220.8 | 3893.6 (3882.9 to 3911.7) |
| H3 CUBIC | 2431.5 | 1369.7 | 912.6 | 5083.6 (5068.6 to 5168.2) |
| H3 BBR | 1700.5 | 1367.7 | 909.7 | 4343.8 (4337.5 to 4348.6) |

Switching H3 to BBR cut the first download time by about 30%. The second download barely changed. H3 BBR saved about 236 ms over H2 on the two downloads together. Including the upload and web tasks gave H2 a lead of about 450 ms.

Switching controllers also changed the initial congestion window. This limits how much data the sender can have in flight at startup. Quinn 0.11.19 starts [CUBIC](https://github.com/quinn-rs/quinn/blob/quinn-proto-0.11.19/quinn-proto/src/congestion/cubic.rs#L263-L269) at 12,000 bytes and [BBR](https://github.com/quinn-rs/quinn/blob/quinn-proto-0.11.19/quinn-proto/src/congestion/bbr/mod.rs#L531-L537) at 240,000 bytes. Another 7 rounds set BBR's initial congestion window to 12,000 bytes. The first H3 download took a median of 1783.3 ms, ranging from 1778.8 to 2763.2 ms. With equal initial windows, BBR beat CUBIC in 5 rounds. The test did not cover CUBIC with a larger initial window.

### Repeating the eight browser tasks

A separate Chrome test repeated the same eight tasks in 7 rounds per link. Times are in milliseconds. Extra traffic is the median increase in bidirectional payload bytes over a direct browser connection in the same round. Only the BBR row marked 12,000 B used a smaller initial window.

| Path | Total at 40 ms | Extra traffic | Total at 120 ms | Extra traffic |
| --- | ---: | ---: | ---: | ---: |
| H2 | 940.5 (909.4 to 967.2) | 0.73% | 2404.8 (2377.7 to 2438.1) | 0.73% |
| VLESS | 1133.2 (1085.6 to 1158.3) | 1.02% | 2899.4 (2873.0 to 2966.4) | 1.03% |
| H3 CUBIC | 1122.2 (1062.0 to 1217.1) | 4.79% | 3018.4 (2927.2 to 3149.3) | 4.79% |
| H3 BBR | 925.2 (880.1 to 943.3) | 4.83% | 2385.5 (2314.8 to 2549.0) | 4.80% |
| H3 BBR 12,000 B | 1034.0 (957.3 to 1302.1) | 4.81% | 2630.6 (2481.8 to 3146.4) | 4.77% |
| TUIC v5 BBR | 934.0 (880.0 to 943.5) | 4.77% | 2339.9 (2319.8 to 2454.4) | 4.77% |
| Hysteria 2 BBR | 971.0 (918.3 to 984.3) | 4.48% | 2452.7 (2440.2 to 2560.7) | 4.44% |

With BBR's default window, H3 saved a median of 2.47% and 1.55% over H2 in paired runs. At 120 ms, it won 5 rounds but saved only 0.46% across all 7 rounds combined. TUIC v5 with BBR had the lowest median on that link. When BBR used the same initial window as CUBIC, H3 took longer than H2 in every round on both links.

## Why the public network results stand apart

The study also reviewed 120 historical downloads. None used the experimental BBR configuration. Only relative results within a group appear here. Each group's H2 total time is 1. Lower values mean less time for the same work.

| Independent group | Candidate | Relative total time | What a single metric misses |
| --- | --- | ---: | --- |
| 4 MiB file, 6 alternating rounds | H3 | 1.72 | H3 won 5 rounds. Its slowest round took longer than all six H2 rounds together. |
| 2 MiB first, then 512 KiB on a reused connection, 3 rounds | H3 | 2.53 | H3 delivered the first byte sooner but finished the downloads later. |
| 8 MiB file, 6 alternating rounds | Private VLESS | 0.85 | VLESS finished sooner in every round despite a longer median wait for the first byte. |

The table selects comparisons relevant to the decision. The groups ran at different times with different workloads. They cannot rank transports across groups or predict the effect of BBR on a public network.

## What remains visible after encryption

An earlier study used a Python client for 600 local HTTPS requests. Private H2 sent the same 32 KiB body continuously or with pauses. Both conditions had a median of 35,361 downstream TLS bytes. The median downstream spans were 4.89 and 194.01 ms across 30 samples per condition. Another test controlled for site connection reuse. A continuous response added a median of 342 downstream bytes over a direct request on a new site connection and 248 on a reused connection. Connection state affects the comparison.

The browser study compared upstream bytes, downstream bytes, their sum, and elapsed span separately. For each metric, compare the fractions of observations at or below every possible threshold. The largest absolute difference is D. A value of 0 means the empirical distributions match on that metric. A value of 1 means complete separation on that metric. **D does not measure detection accuracy.**

Each path had 7 independent browser starts with 15 tasks on established connections per start, for 105 tasks. They varied query parameters and fetched 1 to 6 resources. Each group uses the first direct batch for that browser and protocol as its reference. A direct repeat estimates natural variation. Only Chrome had an explicit native H3 test on a local port. The server confirmed the protocol for each request. No native Safari H3 samples were available.

| Direct reference | Comparison | Upstream D | Downstream D | Combined D | Span D |
| --- | --- | ---: | ---: | ---: | ---: |
| Safari H2 | Direct repeat | 0.010 | 0.000 | 0.010 | 0.143 |
| Safari H2 | Fastway H2 | 0.143 | 0.019 | 0.029 | 0.124 |
| Chrome H2 | Direct repeat | 0.019 | 0.000 | 0.010 | 0.067 |
| Chrome H2 | Fastway H2 | 0.133 | 0.029 | 0.029 | 0.210 |
| Chrome H3 | Direct repeat | 0.038 | 0.010 | 0.019 | 0.067 |
| Chrome H3 | Fastway H3 CUBIC | 0.381 | 0.029 | 0.019 | 0.190 |
| Chrome H3 | Fastway H3 BBR | 0.400 | 0.029 | 0.019 | 0.429 |

The Chrome H3 repeat and private H3 with BBR both had a combined D of 0.019. Their upstream values were 0.038 and 0.400. Using the second native H3 batch as the reference still gave 0.400 for private H3 with BBR. Total bytes alone hid the difference.

The reference also matters. Private H3 with CUBIC had a span D of 0.914 against direct Chrome H2 and 0.190 against direct Chrome H3. Both private H3 variants in the table carried a browser connection to an H2 site. The native H3 client reached a separate H3 test server. Server implementations, task spacing, and connection state can all affect these results.

### Privacy boundaries

- The [private gateway](../Server/src/main.rs) checks a device certificate before handling application requests. An unpaired browser cannot use that endpoint as an ordinary public site. The gateway uses its own identity and certificates.
- Reuse reduces handshakes and changes connection counts and lifetimes. The [TLS traffic analysis discussion](https://www.rfc-editor.org/rfc/rfc9846.html#appendix-F.3) and [research on tunneled traffic](https://www.usenix.org/conference/usenixsecurity24/presentation/xue-fingerprinting) describe patterns that can persist after encryption. This study did not measure detection on public networks or anonymity.
- A single gateway can associate the source with the destination. Separating that knowledge requires an independent assessment of [relays under separate operators](https://www.rfc-editor.org/rfc/rfc9614.html) and their latency cost. Sites still see the exit address and any identity the user supplies.

## Lessons from upstream implementations

The earlier review examined 17 files across 12 public repositories. Four findings informed the design.

| Upstream behavior | Implication for Fastway |
| --- | --- |
| [NaïveProxy](https://github.com/klzgrad/naiveproxy/blob/6acbded5dc48d0c5abcb08364c6bcdbf451329b1/README.md#L3-L10) uses Chromium's network stack. | Fastway's [private HTTP adapter](../Core/src/outbound/mtls/extended_http.rs) uses Rust. Protocol compatibility alone cannot establish identical network behavior. |
| [Hysteria 2 checks client certificates](https://github.com/HyNetworks/hysteria/blob/74e551a6d1952bfbd08a001aba11a5a5e0ea32f2/core/server/server.go#L32-L44) before HTTP processing when configured to require them. | Keep private Hysteria 2 separate from subscription nodes. Require one local node, with no standby or TCP fallback. |
| [TrustTunnel defines application fields](https://github.com/TrustTunnel/TrustTunnel/blob/5fc89cd55edc47a810b4d09ed2ced7053610d8c3/PROTOCOL.md#L195-L218) that the gateway can read. | Send the gateway only the information needed for authentication and forwarding. |
| [GotaTun's DAITA interface](https://github.com/mullvad/gotatun/blob/45e823957c0015e4f764bf64a31ad86ce699c03d/UAPI.md#L6-L29) accounts for queueing and extra traffic. | Include delay and bandwidth costs when assessing any gain in privacy. |

## Scope and criteria for the next decision

The main 0.3.0 study covered 9,510 tasks. Chrome follow-ups added 4,459. Across 13,969 tasks, all 29,768 HTTP responses passed the content, route, and measurement checks. Another 630 native Chrome H3 reference tasks covered 1,008 responses. Pilots, negotiation checks, warm-ups, earlier studies, and historical downloads are separate. Responses in the same round share a browser and connections. They are not independent observations.

The isolated browser sessions accepted temporary site certificates. The gateway still required mutual TLS. The release core used a local paired identity to connect to a loopback gateway. The test gateway accepted only synthetic destinations in place of production DNS and dialing. Each private path was pinned with site preconnection and standby off. Separate checks on the unmodified core and gateway passed 57 [private integration tests](../Tests/Integration/), 49 server tests, and 30 core mutual TLS tests. In 6 tests on the local fixture, expiry of either certificate closed active streams and blocked new connections.

The simulator added half an RTT per direction and one extra RTT for TCP setup. TCP acknowledgments stayed local. QUIC acknowledgments crossed the simulated link. Counts include only TCP or UDP payload bytes inside the task window. Span combines timestamps recorded before each direction enters its queue. It cannot represent exact packet timing at one public observation point. The tables exclude the separate single-datagram delay tests. The lab did not model real network loss, competing traffic, or remote DNS.

The criteria below are proposals for a future evaluation. The app retains its [existing automatic selection rules](guide.md#compare-private-transports).

1. Preserve TLS 1.3 mutual authentication, the private CA, server IP verification, and [destination checks after resolution](../Server/src/target.rs). Honor rules and pinned nodes. A certificate failure or authenticated denial must never trigger standby. Never silently go direct or replay a request.
2. Keep disclosure timing and recovery policy equal. Measure first connections, reuse, pages, downloads, and uploads separately. Send each request only over its selected path. Keep the [connection pool](../Core/src/outbound/mtls/multiplex.rs) limits on concurrency and idle time.
3. Start with 7 paired rounds on the same authorized route. Consider a new default after at least 6 wins, median savings above 10%, a shorter total time, and no regression in the slowest round or failure count. For close results, favor less speculative disclosure, fewer extra connections, and lower traffic overhead.

## Private H2 follow-up

**Use H2 for newly generated profiles.** Existing H2 users benefit most when opening many connections or moving large files over high-bandwidth links with high latency. Profiles that omit `network` still use H1. Add `network: h2` to the private node to retain existing rules and standby policy. Manually pinning a transport disables standby.

This follow-up used Chrome 159 and [two builds from the same baseline](benchmarks.md#concurrent-private-h2-tunnels). We rechecked the earlier Safari data offline. Safari did not run the updated build. Each group used seven independent Chrome launches, interleaving the same tasks within each round. The test gateway mapped synthetic targets to a local HTTPS site. The H1 template enabled site preconnection, but the synthetic host was ineligible. Other browser paths disabled it. No path used a prepared site connection. The browser stopped the clock after reading the response, then verified the digest. The site checked upload lengths and digests. Each new TCP connection incurred an extra RTT, with TCP acknowledgments still local. Internet speed and packet loss remain untested in this comparison.

### Which requests got faster

The first two rows start from the previous H1 template. All other rows start from the previous H2. Times are medians and full ranges in milliseconds. Savings are medians of the paired percentages. Negative values mean a slowdown. Rows from separate experiments cannot be added.

| Workload | RTT / Mbit/s | Previous | Updated H2 | Saved | Wins |
| --- | ---: | ---: | ---: | ---: | ---: |
| Eight tasks from H1 | 40 ms / 100 | 1096.3 (1057.0–1117.9) | 926.3 (878.0–942.5) | 15.5% | 7/7 |
| Eight tasks from H1 | 120 ms / 40 | 2870.6 (2841.2–2899.1) | 2387.2 (2340.3–2397.5) | 17.3% | 7/7 |
| Eight tasks from H2 | 40 ms / 100 | 928.4 (884.5–946.0) | 926.3 (878.0–942.5) | 0.4% | 5/7 |
| Eight tasks from H2 | 120 ms / 40 | 2373.8 (2340.8–2412.1) | 2387.2 (2340.3–2397.5) | −0.1% | 3/7 |
| 12 new ports at once | 40 ms / 100 | 220.7 (217.4–228.8) | 173.3 (166.1–186.3) | 21.8% | 7/7 |
| 12 new ports at once | 120 ms / 40 | 630.5 (623.7–636.1) | 446.2 (434.3–462.2) | 29.0% | 7/7 |
| 12 new ports at once | 120 ms / 100 | 626.0 (620.9–628.2) | 424.0 (419.4–429.9) | 32.3% | 7/7 |
| 24 new ports at once | 40 ms / 100 | 247.4 (239.6–261.9) | 203.8 (199.0–218.4) | 16.9% | 7/7 |
| 24 new ports at once | 120 ms / 100 | 627.8 (619.8–636.3) | 444.9 (432.6–466.3) | 28.9% | 7/7 |
| Then download 10 × 512 KiB | 40 ms / 100 | 585.0 (578.8–600.1) | 588.5 (573.4–592.9) | −1.1% | 3/7 |
| Then download 10 × 512 KiB | 120 ms / 100 | 817.2 (812.7–832.4) | 820.1 (815.9–854.2) | −0.4% | 2/7 |
| 1 MiB download | 120 ms / 100 | 279.2 (275.6–280.8) | 209.4 (209.2–214.9) | 24.0% | 7/7 |
| 1 MiB download | 120 ms / 40 | 340.7 (336.1–364.5) | 339.5 (336.3–345.8) | <0.1% | 4/7 |
| 4 MiB download | 120 ms / 100 | 810.4 (801.9–814.1) | 678.1 (673.8–683.1) | 16.0% | 7/7 |
| 4 MiB download | 120 ms / 40 | 976.4 (972.6–980.5) | 974.6 (972.3–982.6) | −0.2% | 2/7 |
| 4 MiB upload | 120 ms / 100 | 808.2 (804.5–829.5) | 683.8 (679.8–690.7) | 15.5% | 7/7 |
| 4 MiB upload | 120 ms / 40 | 970.6 (969.1–972.6) | 971.9 (970.5–973.0) | −0.1% | 0/7 |

The eight everyday tasks follow the earlier workload. H1 used six gateway connections. Both H2 builds used one. Starting with a warm connection, opening 12 or 24 new ports added a second connection on the previous H2. The updated pool reused the first. For all six tasks together, including the 12 ports, cold start, reuse, page, download and upload, paired median savings were 6.5%, 9.0% and 13.7% in the order shown. Ten parallel downloads took slightly longer. Single transfers had no consistent gain at 40 Mbit/s.

The [client](../Core/src/outbound/mtls/multiplex.rs) counts pending and active tunnels together. It admits up to 96 per connection and applies a lower [peer limit](https://www.rfc-editor.org/rfc/rfc9113.html#section-5.1.2) to new streams once received. The pool keeps at most two accepting connections. A lost TCP packet can delay several streams.

[Both receivers](../Shared/private_transport.rs) increased the per-stream window from 1 MiB to 1280 KiB and kept the 4 MiB connection window. Updating the client affects downloads. Updating the gateway affects uploads. The upload test gave the inner site an 8 MiB window. For each build and direction, we stopped reads on one, two or three streams five times each. All 60 small requests got the right reply within 900 ms. With an experimental 2 MiB client window and three stalled streams, all five probes had to wait for one stalled stream to close.

### Seven transports on the same build

A separate run used the same updated core for all eight tasks. Only the gateway used BBR. Times are medians and full ranges in milliseconds.

| Transport | 40 ms / 100 Mbit/s | 120 ms / 40 Mbit/s |
| --- | ---: | ---: |
| H2 | 944.9 (912.7–1028.1) | 2425.4 (2381.6–2444.1) |
| TUIC v5 BBR | 929.4 (882.4–944.9) | 2381.8 (2333.5–2404.7) |
| H3 BBR | 935.5 (877.3–949.9) | 2394.0 (2338.8–2450.8) |
| H3 CUBIC | 1111.1 (1069.0–1250.6) | 2940.3 (2863.6–3266.7) |
| H1 | 1130.5 (1090.8–1154.0) | 2915.4 (2869.9–2937.1) |
| Naive | 1123.2 (1082.6–1144.7) | 2907.1 (2869.5–2933.5) |
| VLESS | 1131.5 (1087.3–1146.7) | 2899.0 (2866.6–2938.4) |

TUIC v5 BBR beat H2 in all 14 rounds. Its paired median savings relative to H2 were 3.3% and 2.0%, with about 4% more bidirectional payload. H3 BBR won six rounds and four rounds respectively. These options require a separate UDP listener, and manual selection changes standby behavior. The gains fall below the suggested 10% threshold above.

With 12 concurrent ports, a page, a 1 MiB download and a 256 KiB upload among the six tasks, H2 finished first in all 21 rounds across three links. Each row below compares the same work across seven interleaved rounds in the follow-up experiments.

| Task and simulated link | H2 | TUIC v5 BBR | H3 BBR |
| --- | ---: | ---: | ---: |
| Six tasks · 40 ms / 100 Mbit/s | 698.3 (685.6–813.4) | 858.5 (832.1–955.5) | 854.9 (841.1–941.8) |
| Six tasks · 120 ms / 40 Mbit/s | 1897.7 (1863.6–1924.3) | 2338.5 (2314.1–2374.4) | 2363.5 (2331.3–2388.3) |
| Six tasks · 120 ms / 100 Mbit/s | 1678.6 (1646.2–1692.5) | 2298.3 (2260.8–2337.0) | 2341.3 (2311.3–2364.3) |
| Cold start · 120 ms / 100 Mbit/s | 629.3 (625.9–633.7) | 507.9 (499.5–508.6) | 504.5 (500.9–510.0) |
| 256 KiB upload · 120 ms / 100 Mbit/s | 146.6 (145.6–150.1) | 582.2 (571.3–617.0) | 589.8 (570.5–609.8) |
| 4 MiB upload · 120 ms / 100 Mbit/s | 686.5 (679.7–708.2) | 747.0 (734.8–783.1) | 758.9 (742.8–886.0) |
| 4 MiB download · 120 ms / 100 Mbit/s | 680.9 (676.3–693.5) | 870.0 (865.5–962.7) | 879.3 (863.3–976.5) |

Both BBR paths opened the first site sooner. The extra upload time exceeded the savings on the first visit. TCP acknowledgments stayed local while QUIC acknowledgments crossed the delayed queues. The comparison cannot isolate the effect of congestion control.

### Visible traffic differences

The test reused site connections at 40 ms and 100 Mbit/s. Each path ran 105 mixed tasks and a separate set of 140 regular requests. Each regular pair carried the same response continuously and with pauses. D measures the distance between the empirical distributions of a single metric and the first direct Chrome H2 control, from 0 to 1.

| Tasks | Path | Up D | Down D | Total D | Span D |
| --- | --- | ---: | ---: | ---: | ---: |
| Mixed | Direct repeat | 0.010 | 0.000 | 0.010 | 0.057 |
| Mixed | Previous H2 | 0.133 | 0.019 | 0.029 | 0.152 |
| Mixed | Updated H2 | 0.133 | 0.019 | 0.029 | 0.181 |
| Regular | Direct repeat | 0.000 | 0.000 | 0.007 | 0.064 |
| Regular | Previous H2 | 0.950 | 0.071 | 0.071 | 0.200 |
| Regular | Updated H2 | 0.950 | 0.071 | 0.071 | 0.186 |

Regular requests sent a median of 63 upstream bytes when direct and 94 with either H2 build. The updated H2 had a slightly larger span D in the mixed tasks. In another comparison, upstream D for H2, Naive and VLESS was 0.124, 0.152 and 0.105 on mixed tasks and 0.900 for all three on regular requests. Fewer handshakes reduce some overhead. The measurements still show differences from direct browser traffic. D cannot predict a detection rate.

The UDP comparison used native Chrome H3 on a dedicated loopback port and rejected TCP fallback. Each path used seven independent launches with the same 15 mixed tasks after the first connection and about 500 ms between tasks. The private paths carried browser connections to the H2 site. Direct H3 used a separate site with identical bodies. Site implementations and acknowledgment behavior differ.

| Against native H3 | Up D | Down D | Total D | Span D |
| --- | ---: | ---: | ---: | ---: |
| Native H3 repeat | 0.038 | 0.010 | 0.019 | 0.086 |
| H3 CUBIC | 0.324 | 0.029 | 0.029 | 0.114 |
| H3 BBR | 0.343 | 0.029 | 0.019 | 0.381 |
| TUIC v5 BBR | 0.343 | 0.029 | 0.019 | 0.371 |

### Device authentication and site preconnection

When a peer presented a server certificate without requesting the device credential, the previous default client could begin sending application protocol bytes. The updated client checks [device certificate selection](https://www.rfc-editor.org/rfc/rfc8446.html#section-4.4.2.3) on every private TCP connection and disables resumption and early data. We ran seven trials each for H1 and H2, both default and pinned. All 14 previous default trials sent application bytes. None of the 28 updated trials did. Neither build reached standby. The check confirms client selection only. The [gateway](../Server/src/main.rs) still has to validate the device independently.

[Generated profiles](../deploy/private-proxy.en.md#first-deployment) retain site preconnection. After a real reply the core may send an extra CONNECT to an [eligible site](../deploy/private-proxy.en.md#what-the-gateway-covers). It sends no page content ahead of time, but the gateway sees the destination and the site may receive an extra connection. Set the top-level `x-fastway-preconnect` to `false` to turn this off while retaining H2 reuse.

The updated client loaded the generated profile and made four local echo requests. The second repeated the first destination after allowing time for preconnection. In seven rounds at 120 ms, the repeat took 136.3 (129.5–153.7) ms with preconnection and 266.9 (259.0–281.5) ms without. Four-request totals were 1081.3 (1058.5–1094.3) and 1225.0 (1175.8–1256.4) ms respectively. Both used one gateway connection. Enabling preconnection sent five CONNECTs for four requests. Disabling it sent four. No real sites were contacted. This experiment cannot estimate the everyday hit rate.

This follow-up covered 6,055 Chrome tasks and 13,461 verified HTTP response bodies. All path and body checks passed without simulator queue overflows. Requests within a launch share connections, so the body count does not measure independent sample size. The totals exclude the earlier 0.3.0 study.
