# Measuring Fastway

[Back to the README](../README.md) · [简体中文](benchmarks.zh-CN.md) · [Test suite](../AGENTS.md#verify-the-change)

Start with the failure you can reproduce. A healthy probe and a failed application connection exercise different parts of the client. Count failed requests and the nodes that saw the target before comparing successful medians.

| Symptom | Measure | Control |
| --- | --- | --- |
| Probe succeeds, CONNECT fails | [Adaptive exclusion](#when-probes-pass-but-real-connections-fail) | Same targets and outage, 24 trials per policy |
| CONNECT stalls | [Staggered dials](#when-the-first-node-stalls) | Healthy primary and delayed primary |
| Parallel requests finish late | [Time to last H2 echo](#concurrent-private-h2-tunnels) | Same concurrency and simulated RTT |
| UI polling grows expensive | [Bytes and probe counts](#polling-and-shared-probes) | Same catalog, rules and group membership |

Build both revisions in release mode with their own lockfiles. Record the source revisions, sample count, failures, median and range. Check the route, peer counters and returned bytes. Keep loopback CPU costs separate from simulated links and live HTTPS timings. For page-load results, see the [browser study](private-browser-study.md).

## Verify Android paths before comparing speeds

### Android 0.2.5 routing checks

A faster response can mean that the connection skipped the proxy. Hold the app selection, mode, destination and node constant. Check the receiver for each new flow before including it in a throughput comparison.

Run the [mobile tests](../Core/src/mobile/tests.rs) with synthetic GeoIP data and loopback receivers. The fixture classifies a loopback IP as CN for the test only. It checks domain matching without contacting WeChat.

```sh
(cd Core && cargo test --locked --features mobile --lib mobile::tests)
```

| Case | Expected observation |
| --- | --- |
| Rule mode, matching literal IP | The direct TCP and UDP receivers get the test payload. |
| Rule mode, `img.wechat.com` versus `img.wechat.com.example` | Only the first name matches the WeChat suffix. |
| Global mode, same in-scope app | The automatic group handles the new connection. |
| App excluded from VPN | Check the external receiver separately. This request cannot measure tunnel throughput. |

Run the [picker and subscription fixtures](../Android/README.md#verify-forwarding--核对实际转发) separately on a clean emulator. The picker checks saved choices. It does not establish where packets went.

### Workloads and recipients

Run the [Android checks](../Android/README.md#verify-forwarding--核对实际转发) with synthetic data. Keep three results separate.

| Workload | What to verify |
| --- | --- |
| Subscription or local profile | Check the receiving node, DNS result, UDP replies and the rule shown under **流量**. A confirmed node test downloads 1 MiB from `speed.cloudflare.com`. |
| Paired gateway | Verify the CSR, server IP and TCP reply. A protocol comparison transfers about 1.25 MiB per confirmed test through the gateway to `speed.cloudflare.com`. |
| Interrupted service | Record the app selection, whether the VPN interface remained open and which retry restored forwarding. Test a new request after recovery. |

The first two manual speed tests contact an external service. Leave them off during loopback tests. Record Android API level, ABI, build variant, trial count, failures, median and range. Keep device serials and real subscription names private. The desktop figures below do not establish a phone speedup.

### Android 0.2.3 on a local VPN

To reproduce the comparison, record the APK hash and signer type separately. Verify each APK against its own [JNI build output](../Android/README.md#check-the-package--核对安装包). Keep the peer window, app selection and screen state fixed within each pair. Capture bytes at the peer even when live sampling pauses.

Two ARM64 release APKs ran on the same Android 16 emulator (API 36, four virtual CPUs). The client connected through the system VPN to a pinned HTTP CONNECT peer on the emulator. The peer accepted only the synthetic target. Each request checked the payload, receipt and end of stream. The first 12 digits of each APK's SHA-256 were `fab15c2c23c8` for 0.2.2 and `dd41808ade23` for 0.2.3.

We alternated installation order across three pairs and ran three rounds per install after warmup. Each version completed 2,682 timed requests with zero errors. Throughput is the median and range of the nine batch rates, including connection setup. CPU time is the median sum of Fastway thread runtimes from `schedstat` per batch.

| Workload | 0.2.2 Mbps | 0.2.3 Mbps | CPU ms, old → new |
| --- | ---: | ---: | ---: |
| Download 128 MiB | 788.4 (777.8–792.4) | 2,078.1 (2,041.0–2,154.5) | 623 → 419 |
| Download 4 × 32 MiB in parallel | 1,364.7 (1,319.5–1,394.0) | 1,882.3 (1,814.0–1,914.7) | 691 → 529 |
| Upload 64 MiB | 882.0 (864.1–894.9) | 2,412.2 (2,355.7–2,463.4) | 525 → 302 |
| Upload 4 × 16 MiB in parallel | 1,874.4 (1,823.4–1,910.0) | 2,167.3 (2,022.1–2,215.9) | 380 → 329 |
| 128 sequential 4 KiB downloads | 20.7 (20.6–21.2) | 20.1 (19.0–21.5) | 51 → 51 |
| Four clients, 40 downloads of 32 KiB each | 368.8 (340.4–381.4) | 422.0 (409.1–430.8) | 66 → 58 |

The larger local TCP window helped bulk transfers. The 4 KiB requests showed no clear gain. In six runs holding 128 connections open, extra native heap allocation fell from 20.03 MiB (19.71–20.29) to 12.21 MiB (11.84–12.41). A fully backlogged flow can buffer more data than before.

We repeated the comparison with the screen off and the sender limited to 40 Mbps in total. The sender waited 40 ms per request before pacing the data. Each version completed 294 timed requests in six rounds with zero errors. Both versions reached about 39.5 Mbps on a 16 MiB download. CPU time was similar at this rate, with medians of 268.7 ms (255.8–272.2) and 264.4 ms (257.5–269.2). With four clients each downloading 128 KiB twelve times at up to 10 Mbps, the CPU medians were 174.7 ms (164.4–183.2) and 175.0 ms (169.3–189.7).

During three idle 24-second intervals with the screen off, Fastway's main thread ran 24, 25 and 24 times in 0.2.2 and zero times in all three intervals in 0.2.3. These are scheduler counts. Phone battery life and Internet speed require separate measurements on the device and network in use.

## Dual stack checks

Use the release core and server with the [local test environment](../AGENTS.md#verify-the-change). The [fixture](../Tests/Integration/test_private_dual_stack.py) terminates connections on loopback. Check certificate rejection, alternate address selection and which peer receives the destination. Record the entry and destination families separately. Keep IPs and certificate paths out of reports.

```sh
python3 -B -m unittest discover -s Tests/Integration -p 'test_private_dual_stack.py' -v
```

## Verify company routing before measuring latency

The [company VPN suite](../Tests/Integration/test_company_vpn.py) checks paths and session behavior. Its elapsed test time includes certificate setup and simulated faults. Keep it out of throughput comparisons.

Build the release core and activate the [test environment](../AGENTS.md#verify-the-change). On macOS, install OpenConnect and OpenSSL 3 before running this loopback suite. It uses a temporary gateway and generated credentials.

```sh
export FASTWAY_CORE_EXECUTABLE="$PWD/Core/target/release/fastway-core"
export FASTWAY_OPENCONNECT_EXECUTABLE="$(command -v openconnect)"
export OPENSSL="$(brew --prefix openssl@3)/bin/openssl"
"$FASTWAY_OPENCONNECT_EXECUTABLE" --version &&
  python3 -B -m unittest discover -s Tests/Integration -p 'test_company_vpn.py' -v
```

Check for skipped cases. Confirm that the ordinary proxy receives no protected targets during certificate failure or gateway loss. With no VPN DNS, verify that protected names fail and an approved IP still works. After a physical network change, check that the old login ends. Use aggregate pass counts in reports. Keep real company destinations and credentials out of fixtures and logs.

## When probes pass but real connections fail

The [adaptive routing test](../Tests/Integration/measure_adaptive.py) keeps both probe URLs healthy while the primary closes CONNECT for the application target. It rotates the three cases each round and checks both the reply and which peers received the target. The baseline is `1802d998ceb1`. The updated source is available at `fc08f21` with `Core/src` digest `a98dfec065c1` (command below).

| Policy during outage | Successful / failed | Primary / backup CONNECTs | Successful median | Range |
| --- | ---: | ---: | ---: | ---: |
| Baseline `url-test` | 24 / 0 | 24 / 24 | 0.450 ms | 0.412–0.529 ms |
| Updated `url-test` | 24 / 0 | 24 / 24 | 0.448 ms | 0.405–0.535 ms |
| Updated `adaptive` | 22 / 2 | 2 / 22 | 0.332 ms | 0.300–0.388 ms |

With `adaptive`, the first two requests returned 502. The next 22 went only to the backup. With `url-test`, both peers saw each CONNECT target, and only the backup received application data. All three cases sent 24 of 24 requests to the primary before the outage and again after a fresh successful probe. All 216 observations matched the expected paths. These timings cover a local identity round trip. They cannot predict internet speeds.

Build `1802d998ceb1` and `fc08f21` in separate clean checkouts. Set `OLD_CORE` and `NEW_CORE` to their respective absolute release binary paths. Run the following commands from the updated checkout.

```sh
(cd Core && git ls-files --cached --others --exclude-standard -- src | LC_ALL=C sort | xargs shasum -a 256 | shasum -a 256)
python3 -B Tests/Integration/measure_adaptive.py "$OLD_CORE" "$NEW_CORE" --rounds 24
```

## When the first node stalls

Fastway 0.2.10 reached the backup in about **405 ms** in this test. Version 0.2.3 took about **6 seconds**. With a healthy first node, the ranges overlap. There is no clear improvement on that path.

| First node | Core from app version | Median | Range | Valid requests | Primary / backup connections |
| --- | --- | ---: | ---: | ---: | ---: |
| Stalled | 0.2.3 | 6,004.48 ms | 6,003.17 to 6,005.18 ms | 6 of 6 | 6 / 6 |
| Stalled | 0.2.10 | 404.71 ms | 403.66 to 406.04 ms | 6 of 6 | 6 / 6 |
| Healthy | 0.2.3 | 1.21 ms | 0.91 to 2.00 ms | 6 of 6 | 6 / 0 |
| Healthy | 0.2.10 | 1.25 ms | 0.93 to 1.38 ms | 6 of 6 | 6 / 0 |

The [comparison script](../Tests/Integration/measure_failover.py) starts two cores with the same two-node `url-test` profile. It waits for the initial probes, verifies the selected primary, and alternates version order between rounds. The timer starts before the client connects to the local proxy. It stops when the client reads the winning upstream's identity through the tunnel. All 24 requests reached the expected upstream with the expected connection counts.

In the stalled case, the primary accepted TCP but withheld its CONNECT response for seven seconds. The old core waited for its six-second dial timeout. The [current dialer](../Core/src/state/dial.rs) starts another eligible endpoint after 400 ms. In a separate run, the mock servers saw the second CONNECT 6,004 ms and 403 ms after the first, respectively. The timer explains most of the difference. Neither result predicts WAN throughput or the time to generate a model response.

### Reproduce the comparison

Run from the repository root with Python 3. Set `OLD_CORE` to a separately built Fastway 0.2.3 release binary. The commands below build the checked-out version. Use the 0.2.10 source to reproduce the comparison in the table.

```sh
(cd Core && cargo build --release --locked)
NEW_CORE="$PWD/Core/target/release/fastway-core"
python3 -B Tests/Integration/measure_failover.py "$OLD_CORE" "$NEW_CORE" --rounds 6
```

Each JSON line reports the round, version, primary condition, connection counts, winner, validity, and elapsed milliseconds. Compare valid samples for each condition separately. A failed request or unexpected path invalidates the run. With only the current binary, run `python3 -B Tests/Integration/test_failover.py -v` to check the routing behavior.

## Concurrent private H2 tunnels

The updated pool keeps using an authenticated connection while it has room. The previous pool could start a second gateway handshake with eight tunnels open. Both release builds include the same local 0.3.1 changes on `18813d8`. The source fingerprints are `af61da641542` before and `cf09cb05ddc0` after. Run `shasum -a 256` on the 211 input files under `Core`, `Server` and `Shared` using repository-relative paths. Sort the output lines by byte value, hash them with SHA-256 and take the first 12 digits.

Point `H2_BEFORE` and `H2_AFTER` to the two H2-capable release clients. Use the Python environment above and run from the repository root.

```sh
for rtt in 40 120; do
  for n in 7 8 12 24; do
    .build/h2-tests/bin/python -B Tests/Integration/measure_private.py \
      "$H2_BEFORE" "$H2_AFTER" --burst "$n" --rtt-ms "$rtt" --rounds 7 || exit 1
  done
done
```

Each round starts a fresh core for each build and alternates their order. One tunnel stays open after its echo. The clock runs from releasing the concurrent requests to receiving the last 1 KiB echo from distinct synthetic targets. All 1,428 timed tunnels and 112 warmups passed the destination, H2 negotiation and payload checks with zero errors. The delay applies only to data after TCP setup. Times are medians in milliseconds with the full range. Savings are medians of paired percentages.

| RTT | New tunnels | Previous H2 | Updated H2 | Saved | Faster rounds |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 40 ms | 7 | 109.66 (99.55–122.57) | 112.85 (106.13–126.82) | −3.5% | 1/7 |
| 40 ms | 8 | 157.19 (113.52–162.95) | 116.07 (107.28–130.67) | 18.9% | 6/7 |
| 40 ms | 12 | 162.78 (149.19–175.66) | 116.16 (110.95–120.57) | 28.6% | 7/7 |
| 40 ms | 24 | 163.57 (154.89–178.64) | 128.06 (115.58–137.49) | 22.8% | 7/7 |
| 120 ms | 7 | 276.73 (268.84–292.63) | 274.49 (265.65–281.20) | 1.6% | 4/7 |
| 120 ms | 8 | 284.82 (271.30–426.73) | 273.90 (263.92–281.01) | 6.5% | 6/7 |
| 120 ms | 12 | 407.32 (401.78–414.11) | 274.91 (257.53–289.39) | 32.4% | 7/7 |
| 120 ms | 24 | 407.27 (397.30–419.78) | 286.41 (259.92–295.85) | 29.5% | 7/7 |

With seven new tunnels both builds used one gateway connection. With eight, the previous pool opened a second connection in five rounds at 40 ms and three at 120 ms, depending on whether it could acquire the setup lock. With 12 or 24, it opened two every time. The updated pool used one throughout. The [Chrome follow-up](private-browser-study.md#private-h2-follow-up) includes TCP setup, concurrent loads, uploads, downloads and traffic measurements.

## Private gateway connection reuse

The [private comparison](../Tests/Integration/measure_private.py) uses the 0.2.10 and 0.2.11 release clients with synthetic TLS identities and local HTTP/1.1 and HTTP/2 peers. Set `OLD_CORE` to the 0.2.10 release binary. Use Python with TLS 1.3 and set `OPENSSL` to OpenSSL 3 if needed.

```sh
python3 -m venv .build/h2-tests
.build/h2-tests/bin/python -m pip install 'h2==4.3.0'
(cd Core && cargo build --release --locked)
(cd Server && cargo build --release --locked)
NEW_CORE="$PWD/Core/target/release/fastway-core"
.build/h2-tests/bin/python -B Tests/Integration/test_private_h2.py -v
.build/h2-tests/bin/python -B Tests/Integration/measure_private.py "$OLD_CORE" "$NEW_CORE" --rounds 12 --rtt-ms 160
```

Each round alternates client order, opens a new target and checks the CONNECT destination and four echoed bytes. The first round includes cold startup. `dial_ms` ends when the proxy confirms CONNECT. `total_ms` includes the echo. `transports` counts cumulative client connections to the loopback link. The link delays bytes in each direction by half the requested round trip. The local TCP handshake, DNS and remote server processing do not incur simulated delay. Compare with `--rtt-ms 0` to isolate local costs. These numbers cannot predict internet throughput or blocking.

## Polling and shared probes

The [local workload](../Tests/Integration/measure.py) creates 200 nodes, six groups, and 20,001 rules. It reads a complete `/status` snapshot, then calls `/updates` with the same catalog and rule revisions. Across five runs, every full JSON body measured **1,050,428 bytes** and every unchanged update measured **136 bytes**. These sizes exclude HTTP headers. An update is larger when either section changes.

The Swift decoder reuses previously decoded sections. The [decoder test](../Tests/Integration/SnapshotBenchmark.swift) checks the counts of rules, groups, and nodes per group after decoding. Both scripts discard four warm-up samples and report the median of the remaining 21 samples.

A separate test in the same script counts actual requests at a mock proxy. Each group uses the same 200 nodes, URL, expected status, and network path. In each of five runs, the mock received exactly **200 probes** for one group, **200** for three groups, and **200** for six groups. Every group received latency results. Distinct probe conditions and optional service checks can add traffic.

```sh
(cd Core && cargo build --release --locked)
export FASTWAY_CORE_EXECUTABLE="$PWD/Core/target/release/fastway-core"
samples="$(mktemp -d)"
python3 -B Tests/Integration/measure.py "$samples"
```

On macOS, use the same sample directory for the Swift decoder.

```sh
swiftc -swift-version 6 -package-name Fastway -O -parse-as-library Sources/FastwayCore/*.swift \
    Tests/Integration/SnapshotBenchmark.swift -o "$samples/decode"
"$samples/decode" "$samples"
```

### Startup, control requests and socket memory

Run [measure_control.py](../Tests/Integration/measure_control.py) from the repository root with two release executables. It starts fresh processes, alternates their order and emits one JSON line per build, workload and round. Keep the same rule data, hardware and file-descriptor limit. Exclude round zero. Reject missing samples, nonzero exits or errors. Compare medians and ranges across the remaining rounds.

```sh
python3 -B Tests/Integration/measure_control.py "$OLD_CORE" "$NEW_CORE" --rounds 9
python3 -B Tests/Integration/measure_control.py "$OLD_CORE" "$NEW_CORE" \
    --workload json yaml --rounds 2 --stress 90
```

JSON and YAML describe the same 200 nodes, six groups and 20,001 rules. Startup ends at the ready message. First status includes decoding the first full reply. Each timed control request stops after receiving the body, before validation. The script discards two warm-ups and records the median of nine reads of each endpoint. Extra stress reads run after timing.

The TCP case checks 128 simultaneous connections and verifies the receiver's tag on every stream. The UDP case holds 192 associations, checks four exchanges per association against the loopback receiver and waits for the flows to disappear after close. RSS comes from `ps` in KiB at specific points. It includes shared pages and allocator retention and does not measure peak memory or prove the absence of leaks.

## Local relay throughput

```sh
python3 -B scripts/verify-core.py "$FASTWAY_CORE_EXECUTABLE" --benchmark
```

The [relay test](../scripts/verify-core.py) alternates direct TCP and SOCKS5 over loopback. Each path transfers 128 MiB five times. It reports median Gbit/s and fails on a short read. Use `--relay-buffer-kib` to compare buffer sizes on the buffered path. On Linux, direct SOCKS5 connections can use [splice](../Core/src/splice.rs) instead. An encrypted remote proxy does different work.

## Routing and application UDP

Use [measure_rules.py](../Tests/Integration/measure_rules.py) and [measure_compat.py](../Tests/Integration/measure_compat.py) for the same workload on two revisions. Set `OLD_CORE` and `NEW_CORE` to the release executables. The UDP comparison uses an independently installed `MIHOMO` executable as its third process. All three use temporary directories and synthetic loopback peers.

```sh
python3 -B Tests/Integration/measure_rules.py "$OLD_CORE" "$NEW_CORE" --rounds 12 --setups 40
python3 -B Tests/Integration/measure_compat.py "$OLD_CORE" "$NEW_CORE" "$MIHOMO" \
    --rounds 12 --mib 128 --setups 40 --packets 120
python3 -B Tests/Integration/verify_udp_interop.py "$NEW_CORE" "$MIHOMO" --tls
```

Discard round zero. Compare the median and range of the per-round medians. Check the successful request counts, errors, and returned bytes before comparing times. The rule test expects a tagged CONNECT response from the selected node. It compares a catch-all and 20,000 ordered suffixes. Add `--baseline-rules` to include the earlier release in the indexed list and 11-process-rule tests. Rule matching happens on new flows. Process lookup cost depends on the host and its open sockets.

The relay test checks the destination and payload at a synthetic SOCKS5 node. Add `--baseline-udp` to test UDP on a baseline that supports SOCKS5 UDP ASSOCIATE. A UDP sample times a 1,200-byte echo through both local hops. The Python peers contribute to the result. The separate interoperability test checks 17 configurations with the peer running and again with it stopped. `--tls` uses OpenSSL 3 and a Cargo test build to trust a temporary certificate for 11 additional TLS and QUIC configurations. In a guest without Cargo, use `--tls-test-bin PATH` in place of `--tls` and supply the Core test executable for that guest. No test changes the system trust store or enables TUN. None measures your provider's bandwidth.

The stock Mihomo listeners forward the last hop through an authenticated IPv4 loopback fixture. On macOS and Linux, Mihomo's loop detector sometimes rejected a local TCP source port that matched one of its own UDP ports. On macOS a dual-stack wildcard socket also sometimes received the same port number as a bound IPv4 socket, and the reply reached the other socket. The fixture checks the destination, sends real UDP packets and verifies the reply source. It changes only the test peer's exit. Use `--mihomo-direct` to exercise the original path. The sing-box checks keep their original path. Timeouts are unchanged and case payloads are never retried.

For a second reference, point `SING_BOX` at a local sing-box executable with QUIC support (tested with v1.12.14, `with_quic`). This runs the same 17 cases online and offline and nine TLS/QUIC cases. The two TUIC 4 token cases are explicitly skipped here. Use the Mihomo run above to cover them.

```sh
python3 -B Tests/Integration/verify_udp_interop.py "$NEW_CORE" "$SING_BOX" --reference sing-box --tls
```

For a local import with 11 process rules and a country rule, run [measure_migration.py](../Tests/Integration/measure_migration.py) against the core inside the release app with bundled GeoIP data.

```sh
python3 -B Tests/Integration/measure_migration.py "$OLD_CORE" "$NEW_CORE" --rounds 30 --count 40
```

Each pass starts a new process and checks 40 replies from the selected loopback proxy. Compare the same single-rule profile on both revisions. The migration profile also exercises a country lookup after 11 process misses, then checks the first and following UDP packets separately. Use `--baseline-migration` to run it on both builds when both have the required rules and geodata. The IP in CONNECT is a label for the mock proxy. Discard round zero. Report the time to the ready message and the RSS in KiB from `ps` after the TCP requests. RSS includes shared resident pages.

## Public SSR

Run [the independent peer check](../Tests/Integration/verify_ssr_interop.py) with the external test prerequisites listed in that file. Run it from the repository root with synthetic profiles only. The reference servers run as child processes bound to loopback. A full pass covers 2,352 combinations. The [test adapter](../Tests/Integration/ssr_matrix_peer.py) adds AEAD record handling for nonstandard combinations and fastauth handling to a legacy Python peer. Run `--fastway-legacy` separately for 336 combinations of the two historical Fastway simple formats, 28 ciphers and 6 obfuscation modes. The adapter provides the old simple frames. Use `--parameters` separately for 18 additional user, interval, host list and custom header cases. Check that the reference libraries include IDEA, SEED and the other ciphers under test. Use the same peer paths and parameters for both benchmark revisions.

The command below runs one case at a time. For a concurrency check, call `exchange` from worker threads in one Python process. It takes a lock while setting up the listeners so another case cannot claim the port reserved for the child process. The lock is released before SOCKS negotiation and data transfer. Separate Python processes do not share this lock.

```sh
export FASTWAY_CORE_EXECUTABLE="$NEW_CORE"
python3 -B Tests/Integration/verify_ssr_interop.py --legacy "$EARLY" --modern "$MODERN" --mihomo "$MIHOMO" --matrix
python3 -B Tests/Integration/verify_ssr_interop.py --legacy "$EARLY" --modern "$MODERN" --mihomo "$MIHOMO" --parameters
python3 -B Tests/Integration/verify_ssr_interop.py --legacy "$EARLY" --modern "$MODERN" --mihomo "$MIHOMO" --fastway-legacy
python3 -B Tests/Integration/measure_ssr.py "$OLD_CORE" "$NEW_CORE" \
    --legacy "$EARLY" --modern "$MODERN" --mihomo "$MIHOMO" --rounds 12 --setups 20 --mib 4
```

Use a shared mode that both clients can actually reach. The default cases exercise plain origin with no encryption, AES-128-CFB and AES-256-GCM. Each round checks the connection chain, a 32-byte echo on new connections, and exact payloads in both directions. Discard round zero and report errors separately. The external Python or Mihomo listener and the test driver's copying cost contribute to throughput.

For repeated authentication, first check the default reference limit of 64 client identities. Some older clients use a fresh identity for every connection. If that limit interrupts the comparison, record the error and repeat with `--peer-clients 512` on the isolated test server. Both revisions share that limit and the same test fixture. This flag does not change Fastway's behavior.

If the local responder saturates a CPU core, record a second comparison with [simultaneous downloads](../Tests/Integration/measure_ssr_pair.py). Both releases start together with independent reference processes. They exchange peers every round. Each side checks the selected route and the exact bytes received. This also measures contention for local resources, so keep the sequential results alongside it.

```sh
python3 -B Tests/Integration/measure_ssr_pair.py "$OLD_CORE" "$NEW_CORE" \
    --legacy "$EARLY" --modern "$MODERN" --mihomo "$MIHOMO" \
    --sessions 24 --rounds 8 --mib 16
```

The defaults cover `none/auth_aes128_md5/plain` and `aes-256-ctr/auth_aes128_sha1/plain`. Use `--case cipher/protocol/obfs` for another combination. Exclude round zero from every session. Report the median within each session, the paired change between releases, the start skew and all errors. A run using the same executable on both sides measures variation in the fixture.

## Private gateway UDP and rolling upgrades

Only run these tests in a disposable Linux guest with **no network device except loopback**. Provision Python, OpenSSL 3, h2 4.3.0, iproute2 and the [test dependencies](../AGENTS.md#verify-the-change) before disconnecting it. Put one synthetic public IPv4 in the guest hosts file under both `private-gateway.test` and `private-gateway.test.`. Route its /32 locally to `lo` without assigning it to an interface. Map `closed-gateway.test` to `127.0.0.1` and `mixed-gateway.test` to both addresses, with and without trailing dots. In a glibc guest, set [`multi on`](https://man7.org/linux/man-pages/man5/host.conf.5.html) in the guest's `/etc/host.conf` so the test sees both entries. Use an address reserved for the duration of the isolated test. The scripts require a local route and check that only `lo` exists. Keep the gateway's normal destination policy enabled. The unprivileged test user must be able to bind TCP and UDP port 443 on that address inside this guest.

```sh
export FASTWAY_CORE_EXECUTABLE="$NEW_CORE" FASTWAY_SERVER_EXECUTABLE="$NEW_SERVER"
python3 -B Tests/Integration/verify_private_udp.py
python3 -B Tests/Integration/verify_private_quic_loss.py
python3 -B Tests/Integration/measure_gateway.py "$OLD_CORE" "$OLD_SERVER" "$NEW_CORE" "$NEW_SERVER" --rolling
python3 -B Tests/Integration/measure_gateway.py "$OLD_CORE" "$OLD_SERVER" "$NEW_CORE" "$NEW_SERVER" \
    --sessions 12 --rounds 8 --setups 20 --packets 100 --mib 4
```

The [concurrent private path test](../Tests/Integration/verify_private_udp.py) configures 20 nodes together. H2 and HTTP/1.1 use the primary port. The auxiliary port handles 14 TCP and four QUIC transports. The test selects each node in turn, keeps earlier TCP streams open, then routes UDP by destination port. It checks the payloads in both directions and the node and network for all 40 active flows. Private Hysteria 2 has a separate profile.

The [QUIC loss test](../Tests/Integration/verify_private_quic_loss.py) runs against the new client and server. After the handshake, the loopback fixture forwards all outer datagrams, then drops every 100th and then every 20th in each direction. For each stage and each of five private QUIC transports it checks 128 distinct 2 KiB application echoes, the original route, source and byte counts. It does not retry application messages or modify the host network. This checks delivery under periodic loss. It does not measure latency.

The rolling test uses build 32 as the older peer. For each of 21 pins it verifies TCP before and after a UDP attempt with only one end upgraded. The ordinary comparison alternates pairs of matching binaries. Each session starts fresh processes and alternates which revision starts first. Check the actual private transport and both directions of a transfer. By default, both peers finish all TCP measurements on a transport before the new pair measures UDP. Report the first datagram on a new association separately from subsequent 1,200-byte echoes. Discard round zero in each session. Compare on one CPU architecture with the same guest configuration, allowing any builds to finish first.

Build 34 keeps separate connections for application TCP and UDP on private H2 and QUIC transports. The verification script checks the first connection and subsequent reuse for each traffic type. The first UDP destination includes a separate authentication handshake. QUIC streams sharing one connection can have correlated throughput. Include multiple independent sessions, then repeat with identical binaries on both sides to measure variation. Use `--tcp-only` to leave UDP disabled at both ends. Use `--interleave-udp` for a separate run where the second pair also handles UDP between successive TCP rounds. That run measures a mixed workload.

## Paired privacy modes

The [browser and transport report](fwp-validation.zh-CN.md) compares `fwp-wg` and `fwp-h3` to archived Safari and Chrome controls and a fresh Chrome workload. Run `python3 -B docs/fwp-data/verify.py` and `python3 -B docs/fwp-data/transport.py` with Python 3.11 or later to check the aggregates offline. The [data guide](fwp-data/README.md) defines which bytes, completion times and observations belong to each comparison. The separate WireGuard peer below also checks strict DNS over TLS and failure without plaintext fallback.

Use a release build of the [paired gateway](../deploy/privacy.en.md) with its matching core. Set `OLD_CORE` to an absolute path to the release core built from `27d8e6e`. The reference peers need Go 1.26. Cache the pinned public modules before running the offline tests. The commands below use the repository's Python environment and OpenSSL 3.

```sh
export GOTOOLCHAIN=go1.26.12
for peer in privacy_wireguard privacy_masque; do
    (cd "Tests/Integration/$peer" && GOWORK=off go mod download && GOWORK=off go mod verify) || exit 1
done
export FASTWAY_CORE_EXECUTABLE="$PWD/Core/target/release/fastway-core"
export FASTWAY_SERVER_EXECUTABLE="$PWD/Server/target/release/fastway-server"
python3 -B Tests/Integration/test_private_privacy.py -v
python3 -B Tests/Integration/verify_privacy_wireguard.py -v
python3 -B Tests/Integration/verify_privacy_masque.py -v
python3 -B Tests/Integration/measure_private_privacy.py --baseline "$OLD_CORE" --seconds 5 --rounds 6
```

The [loopback comparison](../Tests/Integration/measure_private_privacy.py) starts each trial with a fresh core and a synthetic peer. Both WireGuard variants use the same independent wireguard-go backend. Only the protected path includes the paired gateway. The MASQUE path uses a separate quic-go peer, so its time includes a different echo implementation. The script prints executable hashes and aggregate measurements. It verifies the SOCKS reply address, echoed data, sequence numbers and peer counters. Report the first echo separately. The timed series sends 120 bytes every 20 ms for voice and 1,100 bytes every 5 ms for video. The order rotates each round and reverses between workloads.

Report the median and range of per-trial p50 and p95 round-trip times. Jitter here means the 95th percentile of the absolute difference between delays of consecutive sequence numbers. Count missed replies separately from arrivals over 100 ms for voice or 150 ms for video. These are synthetic workloads. Real calls can change rates and use a jitter buffer.

For gateway enforcement, run `python3 -B Tests/Integration/verify_privacy_linux.py -v` in the [isolated Linux guest](#private-gateway-udp-and-rolling-upgrades) with matching Linux executables. This verifies the production HTTP/3 server, post-resolution filtering, bidirectional TCP and UDP, and active expiry. The restart case stops the test gateway with an open UDP flow. It keeps the gateway down through a second association's routing deadline, then checks that only a new payload arrives after restart.

For a separate link comparison, put the client and echo service in separate network namespaces inside a disposable guest with no external network. Use the Linux kernel for both WireGuard backends. Apply 15 ms of delay each way and repeat with a 1.5 Mbit/s uplink limited to 12 packets. Measure one-way times using the same guest monotonic clock and sample interface counters after warmup. Check receiver totals, traffic through each tunnel, and queue drops. Keep these results separate from the macOS loopback series. See the [measurements and limitations](privacy-validation.zh-CN.md). Run `python3 -B docs/privacy-data/verify.py` to check the sanitized trial summaries offline.

## TUN packet worker

Run the [TCP regression tests](../Tunnel/src/tests.rs) first. They use synthetic packets and check the bytes that reach each peer. A timing benchmark cannot establish whether the last upload bytes arrived.

| Test | Expected result |
| --- | --- |
| `half_closed_tcp_expires_only_after_a_minute_without_data` | Progress resets the timer in either direction. The test advances a simulated clock. |
| `graceful_tcp_close_drains_a_backpressured_upload` | A slow upstream receives the buffered upload after a normal close. |
| `tcp_resumes_at_the_receive_window_edge_and_releases_a_reset_flow` | The sender respects the window, resumes and drops the relay after reset. |

```sh
(cd Tunnel && cargo test --locked --lib && cargo run --release --locked --example measure_packets)
```

The release benchmark uses a Unix datagram pair and checks addresses, virtual DNS names and payloads. It discards 64 warm-up replies before timing 1,024 queries or 1,200-byte echoes per transport. Record the median and p95 in microseconds. This covers the local worker and test peer together. It does not measure Android hardware, an upstream proxy or the time to release a cancelled request.

For Android cancellation, use the [disposable emulator procedure](../Android/README.md#check-the-package--核对安装包). The subscription fixture confirms the chosen proxy started the transfer and observes closure within three seconds after the test app closes its socket. Three seconds is a test deadline. The [half-close timer](guide.md#when-a-tcp-transfer-ends) serves a different purpose.

### Packet worker comparison for Android 0.2.3

The shared TCP window changed in the [Android 0.2.3 comparison](#android-023-on-a-local-vpn). We built the two Tunnel trees in separate Cargo target directories and timed the macOS worker as above. The first 20 pairs showed a variable UDP median. We retained those runs and added 100 pairs with balanced, randomized order. Each row covers 122,880 verified replies with zero errors. The p50 and p95 columns show medians across 120 rounds.

| Workload | Tunnel tree | p50 (µs) | p50 range (µs) | p95 (µs) |
| --- | --- | ---: | ---: | ---: |
| TCP | `673482927860` | 29.50 | 19.50–29.75 | 37.73 |
| TCP | `43e7be5d89f2` | 29.54 | 18.62–30.50 | 38.33 |
| UDP | `673482927860` | 23.06 | 14.75–23.88 | 30.27 |
| UDP | `43e7be5d89f2` | 23.50 | 18.21–24.33 | 30.19 |
| DNS | `673482927860` | 12.71 | 7.29–17.29 | 15.21 |
| DNS | `43e7be5d89f2` | 12.71 | 7.42–19.58 | 15.25 |

### Packet worker comparison for Android 0.2.2

These measurements use the macOS test peer. The baseline is commit `04513bf`. The table identifies both revisions by the first 12 characters of `git rev-parse HEAD:Tunnel` in their respective checkouts. We alternated the order of the two release binaries for 20 rounds. Each row covers 20,480 timed replies with zero errors. Each percentile column shows the median of the 20 per-round percentiles.

| Workload | Tunnel tree | p50 (µs) | p50 range (µs) | p95 (µs) |
| --- | --- | ---: | ---: | ---: |
| TCP | `67c826ef2ad8` | 27.33 | 23.46–28.46 | 34.33 |
| TCP | `673482927860` | 29.33 | 29.08–30.38 | 38.17 |
| UDP | `67c826ef2ad8` | 22.88 | 18.17–23.50 | 29.87 |
| UDP | `673482927860` | 23.56 | 18.17–23.92 | 29.88 |
| DNS | `67c826ef2ad8` | 12.27 | 7.13–19.42 | 14.35 |
| DNS | `673482927860` | 12.40 | 7.21–19.67 | 14.71 |

TCP p50 increased by about 2 µs (7.3%) on this workload. The comparison includes both the relay changes and updated dependencies. It cannot attribute the difference to a single change or predict phone throughput.

## Optional live HTTPS measurements

The following test sends real requests. Use it only where you have permission. Keep the node and network path fixed and use two different local proxy ports.

```sh
python3 -B Tests/Integration/measure_routing.py --ports "$OLD_PORT" "$NEW_PORT" --rounds 10
```

The [routing test](../Tests/Integration/measure_routing.py) checks public `robots.txt` files on Apple China, Baidu, ChatGPT, and OpenAI. Use `--openai` for ChatGPT and OpenAI pages or `--parallel` for concurrent requests to their two `robots.txt` files. To measure an already active TUN session, replace `--ports` and both ports with `--tun before` or `--tun after`. Report valid response counts, time to first byte at p50 and p90, and total time. Keep raw network logs private.
