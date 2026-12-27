<img src="docs/fastway.png" align="right" width="88" alt="">

# Fastway

[English](README.md) · 简体中文 · [使用指南](docs/guide.zh-CN.md) · [私人代理](deploy/private-proxy.md) · [性能实测](docs/benchmarks.zh-CN.md)

Fastway 是用 Swift 6 和 AppKit 开发的原生 macOS 代理客户端，Rust 内核也可以在 Linux 上独立运行。你可以启用系统代理，用 TUN 接管 TCP 和 DNS，或单独运行支持 HTTP、CONNECT 和 SOCKS5 的本地代理。

Fastway 把**建连性能和网络安全**放在首位。你可以使用自己的节点，也可以部署私人网关。哪些节点能看到连接目标、是否固定线路、私人节点不可达时能否使用备用订阅，都由你决定。

## 性能优化

| 测试场景 | 实测结果 | 优化方式 |
| --- | --- | --- |
| 主节点接受 TCP 连接后迟迟不回应 CONNECT | 从 0.2.3 到 0.2.10，收到响应的中位耗时从 **6.00 秒降到 405 毫秒** | 符合条件的自动组会在 400 毫秒后尝试另一条线路。主节点正常时没有连接备用节点 |
| 轮询 200 个节点、6 个策略组、20,001 条规则 | 完整快照为 **1,050,428 字节**，内容未变时增量响应仅 **136 字节** | 节点目录和规则分别记录版本，未变化的部分直接复用 |
| 1、3 或 6 个策略组对同样的 200 个节点测速 | 每种情况每轮都只发出 **200 次探测** | 同一节点、请求、预期状态和网络出口共用测速结果 |

以上结果来自搭载 Apple 芯片的 Mac 上的本地发布版测试。故障切换每版测了六轮，另两项各测了五轮。这些数字反映故障切换和本地开销，外网速度取决于实际网络和上游。[查看样本范围和复测命令](docs/benchmarks.zh-CN.md)。

Linux 上的 SOCKS5 直连 TCP 可用 `splice` 在内核中转发。加密连接仍经过对应协议处理。符合条件时，Fastway 还会测试多路复用，在收到真实回包后准备短时预连接。[了解额外请求和各项开关](docs/guide.zh-CN.md#优化开关)。

使用[私人代理](deploy/private-proxy.md#复用连接和选择直连域名)时，可以在节点上设置 `network: h2` 复用已认证的连接。另一个独立的顶层选项 `x-fastway-domestic-direct: true` 可让规则模式下清单内的国内域名走直连。两项都需手动开启。概览页按阶段统计主线连接失败次数，并显示有多少请求因连续网络故障而等待。统计使用实际请求，无需额外测速。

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

1. 在**设置**的**订阅管理**中保存可信的 Clash YAML 订阅地址，或点**导入配置**载入 YAML 或 JSON 文件。
2. 在**连接**页选择**系统代理**。若要接管忽略系统代理的应用，可选 **TUN 代理**。首次安装 TUN 服务需要管理员授权。
3. 确认当前线路和本地端口。在**节点**页可测速或固定节点。再次点击已选中的连接方式即可断开。关闭窗口后，Fastway 仍在菜单栏运行。

当前不转发通用 UDP 或 QUIC。[使用指南](docs/guide.zh-CN.md)介绍了分流、订阅刷新、网络恢复和 TUN 服务卸载。

### 独立运行内核

在 Linux 或 macOS 上构建内核，离线检查示例配置。

```sh
(cd Core && cargo build --release --locked)
Core/target/release/fastway-core --config examples/subscription.example.yaml --check
```

把示例复制到仓库外的 `~/.config/fastway/config.yaml`。将占位地址改为可信的 HTTPS 订阅地址，订阅内容应包含 `proxies` 列表。确保只有自己的账户能读取该文件，再启动内核。

```sh
Core/target/release/fastway-core --config "$HOME/.config/fastway/config.yaml"
```

示例监听 `127.0.0.1:7890`，macOS 应用会自行分配端口。离线检查不会下载订阅或验证节点连通性。Fastway 只支持部分 Clash 配置。交叉编译与既有树莓派环境的迁移说明见 [Linux ARM64 与网络监控](deploy/linux.md)。

## 开发与验证

在仓库根目录运行[本地检查](AGENTS.md#verify-the-change)和[性能测试](docs/benchmarks.zh-CN.md)。[持续集成](.github/workflows/verify.yml)覆盖 macOS、Linux 和 ARM64 交叉编译。提交问题或代码时请使用模拟数据。

## 许可证

Fastway 自有内容采用 [MIT + No Claude 1.0](LICENSE)（`LicenseRef-MITNC-1.0`）公开源码。该许可证限制了部分使用者，不符合 [OSI 开源定义](https://opensource.org/osd)。第三方代码保留原许可证。重新分发内核、TUN 辅助程序或应用包前，请先核对 [GPL 分发冲突和第三方声明](THIRD_PARTY.md)。
