# Fastway documentation · 文档索引

[English home](../README.md) · [中文首页](../README.zh-CN.md)

## Choose your client · 选择客户端

| Platform · 平台 | Install · 安装 | Verify · 验证 |
| --- | --- | --- |
| Android 13+, ARM64 | [APK build · 构建 APK](../Android/README.md#build) | [APK and emulator · 包与模拟器](../Android/README.md#verify) |
| macOS 26+ · Apple silicon | [Local package](guide.md#local-installer) · [本机安装包](guide.zh-CN.md#本机安装包) | [TUN recovery](guide.md#tun-recovery) · [隧道恢复](guide.zh-CN.md#tun-自动恢复) |
| SwiftUI | [Build](../README.md#start-on-macos) · [发布与升级](releases.zh-CN.md) | [运行模式](macos-client-run-mode.zh-CN.md) · [授权](macos-client-tun-authorization.zh-CN.md) |
| Linux | [Core and gateway · 内核与网关](../deploy/linux.md) | [Checks · 本地测试](../AGENTS.md#verify-the-change) |

## Routing and upgrades · 选路与升级

[Verify the packaged JNI library · 核对包内原生库](../Android/README.md#check-the-package--核对安装包) · [Mac packet latency](benchmarks.md#packet-worker-comparison-for-android-023) · [Mac 转发延迟](benchmarks.zh-CN.md#android-023-的转发器对照)

| Question · 问题 | English | 简体中文 |
| --- | --- | --- |
| Which Mac can run the app? · Mac 系统要求 | [SwiftUI setup](../README.md#start-on-macos) | [安装与迁移](../README.zh-CN.md#在-mac-上开始使用) |
| Can a gateway use both IP families? · 双栈入口与出口 | [Dual stack](../deploy/private-proxy.en.md#dual-stack) | [双栈配置](../deploy/private-proxy.md#双栈配置) |
| How do I test before pushing? · 提交前检查 | [Local verification](../AGENTS.md#verify-the-change) | [本地检查与标签发布](releases.zh-CN.md) |
| How do I select apps and check automatic routes? · 应用分流和国内直连 | [Build 7](../Android/README.md#changes-in-build-7) | [构建 7](../Android/README.md#构建-7-的变化) |
| Why did a pinned connection go direct? · 固定节点后仍然直连 | [Check the route](guide.md#check-a-phone-connection) | [核对实际线路](guide.zh-CN.md#核对手机上的实际线路) |
| What changed in the relay and screen-off sampling? · 转发与熄屏采样 | [Build 5](../Android/README.md#changes-in-build-5) | [构建 5](../Android/README.md#构建-5-的变化) |
| How did build 5 perform? · 构建 5 的 CPU 与内存占用 | [Android measurements](benchmarks.md#android-023-on-a-local-vpn) | [Android 实测](benchmarks.zh-CN.md#android-023-本地-vpn-实测) |
| Why is an upload still connected? · 上传后连接仍在 | [TCP close behavior](guide.md#when-a-tcp-transfer-ends) | [半关闭与超时](guide.zh-CN.md#tcp-传输何时结束) |
| How do I check a cancellation? · 取消下载后如何验证 | [Packet tests](benchmarks.md#tun-packet-worker) | [数据包测试](benchmarks.zh-CN.md#tun-数据包转发) |

The APK version applies to the Android app and its JNI crate. Mac releases use [separate versioning](releases.zh-CN.md). 手机构建号不对应桌面应用版本。

## Choose the endpoint · 先区分接入方式

| Endpoint · 目的地 | Credentials · 身份来源 | Setup · 操作 |
| --- | --- | --- |
| Company AnyConnect VPN · 公司内网 | IT-issued CA and client identity · 公司签发的证书 | [OpenConnect](guide.md#company-vpn) · [公司 VPN](guide.zh-CN.md#公司-vpn) |
| Provider · 订阅节点 | Private subscription URL · 私人订阅链接 | [Import nodes](guide.md#subscription-formats-and-node-protocols) · [订阅导入](guide.zh-CN.md#订阅格式和节点协议) |
| Fastway gateway · 自建网关 | Device key and paired gateway · 本地设备密钥与配对证书 | [Pair a VPS](../deploy/private-proxy.en.md#first-deployment) · [配对 VPS](../deploy/private-proxy.md#首次部署) |

To troubleshoot an internal address, check [the company policy](guide.md#where-a-matching-request-goes) before changing groups. 内网无法访问时，先看[公司目标处理顺序](guide.zh-CN.md#命中公司目标后如何处理)，再调整普通节点。

## Set up a connection · 配置连接

| Task · 任务 | English | 简体中文 |
| --- | --- | --- |
| Android · 安卓手机 | [Subscription VPN, local profiles and private pairing](../Android/README.md#android-client) | [订阅 VPN、本地配置和私人网关配对](../Android/README.md#安卓客户端) |
| Choose a profile · 选择配置 | [Client guide](guide.md#choose-a-profile) | [客户端指南](guide.zh-CN.md#选一种配置) |
| Add sources · 多订阅 | [Adaptive routing](guide.md#multiple-subscriptions-and-adaptive-routing) | [自适应选路](guide.zh-CN.md#多订阅与自适应选路) |
| Install a VPS · 部署网关 | [First deployment](../deploy/private-proxy.en.md#first-deployment) | [首次部署](../deploy/private-proxy.md#首次部署) |
| Combine endpoints · 多台网关 | [Separate groups](../deploy/private-proxy.en.md#combine-paired-gateways) | [分组与配对](../deploy/private-proxy.md#组合多台网关) |
| Use one dedicated listener · 专用监听器 | [FWP pairing](../deploy/privacy.en.md) | [固定隐私模式](../deploy/privacy.md) |
| Try the SwiftUI client · SwiftUI 客户端 | [Build](../README.md#start-on-macos) | [构建与验证](macos-client.zh-CN.md) |
| Publish the SwiftUI client · 发布 SwiftUI 客户端 | [Workflow](../.github/workflows/publish-release.yml) | [发布与更新检测](releases.zh-CN.md) |
| Investigate a disconnect · 排查中断 | [TUN recovery](guide.md#tun-recovery) | [TUN 自动恢复](guide.zh-CN.md#tun-自动恢复) |

[Linux core and packages · Linux 内核与打包](../deploy/linux.md) · [Native WireGuard · 原生 WireGuard](../deploy/wireguard-mac/README.md) · [Checks · 开发验证](../AGENTS.md) · [Third-party notices · 第三方声明](../THIRD_PARTY.md)

## Choose an example · 选择示例

Copy a file outside the repository. Replace sample URLs and addresses before connecting. Keep keys outside YAML. 将示例复制到仓库外，替换地址和订阅链接，密钥单独保存。

- [Manual selection · 手动选择](../examples/subscription.example.yaml)
- [Two subscriptions · 双订阅](../examples/adaptive.example.yaml)
- [Two paired gateways and two subscriptions · 两台已配对网关及两个订阅](../examples/multiple-gateways.example.yaml)
- [Local Clash rules · 本地 Clash 规则](../examples/clash-rules.example.yaml)

## Interpret measurements · 查阅实测

Start with the [benchmark methods](benchmarks.md) or [中文复测步骤](benchmarks.zh-CN.md). Each report describes its own build and workload. 历史数据只对应各自的构建与负载，当前配置以使用指南为准。

| Question · 问题 | Report · 报告 | Data · 数据 |
| --- | --- | --- |
| Android route and speed · 手机选路与测速 | [Test scope](benchmarks.md#verify-android-paths-before-comparing-speeds) · [核对路径](benchmarks.zh-CN.md#先核对-android-路径再比较速度) | [Test scripts](../Tests/Android/) |
| Does VPN loss block matching traffic? · 断线保护 | [Loopback checks](benchmarks.md#verify-company-routing-before-measuring-latency) · [验证步骤](benchmarks.zh-CN.md#测量延迟前先验证公司选路) | [Tests](../Tests/Integration/test_company_vpn.py) |
| Does H2 reuse help? · 连接复用 | [Browser study](private-browser-study.md) · [中文版](private-browser-study.zh-CN.md) | [Concurrent H2](benchmarks.md#concurrent-private-h2-tunnels) |
| What can a peer observe? · 流量可见性 | [FWP 浏览器、通话与 DNS](fwp-validation.zh-CN.md) | [复算步骤](fwp-data/README.md) |
| How do calls recover? · 通话与恢复 | [固定隐私模式](privacy-validation.zh-CN.md) | [逐轮数据](privacy-data/README.md) |
| Build 35 | [0.3.4 网络回归](network-regressions.zh-CN.md) | [CSV](network-regressions.csv) |
| Build 34 | [0.3.3 私人 UDP 与 SSR](private-udp-verification.zh-CN.md) | [CSV](private-udp-benchmarks.csv) |
| Build 32 | [0.3.1 兼容性](compatibility-verification.zh-CN.md) | [CSV](compatibility-benchmarks.csv) |
