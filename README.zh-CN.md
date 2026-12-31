<img src="docs/fastway.png" align="right" width="88" alt="">

# Fastway

[English](README.md) · 简体中文 · [使用指南](docs/guide.zh-CN.md) · [私人代理](deploy/private-proxy.md) · [性能实测](docs/benchmarks.zh-CN.md)

Fastway 是用 Swift 6 和 AppKit 开发的原生 macOS 代理客户端，Rust 内核也可以在 Linux 上独立运行。你可以启用系统代理，用 TUN 接管 TCP、UDP 和 DNS，或单独运行支持 HTTP、CONNECT 和 SOCKS5 的本地代理。

Fastway 把**建连性能和网络安全**放在首位。你可以使用自己的节点，也可以部署私人网关。哪些节点能看到连接目标、是否固定线路、私人节点不可达时能否使用备用订阅，都由你决定。

## 订阅导入与 21 种节点协议

在**设置** → **订阅管理**中粘贴可信的 HTTPS 订阅链接并保存，**无需选择订阅类型**。每次刷新时，Fastway 都会自动识别订阅格式，将各条记录转换为统一的内部节点模型，沿用本地策略组和分流规则。

支持 **Clash、Surge、Shadowrocket、Stash、Quantumult X、v2rayN、Surfboard** 的[常见订阅格式](docs/guide.zh-CN.md#订阅格式和节点协议)。

| 节点协议 | 连接说明 |
| --- | --- |
| Hysteria、Hysteria 2、TUIC v4/v5 | 均使用 QUIC。TUIC v4 使用令牌，v5 使用 UUID 和密码。 |
| AnyTLS v2、Snell v1–v5、Mieru v3 | 每个 TCP 流单独建立连接。 |
| Shadowsocks、ShadowsocksR | Shadowsocks 还支持 simple-obfs 和 v2ray-plugin 的 WebSocket 模式。[SSR 的 TCP 转发](docs/guide.zh-CN.md#shadowsocksr)支持 28 种加密方式、14 种协议和 6 种混淆。 |
| VMess、VLESS、Trojan | 支持 WebSocket、gRPC、HTTPUpgrade 和 XHTTP 等传输方式。VLESS 还支持 Reality 和 Vision。 |
| SSH | 需要指定服务器的 Ed25519 公钥或其 SHA256 指纹。 |
| HTTP、HTTPS、SOCKS4、SOCKS4a、SOCKS5 | SOCKS4 要求目标是 IPv4 地址。SOCKS4a 可将域名交给代理解析。 |
| HTTP/2 CONNECT、MASQUE、TrustTunnel、NaiveProxy | MASQUE 使用 HTTP/3。TrustTunnel 和 NaiveProxy 支持 HTTP/2 和 HTTP/3。 |

在**连接 → 当前线路**或**节点**页查看节点协议和配置的传输方式。私人节点的 `mTLS` 表示双向证书认证，`network: h2` 表示优先使用 HTTP/2。

使用本地 Clash 配置时，先断开连接，再选**导入配置**。保存前会校验进程规则、GEOIP、GEOSITE 和规则集。可以[单次运行本地分流脚本](docs/guide.zh-CN.md#导入本地-clash-配置)，预览影响后再决定是否保存。订阅链接仍只提供节点。

**应用 UDP** 可由 TUN 或 SOCKS5 UDP ASSOCIATE 转发。请在**节点**页查看 UDP 标记和[适用范围](docs/guide.zh-CN.md#udp-转发)。连接节点使用 QUIC 并不意味着这条线路能转发应用 UDP。

## 多订阅与多台 VPS

断开后，在**设置 → 订阅管理**点**新增订阅**，分别保存各来源的刷新间隔。普通订阅配置可将**选路策略**切到**自适应**。内核参考探测、真实建连耗时和下载速度，为每条新连接选一个节点。故障节点暂时退出自动选择，探测成功后重新参加。全部失效时停止转发，手动固定优先。

从[双订阅示例](examples/adaptive.example.yaml)或[两台私人网关与两个订阅](examples/multiple-gateways.example.yaml)开始。多台 VPS 分别配对，私人网关和订阅节点分组，用规则指定各自的目标。不同连接可以同时使用不同协议，单条连接不会叠加带宽。[查看配置、探测请求和恢复条件](docs/guide.zh-CN.md#多订阅与自适应选路)。

## 性能优化

| 测试场景 | 实测结果 | 优化方式 |
| --- | --- | --- |
| [并发新建 12 条私人 H2 隧道](docs/benchmarks.zh-CN.md#私人-h2-并发测试)，模拟往返延迟 120 毫秒 | 收到最后一份 1 KiB 回显的中位耗时从 **407.32 毫秒降到 274.91 毫秒** | 7 轮中，优化后每轮只用 1 条已认证的网关连接，优化前每轮用 2 条。新增 7 条隧道时两版表现接近。 |
| 主节点接受 TCP 连接后迟迟不回应 CONNECT | 从 0.2.3 到 0.2.10，收到响应的中位耗时从 **6.00 秒降到 405 毫秒** | 符合条件的自动组会在 400 毫秒后尝试另一条线路。主节点正常时没有连接备用节点 |
| 轮询 200 个节点、6 个策略组、20,001 条规则 | 完整快照为 **1,050,428 字节**，内容未变时增量响应仅 **136 字节** | 节点目录和规则分别记录版本，未变化的部分直接复用 |
| 1、3 或 6 个策略组对同样的 200 个节点测速 | 每种情况每轮都只发出 **200 次探测** | 同一节点、请求、预期状态和网络出口共用测速结果 |

以上结果来自搭载 Apple 芯片的 Mac 上的本地发布版测试。H2 对比测试跑了七轮，故障切换每版测了六轮，轮询和测速各测了五轮。这些数字反映故障切换和本地开销，外网速度取决于实际网络和上游。要比较下载速度，请在支持测速的节点旁点**下载**，确认向 `speed.cloudflare.com` 请求 1 MiB 数据。测试只经过该节点，不会更改选路。[查看样本范围和复测命令](docs/benchmarks.zh-CN.md)。

Linux 上的 SOCKS5 直连 TCP 可用 `splice` 在内核中转发。加密连接仍经过对应协议处理。符合条件时，Fastway 还会测试多路复用，在收到真实回包后准备短时预连接。[了解额外请求和各项开关](docs/guide.zh-CN.md#优化开关)。

## 私人网关

开发版提供两种[固定隐私模式](deploy/privacy.md)。高性能隐私模式使用 `network: fwp-wg`，HTTP/3 MASQUE 使用 `network: fwp-h3`。每种模式都需要专用网关和单节点本地配置。私人连接失败即停止，显式直连规则仍然有效。Fastway 隐藏该配置的逐条连接明细。

使用 `fwp-wg` 时，务必对公网关闭后端 UDP 51821。下文开放 WireGuard 端口的说明仅适用于旧版 H2 配置。配对时可为 WireGuard 隧道选用严格 DNS over TLS。HTTP/3 网关使用它的系统解析器。查看[Safari 和 Chrome 对照实测](docs/fwp-validation.zh-CN.md)及[此前的通话与故障恢复实测](docs/privacy-validation.zh-CN.md)。

在 Linux 网关上直接运行 `fastway-server`，也可从 Windows、Linux 或 macOS 通过 SSH 管理。服务和 CLI 集成在一个 Rust 二进制中，无需 Python，也无需开放管理端口。[首次部署](deploy/private-proxy.md#首次部署)介绍了配对和安装方法。

`fastway-server profile` 生成的配置使用 `network: h2`，多个请求可复用已认证的 TCP 连接。现有配置保持原样。省略 `network` 时仍使用 HTTP/1.1。

使用仅含一个已配对 H2 节点、没有订阅提供方的配置时，打开**服务器**或按 **⌘6** 即可[对比传输性能](docs/guide.zh-CN.md#对比私人协议)。切换只影响新连接，无需重连 TUN。选回**默认 H2** 可沿用配置中的分流和备用策略。

| 目标 | 设置方法 |
| --- | --- |
| 一个 systemd 服务运行 21 种配对传输 | [部署多进程 Linux 网关](deploy/private-proxy.md#用一个服务运行多个工作进程)。运行 `fastway-server plan --unified --workers 2 --json` 可预览每组两个工作进程和一个主进程的方案。Agent 可以使用 [`$fastway-vps`](.agents/skills/fastway-vps/SKILL.md)。 |
| 在 0.3.5 中按连接选择 H2 或 WireGuard | 使用独立密钥和 UDP 51821 [配对 WireGuard](deploy/wireguard-mac/README.md)。选择[按流量分流](docs/guide.zh-CN.md#按流量分流)，点击**应用设置**。日常浏览和已识别的 AI 服务走 H2，已知的视频和下载域名走 WireGuard。规则模式下，原有的直连和拒绝规则优先。 |
| 对比更多传输方式 | [多协议服务](deploy/private-proxy.md#增设多协议服务)沿用原证书，监听 TCP 和 UDP 8443。还可以[并行部署 QUIC BBR](deploy/private-proxy.md#quic-bbr)。 |
| 单独测试 Hysteria 2 | 保留 TCP 服务，在相同证书下[测试 UDP 443](deploy/private-proxy.md#并行测试-hysteria-2)。专用的[单节点配置](docs/guide.zh-CN.md#选择私人网关传输方式)不回退到 TCP，也不启用备用订阅。 |
| 转发应用 UDP | 21 种私人 TLS 传输均支持[转发应用 UDP](deploy/private-proxy.md#转发应用-udp)。在本地节点设置 `udp: true`，并在每个使用的网关服务上用 `--udp-ports` 放行目标端口。两端默认都关闭。 |

新配置允许在收到实际回包后为[指定网站预连接](deploy/private-proxy.md#使用范围)。同一域名的预连接反复闲置过期后，Fastway 会暂停补充。在配置顶层设置 `x-fastway-preconnect: false` 可关闭网站预连接，保留网关连接复用。

连续出现网络故障时，内核会延后下一次握手。**连接**页的[连接统计](docs/guide.zh-CN.md#读懂私人连接统计)显示各阶段的失败次数和因退避而等待的请求数，数据来自实际请求，无需额外测速。

规则模式下，开启 `x-fastway-domestic-direct: true` 可让[清单内的域名](deploy/private-proxy.md#复用连接和选择直连域名)使用本地网络和 DNS 直连。自动生成的私人配置默认关闭此项。

## 网络安全与封禁风险

- **控制出口**。[手动选路示例](examples/subscription.example.yaml)没有自动直连规则，也不会发起定时测速。在应用内通过订阅地址新建配置时，默认优化会让部分域名直连。请先在**规则**页确认实际路径。
- **了解谁能看到目标**。处理 TCP 时，`url-test` 组最多尝试三个候选节点，每个候选都可能看到目标地址。只有胜出的连接收到应用数据。`adaptive` 每次只选一个节点。Fastway 不重放请求。需要保持同一出口时，请固定可信节点。
- **双向验证身份**。私人网关的 TLS 传输采用 TLS 1.3 双向认证，客户端核对服务器证书中的 IP，私钥与配置分开保存。这些传输只转发公网 IPv4 的 TCP 80、443 和管理员明确放行的 UDP 端口。证书校验失败或认证后 CONNECT 被拒绝时，不会切换到[临时备用订阅](deploy/private-proxy.md#临时使用旧订阅作备用)。
- **留意隧道中断期间的出口**。[TUN 自动恢复](docs/guide.zh-CN.md#tun-自动恢复)默认开启。内核仍在运行时，三次恢复尝试前分别等待 5、10 和 20 秒。隧道中断期间，应用可能绕过 Fastway 直接联网。关闭**TUN 自动恢复**可停用重试和相应的 HTTPS 检查。
- **保护本地数据**。混合代理只监听 `127.0.0.1`，本机其他进程仍可使用它。TCP 控制接口需要令牌。不要公开订阅地址、个人配置、密钥、缓存或原始连接日志。

Fastway 无法保证匿名，也不能保证 IP 不被封、服务不限流或账号不受限制。请遵守所在网络和目标服务的使用规则。访问网站时请使用 HTTPS，上游仍可能看到目标等元数据。部分应用会绕过系统代理，断开连接后也可能恢复直连。

## 构建与使用

### macOS

应用的部署目标为 macOS 13 及以上。自行构建需要 macOS SDK、Swift 6、Python 3 和 rustup。三个 Rust 项目都锁定到 1.100.0。首次构建发布版会下载 Cargo 依赖和[指定版本的地理数据](THIRD_PARTY.md)。在仓库根目录运行以下命令。

```sh
./scripts/build-app.sh release
open dist/Fastway.app
```

脚本会打包应用、代理内核、恢复进程、本地脚本执行程序和 TUN 辅助程序，默认使用本地临时签名。界面语言为简体中文。

运行 `./scripts/package-app.sh` 可以生成本机安装包与 SHA-256 校验文件。脚本会展开安装包并校验内容，再写入 `dist/`。默认按本机架构构建。将 `FASTWAY_ARCH` 设为 `universal` 可构建通用包，也可指定 `arm64`（Apple 芯片）或 `x86_64`（Intel）。安装应用不会自动启用特权 TUN 服务。默认安装包没有 Developer ID Installer 签名，也未公证。详见[构建架构、签名和离线选项](docs/guide.zh-CN.md#本机安装包)。

1. 在**设置** → **订阅管理**中保存订阅链接。连接前可点**立即刷新**查看节点。导入本地 YAML 或 JSON 配置时，请选**导入配置**。
2. 在**连接**页选择**系统代理**。要接管其他应用的 TCP、UDP 和 DNS，可选 **TUN 代理**。安装或升级 TUN 服务需要管理员授权。
3. 确认当前线路和本地端口。在**节点**页可测速或固定节点。如果希望重启后保留选择，点[**记住节点**](docs/guide.zh-CN.md#记住节点)。再次点击已选中的连接方式即可断开。关闭窗口后，Fastway 仍在菜单栏运行。

隧道中断时，可在菜单栏打开 **TUN 事件记录** 查看原因。[使用指南](docs/guide.zh-CN.md)介绍了分流、订阅刷新、网络恢复和 TUN 服务卸载。

### 独立运行内核

在 Linux 或 macOS 上构建内核，离线检查示例配置。

```sh
(cd Core && cargo build --release --locked)
Core/target/release/fastway-core --config examples/subscription.example.yaml --check
```

把示例复制到仓库外的 `~/.config/fastway/config.yaml`。将占位地址改为可信的 HTTPS 订阅地址。内核会自动识别[订阅格式](docs/guide.zh-CN.md#订阅格式和节点协议)。确保只有自己的账户能读取该文件，再启动内核。

```sh
Core/target/release/fastway-core --config "$HOME/.config/fastway/config.yaml"
```

示例监听 `127.0.0.1:7890`，macOS 应用会自行分配端口。离线检查不会下载订阅或验证节点连通性。Fastway 只支持部分 Clash 配置。交叉编译与既有树莓派环境的迁移说明见 [Linux 构建与网络监控](deploy/linux.md)。可以为 ARM64 和 x86_64 [打包 Linux 内核与网关](deploy/linux.md#package-the-core-and-private-gateway)，同时生成许可说明和 SHA-256 校验文件。

## 开发与验证

在仓库根目录运行[本地检查](AGENTS.md#verify-the-change)和[性能测试](docs/benchmarks.zh-CN.md)。[持续集成](.github/workflows/verify.yml)覆盖 macOS、Linux 和 ARM64 交叉编译。提交问题或代码时请使用模拟数据。

[0.3.4 网络回归报告](docs/network-regressions.zh-CN.md)记录了 SSR 下载、私人 HTTP/1.1 建连和公共 UDP 互通的排查与验证过程，另附[配对测试数据](docs/network-regressions.csv)。

查看 [0.3.3 私人 UDP 和 SSR 验证报告](docs/private-udp-verification.zh-CN.md)及[性能对照数据](docs/private-udp-benchmarks.csv)。

[0.3.1 兼容性验证报告](docs/compatibility-verification.zh-CN.md)记录了安装包、分流、UDP、脚本和依赖变更的测试结果及未验证项。另附[性能对照数据](docs/compatibility-benchmarks.csv)。

## 许可证

Fastway 自有内容采用 [MIT + No Claude 1.0](LICENSE)（`LicenseRef-MITNC-1.0`）公开源码。该许可证限制了部分使用者，不符合 [OSI 开源定义](https://opensource.org/osd)。第三方代码保留原许可证。重新分发内核、TUN 辅助程序或应用包前，请先核对 [依赖检查、数据许可和第三方声明](THIRD_PARTY.md)。
