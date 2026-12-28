# Measuring Fastway

[Back to the README](../README.md) · [简体中文](benchmarks.zh-CN.md) · [Test suite](../AGENTS.md#verify-the-change)

These measurements used local processes on a Mac with Apple silicon running macOS. The Rust binaries were release builds with their own lockfiles. The tests used synthetic profiles and loopback servers. They did not use a live subscription, TUN, or the public internet.

The [private gateway study](private-browser-study.md) compares Safari and Chrome page loads, connection reuse, and traffic privacy. It reports public network results separately.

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
swiftc -swift-version 6 -O -parse-as-library Sources/FastwayCore/*.swift \
    Tests/Integration/SnapshotBenchmark.swift -o "$samples/decode"
"$samples/decode" "$samples"
```

## Local relay throughput

```sh
python3 -B scripts/verify-core.py "$FASTWAY_CORE_EXECUTABLE" --benchmark
```

The [relay test](../scripts/verify-core.py) alternates direct TCP and SOCKS5 over loopback. Each path transfers 128 MiB five times. It reports median Gbit/s and fails on a short read. Use `--relay-buffer-kib` to compare buffer sizes on the buffered path. On Linux, direct SOCKS5 connections can use [splice](../Core/src/splice.rs) instead. An encrypted remote proxy does different work.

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

## Optional live HTTPS measurements

The following test sends real requests. Use it only where you have permission. Keep the node and network path fixed and use two different local proxy ports.

```sh
python3 -B Tests/Integration/measure_routing.py --ports "$OLD_PORT" "$NEW_PORT" --rounds 10
```

The [routing test](../Tests/Integration/measure_routing.py) checks public `robots.txt` files on Apple China, Baidu, ChatGPT, and OpenAI. Use `--openai` for ChatGPT and OpenAI pages or `--parallel` for concurrent requests to their two `robots.txt` files. To measure an already active TUN session, replace `--ports` and both ports with `--tun before` or `--tun after`. Report valid response counts, time to first byte at p50 and p90, and total time. Keep raw network logs private.
