# Fastway 性能实测

[返回首页](../README.zh-CN.md) · [English](benchmarks.md) · [本地测试](../AGENTS.md#verify-the-change)

测试在搭载 Apple 芯片的 Mac 上运行，操作系统为 macOS。两个版本分别使用各自的锁文件构建发布版。实测使用模拟配置与本地回环服务，未接入真实订阅、TUN 或公网。

[私人网关传输研究](private-browser-study.zh-CN.md)比较了 Safari 和 Chrome 的页面加载、连接复用与流量隐私。公网测量结果单独列出。

## 主节点卡住时，多久能收到响应

本地测试中，Fastway 0.2.10 约 **405 毫秒**就能收到备用节点的响应，0.2.3 约需 **6 秒**。主节点正常时，两版耗时范围重叠，测不出明确差异。

| 主节点状态 | 对应应用版本 | 中位耗时 | 取值范围 | 有效请求 | 主节点 / 备用节点建连次数 |
| --- | --- | ---: | ---: | ---: | ---: |
| 卡住 | 0.2.3 | 6,004.48 ms | 6,003.17 至 6,005.18 ms | 6 / 6 | 6 / 6 |
| 卡住 | 0.2.10 | 404.71 ms | 403.66 至 406.04 ms | 6 / 6 | 6 / 6 |
| 正常 | 0.2.3 | 1.21 ms | 0.91 至 2.00 ms | 6 / 6 | 6 / 0 |
| 正常 | 0.2.10 | 1.25 ms | 0.93 至 1.38 ms | 6 / 6 | 6 / 0 |

[对照脚本](../Tests/Integration/measure_failover.py)让两个内核使用相同的双节点 `url-test` 配置。首次测速完成后，脚本核对首选节点，每轮交替两个版本的测试顺序。计时从客户端连接本地代理前开始，到客户端通过隧道收到上游返回的身份标识为止。24 次请求的响应来源和上游建连次数都符合预期。

模拟卡顿时，主节点接受 TCP 连接，但七秒内不回复 CONNECT。旧版会等到六秒建连超时。[当前实现](../Core/src/state/dial.rs)允许在 400 毫秒后尝试另一个符合条件的入口。另一次独立观测中，模拟服务收到两次 CONNECT 的时间差分别为 6,004 毫秒和 403 毫秒。主要差异来自等待备用建连的时间。这项测试无法推算外网吞吐或模型生成速度。

### 复测故障切换

在仓库根目录使用 Python 3。将 `OLD_CORE` 指向单独构建的 Fastway 0.2.3 发布版内核。下列命令会构建当前检出的版本。要复现表中的对照，请使用 0.2.10 的源码。

```sh
(cd Core && cargo build --release --locked)
NEW_CORE="$PWD/Core/target/release/fastway-core"
python3 -B Tests/Integration/measure_failover.py "$OLD_CORE" "$NEW_CORE" --rounds 6
```

脚本逐行输出 JSON，包含轮次、版本、主节点状态、建连次数、响应来源、校验结果和耗时。请按主节点状态分别比较。请求失败或走错线路时，本次对照无效。只有当前版本时，可运行 `python3 -B Tests/Integration/test_failover.py -v` 检查选路行为。

## 状态轮询与测速去重

[本地测试](../Tests/Integration/measure.py)生成 200 个节点、6 个策略组和 20,001 条规则。先读取完整的 `/status`，再带上相同的目录和规则版本请求 `/updates`。五次测试中，每次完整 JSON 响应体都是 **1,050,428 字节**，每次增量响应体都是 **136 字节**。数值不含 HTTP 头。目录或规则变化时，响应会变大。

Swift 会复用已经解码的部分。[解码测试](../Tests/Integration/SnapshotBenchmark.swift)核对规则数、组数和各组节点数。两段脚本统计轮询和解码耗时时都先预热四次，再取随后 21 次的中位数。

同一脚本还会在模拟代理端统计实际请求数。1、3、6 个组共用同样的 200 个节点、测速地址、预期状态和网络出口。五次测试中，每种情况每轮都只收到 **200 次探测**，每个组都取得了延迟结果。不同测速条件和额外的站点复测会增加请求。

```sh
(cd Core && cargo build --release --locked)
export FASTWAY_CORE_EXECUTABLE="$PWD/Core/target/release/fastway-core"
samples="$(mktemp -d)"
python3 -B Tests/Integration/measure.py "$samples"
```

在 macOS 上使用同一目录的样本测量 Swift 解码开销。

```sh
swiftc -swift-version 6 -O -parse-as-library Sources/FastwayCore/*.swift \
    Tests/Integration/SnapshotBenchmark.swift -o "$samples/decode"
"$samples/decode" "$samples"
```

## 本地回环转发吞吐

```sh
python3 -B scripts/verify-core.py "$FASTWAY_CORE_EXECUTABLE" --benchmark
```

[转发测试](../scripts/verify-core.py)交替测量直连 TCP 和 SOCKS5。每条路径传输五轮，每轮 128 MiB。脚本以 Gbit/s 报告中位数，数据提前截断时会失败。可用 `--relay-buffer-kib` 对比普通转发缓冲区。Linux 的 SOCKS5 直连路径可使用 [splice](../Core/src/splice.rs)，加密节点则需要额外的协议处理。

## 私人代理连接复用

[对照脚本](../Tests/Integration/measure_private.py)使用 0.2.10 和 0.2.11 的发布版内核、临时测试证书、本机 HTTP/1.1 和 HTTP/2 服务。将 `OLD_CORE` 指向 0.2.10 的发布版内核，使用支持 TLS 1.3 的 Python，必要时设置 `OPENSSL` 指向 OpenSSL 3。

```sh
python3 -m venv .build/h2-tests
.build/h2-tests/bin/python -m pip install 'h2==4.3.0'
(cd Core && cargo build --release --locked)
(cd Server && cargo build --release --locked)
NEW_CORE="$PWD/Core/target/release/fastway-core"
.build/h2-tests/bin/python -B Tests/Integration/test_private_h2.py -v
.build/h2-tests/bin/python -B Tests/Integration/measure_private.py "$OLD_CORE" "$NEW_CORE" --rounds 12 --rtt-ms 160
```

每轮交替运行新旧客户端，连接一个新目标，核对 CONNECT 目标和回传的 4 个字节。第一轮包含冷启动。`dial_ms` 统计到代理确认 CONNECT 的耗时，`total_ms` 包含回传耗时，`transports` 记录到本地模拟链路的累计连接数。两个方向的数据分别等待设置往返时间的一半。本地 TCP 握手、DNS 和远端处理未计入模拟延迟。用 `--rtt-ms 0` 可以对照本地开销。该结果无法推算公网下载速度或封锁风险。

## 可选的真实 HTTPS 测试

以下命令会访问公网。请仅在获准的网络中运行。使用相同节点和网络出口，指定两个不同的本地代理端口。

```sh
python3 -B Tests/Integration/measure_routing.py --ports "$OLD_PORT" "$NEW_PORT" --rounds 10
```

[网页测试](../Tests/Integration/measure_routing.py)默认访问苹果中国、百度、ChatGPT 和 OpenAI 的公开 `robots.txt`。加 `--openai` 可测 ChatGPT 和 OpenAI 的公开页面，或用 `--parallel` 并发请求两站的 `robots.txt`。测试已连接的 TUN 时，用 `--tun before` 或 `--tun after` 替换 `--ports` 及两个端口。记录有效响应数、首字节时间的 P50 和 P90，以及总耗时。不要公开原始网络日志。
