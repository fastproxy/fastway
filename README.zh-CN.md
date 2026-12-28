<img src="docs/fastway.png" align="right" width="88" alt="">

# Fastway

[English](README.md) · 简体中文 · [使用指南](docs/guide.zh-CN.md) · [私人代理](deploy/private-proxy.md) · [性能实测](docs/benchmarks.zh-CN.md)

Fastway 是用 Swift 6 和 AppKit 开发的原生 macOS 代理客户端，Rust 内核也可以在 Linux 上独立运行。你可以启用系统代理，用 TUN 接管 TCP 和 DNS，或单独运行支持 HTTP、CONNECT 和 SOCKS5 的本地代理。

Fastway 把**建连性能和网络安全**放在首位。你可以使用自己的节点，也可以部署私人网关。哪些节点能看到连接目标、是否固定线路、私人节点不可达时能否使用备用订阅，都由你决定。

## 订阅导入与 21 种节点协议

在**设置** → **订阅管理**中粘贴可信的 HTTPS 订阅链接并保存，**无需选择订阅类型**。每次刷新时，Fastway 都会自动识别订阅格式，将各条记录转换为统一的内部节点模型，沿用本地策略组和分流规则。

支持 **Clash、Surge、Shadowrocket、Stash、Quantumult X、v2rayN、Surfboard** 的[常见订阅格式](docs/guide.zh-CN.md#订阅格式和节点协议)。

| 节点协议 | 连接说明 |
| --- | --- |
| Hysteria、Hysteria 2、TUIC v4/v5 | 均使用 QUIC。TUIC v4 使用令牌，v5 使用 UUID 和密码。 |
| AnyTLS v2、Snell v1–v5、Mieru v3 | 每个 TCP 流单独建立连接。 |
| Shadowsocks、ShadowsocksR | Shadowsocks 还支持 simple-obfs 和 v2ray-plugin 的 WebSocket 模式。 |
| VMess、VLESS、Trojan | 支持 WebSocket、gRPC、HTTPUpgrade 和 XHTTP 等传输方式。VLESS 还支持 Reality 和 Vision。 |
| SSH | 需要指定服务器的 Ed25519 公钥或其 SHA256 指纹。 |
| HTTP、HTTPS、SOCKS4、SOCKS4a、SOCKS5 | SOCKS4 要求目标是 IPv4 地址。SOCKS4a 可将域名交给代理解析。 |
| HTTP/2 CONNECT、MASQUE、TrustTunnel、NaiveProxy | MASQUE 使用 HTTP/3。TrustTunnel 和 NaiveProxy 支持 HTTP/2 和 HTTP/3。 |

在**连接 → 当前线路**或**节点**页查看节点协议和配置的传输方式。私人节点的 `mTLS` 表示双向证书认证，`network: h2` 表示优先使用 HTTP/2。

Fastway 只转发应用的 TCP 流量。通过 QUIC 或 HTTP/3 连接上游需要允许 UDP 出站。应用发出的通用 UDP 和 QUIC 流量不在转发范围内。

## 性能优化

| 测试场景 | 实测结果 | 优化方式 |
| --- | --- | --- |
| 主节点接受 TCP 连接后迟迟不回应 CONNECT | 从 0.2.3 到 0.2.10，收到响应的中位耗时从 **6.00 秒降到 405 毫秒** | 符合条件的自动组会在 400 毫秒后尝试另一条线路。主节点正常时没有连接备用节点 |
| 轮询 200 个节点、6 个策略组、20,001 条规则 | 完整快照为 **1,050,428 字节**，内容未变时增量响应仅 **136 字节** | 节点目录和规则分别记录版本，未变化的部分直接复用 |
| 1、3 或 6 个策略组对同样的 200 个节点测速 | 每种情况每轮都只发出 **200 次探测** | 同一节点、请求、预期状态和网络出口共用测速结果 |

以上结果来自搭载 Apple 芯片的 Mac 上的本地发布版测试。故障切换每版测了六轮，另两项各测了五轮。这些数字反映故障切换和本地开销，外网速度取决于实际网络和上游。[查看样本范围和复测命令](docs/benchmarks.zh-CN.md)。

Linux 上的 SOCKS5 直连 TCP 可用 `splice` 在内核中转发。加密连接仍经过对应协议处理。符合条件时，Fastway 还会测试多路复用，在收到真实回包后准备短时预连接。[了解额外请求和各项开关](docs/guide.zh-CN.md#优化开关)。

## 私人网关

默认使用基于 TCP 的 HTTP/1.1。设置 `network: h2` 可复用已认证的连接。从 0.2.13 起，可以保留 TCP 服务，同时[通过 UDP 443 测试 Hysteria 2](deploy/private-proxy.md#并行测试-hysteria-2)。两项服务共用原有证书。Hysteria 2 测试使用独立的单节点配置，失败时不会切回 TCP 或启用备用订阅。[对比三种传输方式](docs/guide.zh-CN.md#选择私人网关传输方式)。

从 0.3.0 起，在已配对的单节点 H2 配置下，打开**服务器**或按 **⌘6**，即可[对比传输性能和切换新连接](docs/guide.zh-CN.md#对比私人协议)，无需重连 TUN。**默认 H2** 保留配置中的分流和备用策略。可选的[多协议服务](deploy/private-proxy.md#增设多协议服务)使用原证书，监听 TCP 和 UDP 8443。

同一域名的预连接反复闲置过期后，Fastway 会暂停补充。连续出现网络故障时，内核会延后下一次握手。**连接**页的[连接统计](docs/guide.zh-CN.md#读懂私人连接统计)显示各阶段的失败次数和因退避而等待的请求数，数据来自实际请求，无需额外测速。

规则模式下，开启 `x-fastway-domestic-direct: true` 可让[清单内的域名](deploy/private-proxy.md#复用连接和选择直连域名)使用本地网络和 DNS 直连。自动生成的私人配置默认关闭此项。

## 网络安全与封禁风险

- **控制出口**。[手动选路示例](examples/subscription.example.yaml)没有自动直连规则，也不会发起定时测速。在应用内通过订阅地址新建配置时，默认优化会让部分域名直连。请先在**规则**页确认实际路径。
- **了解谁能看到目标**。自动组最多尝试三个候选节点。每个候选都可能看到目标地址，只有胜出的连接收到应用数据。Fastway 不重放请求。需要让某个组只走一条线路时，请固定可信节点。
- **双向验证身份**。私人代理采用 TLS 1.3 双向认证，客户端核对服务器证书中的 IP，私钥与配置分开保存。网关只转发公网 IPv4 的 TCP 80 和 443。证书校验失败或认证后 CONNECT 被拒绝时，不会切换到[临时备用订阅](deploy/private-proxy.md#临时使用旧订阅作备用)。
- **保护本地数据**。混合代理只监听 `127.0.0.1`，本机其他进程仍可使用它。TCP 控制接口需要令牌。不要公开订阅地址、个人配置、密钥、缓存或原始连接日志。

Fastway 无法保证匿名，也不能保证 IP 不被封、服务不限流或账号不受限制。请遵守所在网络和目标服务的使用规则。访问网站时请使用 HTTPS，上游仍可能看到目标等元数据。部分应用会绕过系统代理，断开连接后也可能恢复直连。

## 构建与使用

### macOS

需要 macOS 15 或更高版本、Swift 6 和 rustup。三个 Rust 项目都锁定到 1.100.0。首次构建需要能访问 Cargo 依赖和 GitHub。在仓库根目录运行以下命令。

```sh
./scripts/build-app.sh release
open dist/Fastway.app
```

脚本会打包应用、代理内核、恢复进程和 TUN 辅助程序，默认使用本地临时签名。界面语言为简体中文。

1. 在**设置** → **订阅管理**中保存订阅链接。连接前可点**立即刷新**查看节点。导入本地 YAML 或 JSON 配置时，请选**导入配置**。
2. 在**连接**页选择**系统代理**。若要接管忽略系统代理的应用，可选 **TUN 代理**。首次安装 TUN 服务需要管理员授权。
3. 确认当前线路和本地端口。在**节点**页可测速或固定节点。再次点击已选中的连接方式即可断开。关闭窗口后，Fastway 仍在菜单栏运行。

[使用指南](docs/guide.zh-CN.md)介绍了分流、订阅刷新、网络恢复和 TUN 服务卸载。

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

示例监听 `127.0.0.1:7890`，macOS 应用会自行分配端口。离线检查不会下载订阅或验证节点连通性。Fastway 只支持部分 Clash 配置。交叉编译与既有树莓派环境的迁移说明见 [Linux ARM64 与网络监控](deploy/linux.md)。

## 开发与验证

在仓库根目录运行[本地检查](AGENTS.md#verify-the-change)和[性能测试](docs/benchmarks.zh-CN.md)。[持续集成](.github/workflows/verify.yml)覆盖 macOS、Linux 和 ARM64 交叉编译。提交问题或代码时请使用模拟数据。

## 许可证

Fastway 自有内容采用 [MIT + No Claude 1.0](LICENSE)（`LicenseRef-MITNC-1.0`）公开源码。该许可证限制了部分使用者，不符合 [OSI 开源定义](https://opensource.org/osd)。第三方代码保留原许可证。重新分发内核、TUN 辅助程序或应用包前，请先核对 [GPL 分发冲突和第三方声明](THIRD_PARTY.md)。
