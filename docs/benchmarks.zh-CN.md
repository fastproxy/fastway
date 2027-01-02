# Fastway 性能实测

[返回首页](../README.zh-CN.md) · [English](benchmarks.md) · [本地测试](../AGENTS.md#verify-the-change)

先确定故障表现。探测网址能打开，业务连接仍可能失败。先统计失败次数和看到目标地址的节点，再比较成功样本的中位数。

| 现象 | 指标 | 对照条件 |
| --- | --- | --- |
| 探测成功，CONNECT 失败 | [自适应排除](#探测正常业务连接却失败时) | 相同目标与故障，每种策略 24 轮 |
| CONNECT 卡住 | [错开建连](#主节点卡住时多久能收到响应) | 主节点健康与延迟响应 |
| 并发请求收尾慢 | [最后一条 H2 回显的耗时](#私人-h2-并发测试) | 相同并发数与模拟往返延迟 |
| 界面轮询开销升高 | [字节数与探测次数](#状态轮询与测速去重) | 同一批节点、规则和组成员 |

两个版本分别按各自锁文件构建发布版。记录代码版本、样本数、失败数、中位数和范围，核对实际路径、对端计数与返回内容。回环开销、模拟链路和公网 HTTPS 耗时分开统计。页面加载结果见[浏览器实测](private-browser-study.zh-CN.md)。

## 先核对 Android 路径，再比较速度

### Android 0.2.5 分流验证

响应变快有可能是请求绕过了代理。对照时固定应用接管范围、模式、目标和节点。每条新连接先核对接收端，再纳入吞吐统计。

[移动端测试](../Core/src/mobile/tests.rs)用合成 GeoIP 数据将一个回环 IP 临时归为 CN，用本机服务接收流量。域名匹配测试无需访问微信。

```sh
(cd Core && cargo test --locked --features mobile --lib mobile::tests)
```

| 场景 | 预期结果 |
| --- | --- |
| 规则模式，命中地址库的纯 IP | 直连 TCP 和 UDP 接收端收到测试载荷。 |
| 规则模式，比较 `img.wechat.com` 与 `img.wechat.com.example` | 只有前者命中微信域名后缀。 |
| 全局模式，同一个被接管的应用 | 新连接交给自动策略组。 |
| 应用已排除 | 单独检查外部接收端。该请求不能用于测量隧道吞吐。 |

用空白模拟器分别运行[应用分流与订阅测试](../Android/README.md#verify-forwarding--核对实际转发)。应用选择测试只验证保存结果，实际流量去向还需核对接收端。

### 负载与接收端

按 [Android 验证步骤](../Android/README.md#verify-forwarding--核对实际转发)使用合成数据，分别记录三类结果。

| 负载 | 核对内容 |
| --- | --- |
| 订阅或本地配置 | 核对实际收包节点、DNS 结果、UDP 回复及 **流量** 页命中的规则。手动确认节点测速后会从 `speed.cloudflare.com` 下载 1 MiB。 |
| 配对网关 | 核对证书请求、服务器 IP 和 TCP 回复。手动确认协议对比后，每项经网关访问 `speed.cloudflare.com`，传输约 1.25 MiB。 |
| 服务中断 | 记录接管范围、VPN 接口是否保留及哪次重试恢复了转发。恢复后发起新请求。 |

前两种手动测速会访问外部服务，回环测试期间不要启动。报告记录 Android API、ABI、构建类型、轮数、失败次数、中位数与范围。设备序列号和真实订阅名称应保密。下方桌面测试数据不能用来推算手机提速。

### Android 0.2.3 本地 VPN 实测

复测时分别记录 APK 摘要和签名类型，用各自的 [JNI 构建产物](../Android/README.md#check-the-package--核对安装包)核对包内原生库。每组对照保持接收窗口、应用范围和屏幕状态一致。熄屏暂停采样时，仍要从接收端核对字节数。

两个 ARM64 发布构建使用同一台 Android 16 模拟器（API 36，4 个虚拟 CPU）。客户端通过系统 VPN 连接模拟器内固定的 HTTP CONNECT 节点。节点只接受指定的测试目标，每次请求都核对载荷、回执和流结束。0.2.2 和 0.2.3 的 APK SHA-256 前 12 位分别为 `fab15c2c23c8` 和 `dd41808ade23`。

两版交替安装，共三组，每次安装预热后测三轮。每版完成 2,682 次计时请求，错误为零。吞吐量列出九轮的中位数和范围，计时包含建连。CPU 时间取每轮 Fastway 各线程 `schedstat` 运行时间之和的中位数。

| 负载 | 0.2.2 吞吐量（Mbps） | 0.2.3 吞吐量（Mbps） | CPU 毫秒，旧版 → 新版 |
| --- | ---: | ---: | ---: |
| 单连接下载 128 MiB | 788.4（777.8–792.4） | 2,078.1（2,041.0–2,154.5） | 623 → 419 |
| 4 路并发下载，各 32 MiB | 1,364.7（1,319.5–1,394.0） | 1,882.3（1,814.0–1,914.7） | 691 → 529 |
| 单连接上传 64 MiB | 882.0（864.1–894.9） | 2,412.2（2,355.7–2,463.4） | 525 → 302 |
| 4 路并发上传，各 16 MiB | 1,874.4（1,823.4–1,910.0） | 2,167.3（2,022.1–2,215.9） | 380 → 329 |
| 串行下载 128 次，每次 4 KiB | 20.7（20.6–21.2） | 20.1（19.0–21.5） | 51 → 51 |
| 4 路各下载 40 次，每次 32 KiB | 368.8（340.4–381.4） | 422.0（409.1–430.8） | 66 → 58 |

扩大本地 TCP 窗口后，大文件传输提速，4 KiB 小请求没有明显改善。保持 128 条连接的六次测量中，原生堆新增分配从 20.03 MiB（19.71–20.29）降至 12.21 MiB（11.84–12.41）。如果收发两端持续积压，单条连接能缓存的数据量会比以前多。

另一次对照在熄屏期间进行，发送端总限速为 40 Mbps，每个请求先等待 40 毫秒再按固定速率发送。每版六轮共完成 294 次计时请求，错误为零。单连接下载 16 MiB 时，两版的实际速率均约为 39.5 Mbps，CPU 时间相近，中位数分别为 268.7 毫秒（255.8–272.2）和 264.4 毫秒（257.5–269.2）。改为四路各下载 12 次，每次 128 KiB、每路上限 10 Mbps，两版 CPU 时间中位数分别为 174.7 毫秒（164.4–183.2）和 175.0 毫秒（169.3–189.7）。

熄屏空闲时测了三段，每段 24 秒。0.2.2 的 Fastway 主线程分别被调度 24、25、24 次，0.2.3 三段均为零。调度次数只能反映线程活动。实际续航和公网速度需要在手机及所用网络上另测。

## 双栈验证

使用发布版内核和网关，在[本地测试环境](../AGENTS.md#verify-the-change)运行下列命令。[测试对端](../Tests/Integration/test_private_dual_stack.py)只在回环地址接收连接。核对证书拒绝、备用地址尝试和实际收到目标的对端。分别记录入口和目标的地址族，报告中不写真实 IP 或证书路径。

```sh
python3 -B -m unittest discover -s Tests/Integration -p 'test_private_dual_stack.py' -v
```

## 测量延迟前先验证公司选路

[公司 VPN 测试](../Tests/Integration/test_company_vpn.py)验证实际路径与会话行为。整套用例的运行时间包含证书生成和模拟故障，不能用来估算吞吐。

先构建发布版内核并激活[测试环境](../AGENTS.md#verify-the-change)。在 Mac 上安装 OpenConnect 和 OpenSSL 3，再运行回环测试。测试使用临时网关和生成的凭据。

```sh
export FASTWAY_CORE_EXECUTABLE="$PWD/Core/target/release/fastway-core"
export FASTWAY_OPENCONNECT_EXECUTABLE="$(command -v openconnect)"
export OPENSSL="$(brew --prefix openssl@3)/bin/openssl"
"$FASTWAY_OPENCONNECT_EXECUTABLE" --version &&
  python3 -B -m unittest discover -s Tests/Integration -p 'test_company_vpn.py' -v
```

检查是否有用例跳过。证书错误或网关中断时，确认普通代理没有收到公司目标。VPN 未下发 DNS 时，验证公司域名失败而允许的 IP 仍可访问。物理网络变化后，确认旧登录已结束。报告只记录汇总结果，测试文件和日志都不要写入真实公司目标或凭据。

## 探测正常，业务连接却失败时

[自适应选路测试](../Tests/Integration/measure_adaptive.py)让两条线路一直正常响应探测，主线只对实际目标的 CONNECT 断开连接。每轮轮换三组测试的顺序，同时核对响应来源和哪些节点收到了目标地址。基线版本为 `1802d998ceb1`，新版源码对应提交 `fc08f21`，`Core/src` 摘要为 `a98dfec065c1`，计算方法见下方命令。

| 故障期间的策略 | 成功 / 失败 | 主线 / 备用线路收到的 CONNECT 数 | 成功请求耗时中位数 | 取值范围 |
| --- | ---: | ---: | ---: | ---: |
| 基线 `url-test` | 24 / 0 | 24 / 24 | 0.450 ms | 0.412–0.529 ms |
| 新版 `url-test` | 24 / 0 | 24 / 24 | 0.448 ms | 0.405–0.535 ms |
| 新版 `adaptive` | 22 / 2 | 2 / 22 | 0.332 ms | 0.300–0.388 ms |

`adaptive` 前两次请求返回 502，此后 22 次只走备用线路。`url-test` 每次都向两条线路发送了目标地址，只有备用线路收到应用数据。故障前和恢复探测成功后，三组各自的 24 次请求均只走主线。全部 216 次观测的响应和路径均符合预期。耗时仅涵盖本机回环往返，无法据此推算公网速度。

在两个干净的工作目录分别构建 `1802d998ceb1` 和 `fc08f21`。将 `OLD_CORE` 和 `NEW_CORE` 分别设置为对应发布版内核的绝对路径。在新版工作目录运行以下命令。

```sh
(cd Core && git ls-files --cached --others --exclude-standard -- src | LC_ALL=C sort | xargs shasum -a 256 | shasum -a 256)
python3 -B Tests/Integration/measure_adaptive.py "$OLD_CORE" "$NEW_CORE" --rounds 24
```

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

## 私人 H2 并发测试

同一条私人 H2 连接还有空位时，新内核会继续复用。原内核已有 8 条隧道时可能再做一次网关握手。两版均使用 `18813d8` 上同一组本地 0.3.1 改动构建。测试前后的源码指纹分别为 `af61da641542` 和 `cf09cb05ddc0`。对 `Core`、`Server` 和 `Shared` 的 211 个输入文件逐个执行 `shasum -a 256`，用仓库相对路径，按字节排序输出行，再计算 SHA-256，取前 12 位。

将 `H2_BEFORE` 和 `H2_AFTER` 分别指向优化前后支持 H2 的发布版内核。沿用上面的 Python 环境，从仓库根目录运行。

```sh
for rtt in 40 120; do
  for n in 7 8 12 24; do
    .build/h2-tests/bin/python -B Tests/Integration/measure_private.py \
      "$H2_BEFORE" "$H2_AFTER" --burst "$n" --rtt-ms "$rtt" --rounds 7 || exit 1
  done
done
```

每轮每版重新启动内核，交替先后顺序。保持一条已完成回传的隧道，再并发访问不同合成目标。计时从放行并发请求到收齐最后一份 1 KiB 回包。两版共核对 1,428 条计时隧道和 112 条预热隧道，目标、H2 协商和内容均正确，失败 0 次。仅对 TCP 建连后的数据加延迟。表中为毫秒中位数和最小至最大值，节省比例取逐轮结果的中位数。

| RTT | 新增隧道 | 原 H2 | 新 H2 | 节省 | 新版更快 |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 40 ms | 7 | 109.66 (99.55–122.57) | 112.85 (106.13–126.82) | −3.5% | 1/7 |
| 40 ms | 8 | 157.19 (113.52–162.95) | 116.07 (107.28–130.67) | 18.9% | 6/7 |
| 40 ms | 12 | 162.78 (149.19–175.66) | 116.16 (110.95–120.57) | 28.6% | 7/7 |
| 40 ms | 24 | 163.57 (154.89–178.64) | 128.06 (115.58–137.49) | 22.8% | 7/7 |
| 120 ms | 7 | 276.73 (268.84–292.63) | 274.49 (265.65–281.20) | 1.6% | 4/7 |
| 120 ms | 8 | 284.82 (271.30–426.73) | 273.90 (263.92–281.01) | 6.5% | 6/7 |
| 120 ms | 12 | 407.32 (401.78–414.11) | 274.91 (257.53–289.39) | 32.4% | 7/7 |
| 120 ms | 24 | 407.27 (397.30–419.78) | 286.41 (259.92–295.85) | 29.5% | 7/7 |

新增 7 条时两版都只用一条网关连接。新增 8 条时，能否立即获得建连锁影响原版的选择。原版在 40 和 120 ms 档分别有 5 轮和 3 轮建立第二条连接。新增 12 或 24 条时，原版每轮都建第二条，新版每轮都只用一条。[Chrome 复测](private-browser-study.zh-CN.md#私人-h2-优化复测)另计 TCP 建连时间，并覆盖并发、上传、下载和流量特征。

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
swiftc -swift-version 6 -package-name Fastway -O -parse-as-library Sources/FastwayCore/*.swift \
    Tests/Integration/SnapshotBenchmark.swift -o "$samples/decode"
"$samples/decode" "$samples"
```

### 启动、控制请求和套接字内存

在仓库根目录运行 [measure_control.py](../Tests/Integration/measure_control.py)，传入两个发布版内核。每次启动独立进程，每轮交替执行顺序。每行 JSON 对应一个版本、一种负载和一轮测量。保持规则数据、硬件和文件描述符上限一致。舍弃第零轮。若缺少样本、进程异常退出或有请求出错，不使用该组结果。比较其余各轮的中位数和范围。

```sh
python3 -B Tests/Integration/measure_control.py "$OLD_CORE" "$NEW_CORE" --rounds 9
python3 -B Tests/Integration/measure_control.py "$OLD_CORE" "$NEW_CORE" \
    --workload json yaml --rounds 2 --stress 90
```

JSON 和 YAML 使用相同的 200 个节点、6 个策略组和 20,001 条规则。启动计时到内核就绪为止。首次状态计时包含解码完整响应。单次控制请求计时到收到完整正文为止，随后才校验结果。每个接口先预热两次，记录随后九次读取的中位数。额外的压力读取在计时结束后执行。

TCP 测试保持 128 条并发连接，逐条核验接收端标记。UDP 测试保持 192 个关联，每个关联与回环接收端核对四次往返数据，关闭后等待连接记录消失。RSS 通过 `ps` 在指定时刻读取，单位为 KiB，包含共享页和分配器保留的内存。它不能反映峰值，也不能证明没有内存泄漏。

## 本地回环转发吞吐

```sh
python3 -B scripts/verify-core.py "$FASTWAY_CORE_EXECUTABLE" --benchmark
```

[转发测试](../scripts/verify-core.py)交替测量直连 TCP 和 SOCKS5。每条路径传输五轮，每轮 128 MiB。脚本以 Gbit/s 报告中位数，数据提前截断时会失败。可用 `--relay-buffer-kib` 对比普通转发缓冲区。Linux 的 SOCKS5 直连路径可使用 [splice](../Core/src/splice.rs)，加密节点则需要额外的协议处理。

## 分流与应用 UDP

用 [measure_rules.py](../Tests/Integration/measure_rules.py) 和 [measure_compat.py](../Tests/Integration/measure_compat.py) 给两版内核施加相同负载。把 `OLD_CORE`、`NEW_CORE` 设为两版发布程序的路径，`MIHOMO` 指向独立安装的对照程序。测试仅使用临时目录和本机模拟节点。

```sh
python3 -B Tests/Integration/measure_rules.py "$OLD_CORE" "$NEW_CORE" --rounds 12 --setups 40
python3 -B Tests/Integration/measure_compat.py "$OLD_CORE" "$NEW_CORE" "$MIHOMO" \
    --rounds 12 --mib 128 --setups 40 --packets 120
python3 -B Tests/Integration/verify_udp_interop.py "$NEW_CORE" "$MIHOMO" --tls
```

排除预热的第 0 轮，再对各轮中位数取中位数和范围。比较时间前先核对成功数、错误和回传内容。分流测试要求收到指定节点的 CONNECT 回包标记，两版都测单条兜底规则和 20,000 条有序域名后缀。若旧版支持索引规则集和进程分流，可加 `--baseline-rules` 让它也测规则集和 11 条进程规则。新建流时才匹配规则，进程查询耗时取决于系统和已打开的套接字数量。

转发测试在本地 SOCKS5 节点核对目标和载荷。若旧版支持 SOCKS5 UDP ASSOCIATE，可加 `--baseline-udp` 比较两版 UDP。每个样本包含 1,200 字节经两段本地链路往返的时间。结果也包含 Python 测试端的开销。独立互通测试会分别在节点运行和关闭时检查 17 种配置。`--tls` 用 OpenSSL 3 生成临时证书，由 Cargo 测试程序单独信任该证书，另测 11 种 TLS 和 QUIC 配置。虚拟机没有 Cargo 时，可改用 `--tls-test-bin PATH` 指向对应架构的 Core 测试程序。以上测试均不改系统信任、不启用 TUN，结果不能代表订阅节点的实际带宽。

测试中的原版 Mihomo 监听器通过需要认证的 IPv4 回环服务完成最后一跳。在 macOS 和 Linux 上，本地 TCP 源端口与 Mihomo 自己的 UDP 端口重合时，Mihomo 有时会把请求判为回环并拒绝。macOS 还曾给双栈通配套接字和已绑定的 IPv4 套接字分配相同端口，导致回包交给另一方。测试服务会核对目标、发出真实 UDP 报文并检查回包来源。这项调整只影响测试对端的出口。加 `--mihomo-direct` 可复测原路径。sing-box 沿用原路径。正式收发的超时保持不变，失败不重试。

要换一个独立对端交叉验证，可把 `SING_BOX` 指向支持 QUIC 的本地 sing-box（已测 v1.12.14，构建标记为 `with_quic`）。同样在节点运行和关闭时各测 17 组，另测 9 组 TLS 和 QUIC。该命令会明确跳过两组使用令牌的 TUIC 4 配置，由上面的 Mihomo 测试覆盖。

```sh
python3 -B Tests/Integration/verify_udp_interop.py "$NEW_CORE" "$SING_BOX" --reference sing-box --tls
```

用 [measure_migration.py](../Tests/Integration/measure_migration.py) 复测包含 11 条进程规则和一条国家规则的配置。请把 `NEW_CORE` 指向带 GEOIP 数据的发布版应用内核。

```sh
python3 -B Tests/Integration/measure_migration.py "$OLD_CORE" "$NEW_CORE" --rounds 30 --count 40
```

每轮启动新进程，核对来自指定回环节点的 40 个应答。两版都先测只有一条规则的配置。新版本另测 11 条进程规则均未匹配后命中国家规则的情况，并分别计时 UDP 首包和后续包。两版都支持这些规则且带有地理数据时，可加 `--baseline-migration` 比较两版的迁移配置。CONNECT 里的 IP 只用作模拟节点的测试标签。去掉第 0 轮，统计进程就绪耗时和 TCP 请求完成后 `ps` 返回的 RSS。RSS 单位为 KiB，包含驻留的共享页面。

## 公共 SSR

在仓库根目录运行[互通测试](../Tests/Integration/verify_ssr_interop.py)。按脚本开头的说明准备两套独立的 Python 参考程序和 Mihomo，分别设置 `EARLY`、`MODERN`、`MIHOMO`。测试只使用合成配置，对端以独立进程监听回环地址。`--matrix` 会检查 2,352 种组合，其中部分组合使用[测试适配器](../Tests/Integration/ssr_matrix_peer.py)补充 AEAD 记录处理或旧版缺少的 fastauth 解码。`--fastway-legacy` 使用适配器模拟两个 Fastway 旧格式，与 28 种加密方式和 6 种混淆交叉，另测 336 组。`--parameters` 另测 18 组带有用户身份、时间间隔、主机名列表或自定义请求头的配置。参考程序的加密库必须启用 IDEA、SEED 等所测算法。

下方命令逐组运行。如需检查并发，可在同一个 Python 进程的多个工作线程中调用 `exchange`。测试脚本在启动监听器时加锁，避免其他用例抢占正在交给子进程绑定的端口。开始 SOCKS 协商和数据传输之前就会释放锁。不同 Python 进程之间不共享这把锁。

```sh
export FASTWAY_CORE_EXECUTABLE="$NEW_CORE"
python3 -B Tests/Integration/verify_ssr_interop.py --legacy "$EARLY" --modern "$MODERN" --mihomo "$MIHOMO" --matrix
python3 -B Tests/Integration/verify_ssr_interop.py --legacy "$EARLY" --modern "$MODERN" --mihomo "$MIHOMO" --parameters
python3 -B Tests/Integration/verify_ssr_interop.py --legacy "$EARLY" --modern "$MODERN" --mihomo "$MIHOMO" --fastway-legacy
python3 -B Tests/Integration/measure_ssr.py "$OLD_CORE" "$NEW_CORE" \
    --legacy "$EARLY" --modern "$MODERN" --mihomo "$MIHOMO" --rounds 12 --setups 20 --mib 4
```

对比两版都能连接的模式，保持参考程序和参数相同。默认使用 `origin` 和 `plain`，分别搭配 `none`、AES-128-CFB 和 AES-256-GCM。每轮核对实际链路、新连接的 32 字节回显和双向载荷。排除第 0 轮并单独报告错误。测量包含对端处理和测试程序复制数据的开销。

连续测试带认证的协议时，先使用参考程序默认的 64 个客户端身份上限。部分旧客户端每次连接都分配新身份。如果测试受此限制，保留失败记录，再用 `--peer-clients 512` 调整隔离测试端的容量后复测。两版共用同一个测试端和上限，Fastway 自身的设置不变。

当本机参考服务占满一个 CPU 核心时，再加做一组[同步下载对照](../Tests/Integration/measure_ssr_pair.py)。两版各用独立的参考进程，同时开始下载，每轮交换对端。两边都要核实所选链路和全部接收字节。同步测试也会受到本机资源竞争影响，请同时保留串行结果。

```sh
python3 -B Tests/Integration/measure_ssr_pair.py "$OLD_CORE" "$NEW_CORE" \
    --legacy "$EARLY" --modern "$MODERN" --mihomo "$MIHOMO" \
    --sessions 24 --rounds 8 --mib 16
```

默认测试 `none/auth_aes128_md5/plain` 和 `aes-256-ctr/auth_aes128_sha1/plain`。用 `--case 加密方式/协议/混淆` 指定其他组合。每个会话排除第 0 轮，先取会话内的中位数，再统计两版的配对变化，并报告起始时差和所有错误。将两端指向同一个可执行文件，可以估计测试本身的波动。

## 私人网关 UDP 和滚动升级

仅在**只有回环接口的临时 Linux 虚拟机**内运行。提前准备 Python、OpenSSL 3、h2 4.3.0、iproute2 和[其余测试依赖](../AGENTS.md#verify-the-change)。在虚拟机内选一个测试专用的公网 IPv4 地址，为其设置经 `lo` 的本地 /32 路由，勿将其分配给网卡。将下列名称及对应的末尾带点形式写入虚拟机的 hosts 文件。

| 名称 | 地址 |
| --- | --- |
| `private-gateway.test` | 测试专用地址 |
| `closed-gateway.test` | `127.0.0.1` |
| `mixed-gateway.test` | 以上两个地址各一行 |

使用 glibc 时，在虚拟机的 `/etc/host.conf` 设置 [`multi on`](https://man7.org/linux/man-pages/man5/host.conf.5.html)，以便查到两条记录。确保虚拟机内的普通测试用户可以在该测试地址绑定 TCP 和 UDP 443。测试会检查接口和本地路由，保留网关正常的目标地址限制。将 `OLD_SERVER` 和 `NEW_SERVER` 分别指向对应网关程序。

```sh
export FASTWAY_CORE_EXECUTABLE="$NEW_CORE" FASTWAY_SERVER_EXECUTABLE="$NEW_SERVER"
python3 -B Tests/Integration/verify_private_udp.py
python3 -B Tests/Integration/verify_private_quic_loss.py
python3 -B Tests/Integration/measure_gateway.py "$OLD_CORE" "$OLD_SERVER" "$NEW_CORE" "$NEW_SERVER" --rolling
python3 -B Tests/Integration/measure_gateway.py "$OLD_CORE" "$OLD_SERVER" "$NEW_CORE" "$NEW_SERVER" \
    --sessions 12 --rounds 8 --setups 20 --packets 100 --mib 4
```

[私人线路并发测试](../Tests/Integration/verify_private_udp.py)在同一份配置里定义 20 条线路，主端口使用 H2 和 HTTP/1.1，辅助端口使用 14 种 TCP 传输与 4 种 QUIC 传输。逐次固定线路并保持之前的 TCP 流，再用目标端口规则分别转发 UDP。测试逐条核对双向数据，并检查 40 条活跃流的类型和节点。私人 Hysteria 2 使用单独配置。

[QUIC 丢包测试](../Tests/Integration/verify_private_quic_loss.py)使用新版两端。握手后先转发全部外层数据报，再在各方向每 100 个丢 1 个、每 20 个丢 1 个。五种私人 QUIC 传输各跑三个阶段，每阶段逐条检查 128 个有独立序号的 2 KiB 应用回显、原始选路、来源和字节计数。测试端不会重发应用消息或修改宿主网络。该测试只核对周期性丢包下的交付情况，不测时延。

滚动升级以构建 32 为旧端，分别只升级客户端和服务端。固定选择 21 种传输，逐一核对尝试 UDP 前后的 TCP 收发。常规性能测试使用同版配对的客户端和网关。每个会话重新启动进程，交替两版的启动顺序，检查实际传输和双向数据。默认两版都完成该传输的 TCP 测量后，新版再测 UDP。将新关联的首包与后续 1,200 字节回显分开统计。每个会话排除第 0 轮，保持架构和虚拟机配置不变，等构建结束后再测量。

构建 34 的私人 H2 和 QUIC 传输分别复用应用 TCP 和 UDP 的连接。验证脚本会检查两类流量的首次建连和后续复用。首个 UDP 目标的耗时包含独立的身份校验。共享一条 QUIC 连接的同类流可能一起变快或变慢。请测量多个独立会话，再用同版程序对照估计波动。用 `--tcp-only` 关闭两端 UDP，或另用 `--interleave-udp` 让后一组程序在相邻 TCP 测量之间额外处理 UDP，单独报告混合负载结果。

## 固定隐私模式

[浏览器和通话对照](fwp-validation.zh-CN.md)比较 `fwp-wg`、`fwp-h3` 与 Safari 和 Chrome 的实测结果。用 Python 3.11 或更新版本运行 `python3 -B docs/fwp-data/verify.py` 和 `python3 -B docs/fwp-data/transport.py`，按[数据说明](fwp-data/README.md)核对汇总。独立 WireGuard 对端还验证严格 DNS over TLS 失败后不会回退到明文。

从同一版本构建[专用网关](../deploy/privacy.md)与内核。`OLD_CORE` 指向提交 `27d8e6e` 的发布版内核绝对路径。准备 Go 1.26、项目 Python 环境和 OpenSSL 3。以下命令先联网获取并验证锁定的 Go 模块，再在回环环境运行测试。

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

[回环测试](../Tests/Integration/measure_private_privacy.py)每轮重新启动内核。两条 WireGuard 路径共用同一独立 wireguard-go 后端，受保护路径另经配对网关。MASQUE 使用 quic-go 对端，计时包含不同回显实现的开销。核对可执行文件哈希、SOCKS 回复地址、内容、序号及对端计数。首包单列。语音每 20 毫秒发 120 字节，视频每 5 毫秒发 1,100 字节。每轮轮换顺序，切换负载时反转顺序。

逐轮记录往返延迟 p50、p95，汇总中位数和范围。用相邻序号延迟差绝对值的 p95 表示抖动。区分缺包与迟到，语音超过 100 毫秒、视频超过 150 毫秒算迟到。实际通话会调整码率并使用抖动缓冲。

在[隔离的 Linux 虚拟机](#私人网关-udp-和滚动升级)中用对应 Linux 构建运行 `python3 -B Tests/Integration/verify_privacy_linux.py -v`。检查 HTTP/3、域名解析后的过滤、双向 TCP 和 UDP 以及活动会话过期。重启用例要求恢复后只送达新数据。

模拟链路时，使用无外网的临时虚拟机，在不同网络命名空间内放置客户端和回显服务。两个 WireGuard 后端都用 Linux 内核。每个方向增加 15 毫秒延迟，再以 1.5 Mbit/s 上行和 12 包队列复测。用同一单调时钟计算单程耗时。预热后检查收包、接口计数及队列丢包。结果与 macOS 回环分列，见[实测与限制](privacy-validation.zh-CN.md)。运行 `python3 -B docs/privacy-data/verify.py` 可离线核对逐轮摘要。

## TUN 数据包转发

先运行 [TCP 回归测试](../Tunnel/src/tests.rs)。测试使用合成数据包，核对两端实际收到的字节。单看耗时无法判断最后一段上传数据是否送达。

| 用例 | 验证目标 |
| --- | --- |
| `half_closed_tcp_expires_only_after_a_minute_without_data` | 使用模拟时钟，检查任一方向的数据进展能否重置计时。 |
| `graceful_tcp_close_drains_a_backpressured_upload` | 正常关闭后，较慢的上游仍收到已缓冲的上传内容。 |
| `tcp_resumes_at_the_receive_window_edge_and_releases_a_reset_flow` | 发送端遵守接收窗口，恢复传输后能在连接重置时释放任务。 |

```sh
(cd Tunnel && cargo test --locked --lib && cargo run --release --locked --example measure_packets)
```

发布版基准用一对 Unix 数据报套接字模拟收发，核对地址、虚拟 DNS 域名和载荷。每项丢弃 64 次预热结果，再测量 1,024 次查询或 1,200 字节回显。以微秒记录中位数与 p95。结果包含本地转发器和测试对端的开销，不能推算手机硬件性能、上游代理延迟或取消请求后的释放时间。

要验证 Android 取消下载，请按[一次性模拟器步骤](../Android/README.md#check-the-package--核对安装包)运行订阅测试。用例先确认选中的代理已经开始传输，再检查测试应用关闭套接字后，代理端能否在三秒内观察到连接结束。三秒是测试等待上限。[半关闭空闲计时](guide.zh-CN.md#tcp-传输何时结束)用于另一种情况。

### Android 0.2.3 的转发器对照

[Android 0.2.3 本地 VPN 实测](#android-023-本地-vpn-实测)涉及共用 TCP 窗口的调整。两个 Tunnel 版本使用独立的 Cargo 输出目录构建，在 macOS 上按上文步骤测量。前 20 组 UDP 中位数波动较大，保留全部结果后，按新旧版各先跑一半的随机顺序追加 100 组。每行都有 122,880 个通过校验的回复，错误为零。p50 和 p95 列为 120 轮对应分位数的中位数。

| 负载 | Tunnel 目录版本 | p50（微秒） | p50 范围（微秒） | p95（微秒） |
| --- | --- | ---: | ---: | ---: |
| TCP | `673482927860` | 29.50 | 19.50–29.75 | 37.73 |
| TCP | `43e7be5d89f2` | 29.54 | 18.62–30.50 | 38.33 |
| UDP | `673482927860` | 23.06 | 14.75–23.88 | 30.27 |
| UDP | `43e7be5d89f2` | 23.50 | 18.21–24.33 | 30.19 |
| DNS | `673482927860` | 12.71 | 7.29–17.29 | 15.21 |
| DNS | `43e7be5d89f2` | 12.71 | 7.42–19.58 | 15.25 |

### Android 0.2.2 的转发器对照

本次使用 macOS 本地测试对端。基线为提交 `04513bf`。表中版本标识是各自工作目录运行 `git rev-parse HEAD:Tunnel` 得到的前 12 位。两份发布版程序逐轮交换先后顺序，共运行 20 轮。每行涵盖 20,480 次计时回复，错误数为零。p50、p95 两列分别取各轮对应百分位数的中位数。

| 负载 | Tunnel 目录版本 | p50（微秒） | p50 范围（微秒） | p95（微秒） |
| --- | --- | ---: | ---: | ---: |
| TCP | `67c826ef2ad8` | 27.33 | 23.46–28.46 | 34.33 |
| TCP | `673482927860` | 29.33 | 29.08–30.38 | 38.17 |
| UDP | `67c826ef2ad8` | 22.88 | 18.17–23.50 | 29.87 |
| UDP | `673482927860` | 23.56 | 18.17–23.92 | 29.88 |
| DNS | `67c826ef2ad8` | 12.27 | 7.13–19.42 | 14.35 |
| DNS | `673482927860` | 12.40 | 7.21–19.67 | 14.71 |

这组负载的 TCP p50 增加约 2 微秒（7.3%）。对照包含转发逻辑和依赖版本的同时变化，无法将差异归因于某一项，也不能据此推算手机吞吐。

## 可选的真实 HTTPS 测试

以下命令会访问公网。请仅在获准的网络中运行。使用相同节点和网络出口，指定两个不同的本地代理端口。

```sh
python3 -B Tests/Integration/measure_routing.py --ports "$OLD_PORT" "$NEW_PORT" --rounds 10
```

[网页测试](../Tests/Integration/measure_routing.py)默认访问苹果中国、百度、ChatGPT 和 OpenAI 的公开 `robots.txt`。加 `--openai` 可测 ChatGPT 和 OpenAI 的公开页面，或用 `--parallel` 并发请求两站的 `robots.txt`。测试已连接的 TUN 时，用 `--tun before` 或 `--tun after` 替换 `--ports` 及两个端口。记录有效响应数、首字节时间的 P50 和 P90，以及总耗时。不要公开原始网络日志。
