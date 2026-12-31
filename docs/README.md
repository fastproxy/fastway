# Fastway documentation · 文档索引

[English home](../README.md) · [中文首页](../README.zh-CN.md)

## Set up a connection · 配置连接

| Task · 任务 | English | 简体中文 |
| --- | --- | --- |
| Choose a profile · 选择配置 | [Client guide](guide.md#choose-a-profile) | [客户端指南](guide.zh-CN.md#选一种配置) |
| Add sources · 多订阅 | [Adaptive routing](guide.md#multiple-subscriptions-and-adaptive-routing) | [自适应选路](guide.zh-CN.md#多订阅与自适应选路) |
| Install a VPS · 部署网关 | [First deployment](../deploy/private-proxy.en.md#first-deployment) | [首次部署](../deploy/private-proxy.md#首次部署) |
| Combine endpoints · 多台网关 | [Separate groups](../deploy/private-proxy.en.md#combine-paired-gateways) | [分组与配对](../deploy/private-proxy.md#组合多台网关) |
| Use one dedicated listener · 专用监听器 | [FWP pairing](../deploy/privacy.en.md) | [固定隐私模式](../deploy/privacy.md) |
| Try the SwiftUI client · SwiftUI 客户端 | [Preview build](../README.md#swiftui-client-preview) | [构建与验证](macos-client.zh-CN.md) |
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
| Does H2 reuse help? · 连接复用 | [Browser study](private-browser-study.md) · [中文版](private-browser-study.zh-CN.md) | [Concurrent H2](benchmarks.md#concurrent-private-h2-tunnels) |
| What can a peer observe? · 流量可见性 | [FWP 浏览器、通话与 DNS](fwp-validation.zh-CN.md) | [复算步骤](fwp-data/README.md) |
| How do calls recover? · 通话与恢复 | [固定隐私模式](privacy-validation.zh-CN.md) | [逐轮数据](privacy-data/README.md) |
| Build 35 | [0.3.4 网络回归](network-regressions.zh-CN.md) | [CSV](network-regressions.csv) |
| Build 34 | [0.3.3 私人 UDP 与 SSR](private-udp-verification.zh-CN.md) | [CSV](private-udp-benchmarks.csv) |
| Build 32 | [0.3.1 兼容性](compatibility-verification.zh-CN.md) | [CSV](compatibility-benchmarks.csv) |
