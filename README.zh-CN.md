<img src="docs/fastway.png" align="right" width="88" alt="">

# Fastway

[English](README.md) · 简体中文 · [使用指南](docs/guide.zh-CN.md) · [私人代理](deploy/private-proxy.md) · [性能实测](docs/benchmarks.zh-CN.md)

Fastway 可以把流量交给订阅节点或自建网关。Android VPN 和 Mac 客户端共用 Rust 内核，也可以在 Linux 上单独运行内核。先确定哪些应用进入隧道，再决定哪些节点能看到目标地址。

**Android 0.2.5（构建 7）** 支持[按应用名称或包名连续搜索](Android/README.md#构建-7-的变化)，切换搜索词时保留勾选。

**升级前请核对直连范围。** 即使在 0.2.4 关闭了国内直连，升级后标准订阅的规则模式也会通过本机网络直连国内 IP 和部分微信域名。目标服务能看到本机网络的出口 IP。固定节点只对分配到该组的流量生效。要让 VPN 接管的新连接走代理，可选择 **全局**，或[自行指定规则](docs/guide.zh-CN.md#核对手机上的实际线路)。

| 设备 | 使用入口 | 流量接入方式 |
| --- | --- | --- |
| Android 13 及以上，ARM64 | [构建 APK](Android/README.md#build) · [首次连接](#在-android-上开始使用) | 系统 VPN，可按应用选择 |
| macOS 13 及以上 | [AppKit 客户端](#在-mac-上开始使用) | 系统代理或 TUN，可配合[公司 VPN](#接入公司-vpn) |
| Apple 芯片，macOS 27 | [SwiftUI 预览版](#swiftui-客户端预览) | 桌面或菜单栏模式 |
| Linux | [独立内核](deploy/linux.md) · [私人网关](deploy/private-proxy.md) | 本地 HTTP、SOCKS 代理或已配对的服务端 |

## 在 Android 上开始使用

1. 准备运行 Android 13 或更新版本的 ARM64 手机，安装前核对 APK 签名。[构建说明](Android/README.md#build)列出了调试 APK 和未签名发布包的区别。
2. 点 **添加订阅**，保存可信的 HTTPS 地址，Fastway 会立即获取节点。已有本地 YAML 或 JSON 时，选 **导入配置**，预览后再确认替换。
3. 在 **设置 → 应用分流** 中选择纳入 VPN 的应用。点 **连接** 并同意系统请求。到 **节点** 核对线路，再到 **流量** 查看一条新连接。

默认接管除 Fastway 外的全部应用。未接管的应用和订阅刷新使用设备网络。[查看 DNS、恢复和订阅地址保护](Android/README.md#导入配置与流量范围)。

如果自己管理服务器，先断开连接，再[单独配对手机](Android/README.md#私人网关)。该模式只转发到公网 IPv4 的 TCP 80 和 443。需要应用 UDP 时，使用支持 UDP 的订阅或导入配置。

## 在 Mac 上开始使用

在 macOS 13 或更新版本安装 Swift 6、macOS SDK、Python 3 和 rustup。在仓库根目录执行以下命令。首次发布构建会下载依赖和指定版本的规则数据。

```sh
./scripts/build-app.sh release
open dist/Fastway.app
```

1. 断开连接，打开 **设置 → 订阅管理**。保存可信的 HTTPS 订阅链接，点 **立即刷新**，在 **节点** 页核对结果。已有本地 YAML 或 JSON 文件时，选 **导入配置**。
2. 打开 **连接**。应用遵循 macOS 代理设置时，选 **系统代理**。要接管多种应用的 TCP、UDP 和 DNS，选 **TUN 代理**。安装 TUN 服务需要管理员批准。
3. 核对 **当前线路** 和本机端口。再次点击正在使用的连接方式即可断开。关闭窗口后，应用仍在菜单栏运行。

参阅[安装包、签名与离线构建](docs/guide.zh-CN.md#本机安装包)，或[独立运行内核](deploy/linux.md#build-the-standalone-core)。

### SwiftUI 客户端预览

[`Client/`](docs/macos-client.zh-CN.md) 中的新客户端需要搭载 Apple 芯片并运行 macOS 27 的 Mac，以及 Xcode 27、rustup 和 [XcodeGen](https://github.com/yonaskolb/XcodeGen)。界面支持英文、简体中文和繁体中文，并提供快捷指令、控制中心开关和用于设置路由模式的专注模式过滤器。系统代理和 TUN 连接尚未在真实网络中验证。可在**设置 → 网络**关闭 TUN 自动恢复及相应的[连通性检查](docs/guide.zh-CN.md#tun-自动恢复)。

```sh
./Client/scripts/build-client.sh release
open Client/.build/xcode/Build/Products/Release/Fastway.app
```

两个 Mac 客户端共用同一配置目录，同一时间只能有一个建立连接。公司 VPN 离线时，预览版会阻止对已配置公司目标的访问。请使用 AppKit 客户端配置并登录公司 VPN。

Debug 和 Release 均使用真实内核，示例数据仅用于测试。Release 构建会在本地缓存为空时下载并校验指定版本的 GeoIP 和 GeoSite 文件。使用独立配置进行回环测试且不修改系统代理时，请按[隔离启动说明](docs/macos-client.zh-CN.md#71-启动和本地验证)运行 Debug 版。

## 接入公司 VPN

以下操作使用 macOS AppKit 客户端。Android 版暂不提供 OpenConnect。

公司允许使用 OpenConnect 和分流模式，且网关支持 Cisco AnyConnect SSL VPN 时，可单独安装 OpenConnect。在 Fastway 断开时按 **⌘7**，保存网关、证书和批准的公司目标。连接系统代理或 TUN 后，回到 **公司 VPN** 页面登录。

**哪些流量受保护？** 公司 VPN 离线时，Fastway 会阻止它收到的公司目标请求，不会交给订阅节点或私人网关。绕过 Fastway 的应用不受这项保护。断开 Fastway 本身后，保护随之结束。[核对选路、DNS 和登录要求](docs/guide.zh-CN.md#公司-vpn)。

## 哪些节点能看到目标地址？

对于公司目标以外的请求，规则模式先按目标决定使用哪个组。手动固定节点后，组内优先使用该节点。

| 目标 | 选择 | 出现故障时 |
| --- | --- | --- |
| 自己选择节点 | [`select`](examples/subscription.example.yaml) | 组内不定时测速，需要手动改选。 |
| 每条新 TCP 连接只向一个节点发送目标地址 | [`adaptive`](examples/adaptive.example.yaml) | 最近一次探测失败或连续两次网络建连失败后，暂停自动选用该节点。当前请求可能失败。探测成功后可重新参与选路。 |
| 建连时允许尝试其他可用节点 | `url-test` | 最多三个候选节点能看到目标地址，只有胜出的节点收到应用数据。 |

在 **设置 → 订阅管理 → 新增订阅** 中添加其他来源。各订阅独立刷新。标准订阅配置可在 **选路策略** 中选择 **自适应**。如果所有候选节点都被排除，自动转发就会停止。[了解探测、实际建连和下载速率如何影响选择](docs/guide.zh-CN.md#多订阅与自适应选路)。

使用[两台网关和两个订阅](examples/multiple-gateways.example.yaml)时，先分别配对网关。私人节点和订阅节点要放在不同的自适应组。示例把 `work-b.example.com` 固定到 VPS-B，把 `downloads.example.com` 交给订阅组，其余目标走私人组。请在仓库外的副本中替换示例地址、订阅链接和规则。

## 订阅格式与 21 种节点协议

Fastway 自动识别 Clash、Surge、Shadowrocket、Stash、Quantumult X、v2rayN 和 Surfboard 的常见订阅格式。刷新时把节点转换为统一模型，保留本地规则。[查看协议选项与限制](docs/guide.zh-CN.md#订阅格式和节点协议)。

| 节点协议 | 连接说明 |
| --- | --- |
| Hysteria、Hysteria 2、TUIC v4/v5 | 均使用 QUIC。TUIC v4 使用令牌，v5 使用 UUID 和密码。 |
| AnyTLS v2、Snell v1–v5、Mieru v3 | 每个 TCP 流单独建立连接。 |
| Shadowsocks、ShadowsocksR | Shadowsocks 还支持 simple-obfs 和 v2ray-plugin 的 WebSocket 模式。[SSR 的 TCP 转发](docs/guide.zh-CN.md#shadowsocksr)支持 28 种加密方式、14 种协议和 6 种混淆。 |
| VMess、VLESS、Trojan | 支持 WebSocket、gRPC、HTTPUpgrade 和 XHTTP 等传输方式。VLESS 还支持 Reality 和 Vision。 |
| SSH | 需要指定服务器的 Ed25519 公钥或其 SHA256 指纹。 |
| HTTP、HTTPS、SOCKS4、SOCKS4a、SOCKS5 | SOCKS4 要求目标是 IPv4 地址。SOCKS4a 可将域名交给代理解析。 |
| HTTP/2 CONNECT、MASQUE、TrustTunnel、NaiveProxy | MASQUE 使用 HTTP/3。TrustTunnel 和 NaiveProxy 支持 HTTP/2 和 HTTP/3。 |

在 **节点** 页查看应用 UDP 支持情况。到节点的传输使用 QUIC，也要单独确认该节点能否转发 UDP。入口可选 [TUN 或 SOCKS5 UDP ASSOCIATE](docs/guide.zh-CN.md#udp-转发)。

## 自建私人网关

网关能提供的传输方式多于手机当前支持的范围。以下传输和 UDP 设置适用于 Mac，[Android 配对模式](Android/README.md#私人网关)有独立的目标限制。

- 用 `fastway-server` [配对设备](deploy/private-proxy.md#首次部署)。生成的 H2 配置复用经过 TLS 1.3 双向认证的连接。私人节点省略 `network` 时使用 HTTP/1.1。
- [预览由一个 Linux 服务管理的多个工作进程](deploy/private-proxy.md#用一个服务运行多个工作进程)。可在本机或通过 SSH 管理。要[转发应用 UDP](deploy/private-proxy.md#转发应用-udp)，需要为节点设置 `udp: true`，并在网关放行目标端口。
- 单台配对的 H2 网关可[对比传输方式](docs/guide.zh-CN.md#对比私人协议)或[配对原生 WireGuard](deploy/wireguard-mac/README.md)。独立的 [`fwp-wg` 和 `fwp-h3` 配置](deploy/privacy.md)使用专用监听器，私人路径失败时停止转发。请勿把 `fwp-wg` 后端暴露到公网。

## 性能实测

**Android 大文件传输**　在 [Android 16 模拟器的九轮对照](docs/benchmarks.zh-CN.md#android-023-本地-vpn-实测)中，流量经过本地 HTTP CONNECT 节点。从 0.2.2 到 0.2.3，单连接下载 128 MiB 的吞吐量中位数从 788 升至 2,078 Mbps，上传 64 MiB 从 882 升至 2,412 Mbps。每版完成 2,682 次计时请求，均无错误。串行下载 4 KiB 的小文件没有明显改善。熄屏并将发送端限速至 40 Mbps 后，两版均约为 39.5 Mbps。

**Mac TUN 延迟**　同一项 TCP 调整对短包回显影响很小。[120 组对照](docs/benchmarks.zh-CN.md#android-023-的转发器对照)中，各轮 TCP p50 的中位数从 29.50 变为 29.54 微秒。以上两项本地测试的负载不同，都不能用来推算公网速度或手机续航。

以下测试覆盖本地代理与配对网关，未测量 Android 或公司 VPN 吞吐。比较耗时时，请同时查看失败次数和收到目标地址的节点。

在[探测成功但业务 CONNECT 失败的实验](docs/benchmarks.zh-CN.md#探测正常业务连接却失败时)中，`adaptive` 前两次失败，随后 22 次仅连接备用节点。`url-test` 的 24 次请求全部成功，每次两个节点都能看到目标地址。

| 测试场景 | 实测结果 | 优化方式 |
| --- | --- | --- |
| [并发新建 12 条私人 H2 隧道](docs/benchmarks.zh-CN.md#私人-h2-并发测试)，模拟往返延迟 120 毫秒 | 收到最后一份 1 KiB 回显的中位耗时从 **407.32 毫秒降到 274.91 毫秒** | 7 轮中，优化后每轮只用 1 条已认证的网关连接，优化前每轮用 2 条。新增 7 条隧道时两版表现接近。 |
| 主节点接受 TCP 连接后迟迟不回应 CONNECT | 从 0.2.3 到 0.2.10，收到响应的中位耗时从 **6.00 秒降到 405 毫秒** | 符合条件的自动组会在 400 毫秒后尝试另一条线路。主节点正常时没有连接备用节点 |
| 轮询 200 个节点、6 个策略组、20,001 条规则 | 完整快照为 **1,050,428 字节**，内容未变时增量响应仅 **136 字节** | 节点目录和规则分别记录版本，未变化的部分直接复用 |
| 1、3 或 6 个策略组对同样的 200 个节点测速 | 每种情况每轮都只发出 **200 次探测** | 同一节点、请求、预期状态和网络出口共用测速结果 |

以上数据来自受控实验。[测试方法和波动范围](docs/benchmarks.zh-CN.md)区分了模拟延迟、本地开销和真实网络测试。

## 网络安全与访问风险

| 操作 | 请求去向 | 如何控制 |
| --- | --- | --- |
| 开启系统代理 | 通过代理向 `www.gstatic.com` 和 `cp.cloudflare.com` 发起 HTTPS 检查 | 至少有一个返回 204 后才更改系统设置。 |
| 组内定时探测 | 默认目标为 `cp.cloudflare.com/generate_204`，优化配置还可能检查特定站点。 | 核对每组的探测网址，或使用手动 `select` 组。 |
| 确认 **下载** 测试 | 通过选中节点从 `speed.cloudflare.com` 下载 1 MiB | 不确认就不会发起该次测试。 |
| 检查 SwiftUI 客户端的新版本 | 每天最多成功获取一次 `github.com` 上的 `latest.json`，失败后每小时重试 | 在**设置 → 高级**关闭**自动检查更新**。 |

订阅通过直连刷新。探测和可选优化会产生额外流量，连接前请[核对请求目标与开关](docs/guide.zh-CN.md#优化开关)。本机其他进程可使用回环代理。忽略系统代理设置的应用或在 TUN 中断时运行的应用可能直连。请使用 HTTPS，妥善保管密钥、订阅链接和原始日志。Fastway 无法保证匿名，也无法保证 IP 或账号不会被封禁。

[构建与测试](AGENTS.md) · [文档索引](docs/README.md) · [持续集成](.github/workflows/verify.yml)

## 许可证

Fastway 自有内容采用 [MIT + No Claude 1.0](LICENSE)（`LicenseRef-MITNC-1.0`）公开源码。该许可证限制了部分使用者，不符合 [OSI 开源定义](https://opensource.org/osd)。第三方代码保留原许可证。重新分发内核、TUN 辅助程序或应用包前，请先核对 [依赖检查、数据许可和第三方声明](THIRD_PARTY.md)。
