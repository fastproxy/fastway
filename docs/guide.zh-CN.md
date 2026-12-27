# Fastway 使用指南

[返回首页](../README.zh-CN.md) · [English](guide.md) · [私人代理](../deploy/private-proxy.md)

## 选一种配置

| 需求 | 操作 | 会产生的网络请求 |
| --- | --- | --- |
| 自己选择节点 | 复制[示例配置](../examples/subscription.example.yaml)，在仓库外替换订阅地址，再导入 | `select` 组不会发起定时测速。仍会刷新订阅、检查连接 |
| 自动比较多个节点 | 在**设置**的**订阅管理**中保存订阅地址和刷新间隔 | 新建配置会启用优化规则、定时测速和符合条件的站点复测 |
| 保留已有规则 | 断开后点**导入配置**，选择 YAML 或 JSON | 取决于配置的订阅源、策略组和优化开关 |
| 只有自己的服务器 | 导入[私人代理部署脚本](../deploy/private-proxy.md)生成的 `fastway.yaml` | 默认只用私人节点。预连接已开启，备用订阅需单独配置 |

订阅地址可能包含访问凭据。使用可信的 HTTPS 订阅源。Fastway 直接访问订阅源，即使此时已经连上代理。断开时点**立即刷新**只更新所选来源。查看本地缓存不会触发下载。下载或校验失败时保留原缓存。

不要移动导入配置所依赖的相对路径文件。应用把配置和元数据保存在 `~/Library/Application Support/Fastway/`，仍从原目录读取本地订阅文件。编辑、导入和离线刷新共用会话锁。遇到占用提示时先退出其他实例。配置写入中断后，应用会在下次取得锁时尝试恢复。

## 订阅格式和节点协议

在**设置** → **订阅管理**中粘贴可信的订阅链接并保存。点**立即刷新**后，可在**节点**页查看结果，也可以等到连接时加载。Fastway 每次刷新都会按返回内容自动识别订阅格式，将各条记录转换为统一的内部节点模型。无需选择订阅类型或修改链接参数。

| 订阅来源 | 读取的内容 |
| --- | --- |
| Clash、Stash | YAML 或 JSON 的 `proxies` 列表 |
| Surge、Surfboard | `[Proxy]` 段或独立的节点行 |
| Quantumult X | `[server_local]` 段或独立的节点行。按[官方示例](https://github.com/crossutility/Quantumult-X/blob/master/sample.conf)的说明，已弃用的 `tls13` 字段不限定最低 TLS 版本。 |
| Shadowrocket、v2rayN | 每行一个节点分享链接，支持明文和整份 Base64 编码 |

订阅只提供节点。Fastway 沿用本地配置中的策略组和规则，不执行远程脚本，也不跟随订阅正文中的其他订阅地址。若要导入本地规则，请用**导入配置**。

下表列出 **21 种节点协议**。Hysteria 和 Hysteria 2 分别计数，TUIC v4/v5 合计一种，Snell v1–v5 也合计一种。私人协议 `fastway-mtls` 只能在本地配置，未计入这 21 种。

| 节点协议 | 支持范围 |
| --- | --- |
| HTTP、HTTPS、SOCKS5 | 可使用用户名和密码。支持 SOCKS5 over TLS。 |
| SOCKS4、SOCKS4a | SOCKS4 仅接受 IPv4 目标。SOCKS4a 还可把域名交给代理解析。两者均可填用户 ID，不支持密码。 |
| HTTP/2 CONNECT、MASQUE、TrustTunnel | `h2-connect` 要求 HTTP/2，MASQUE 使用 HTTP/3 CONNECT。TrustTunnel 需要用户名和密码，默认使用 HTTP/2，`h3=true` 使用 HTTP/3。 |
| NaiveProxy | `naive+https` 使用 HTTP/2，`naive+quic` 使用 HTTP/3。两者都需要用户名、密码和原版 NaiveProxy 填充格式。 |
| Shadowsocks、ShadowsocksR | 支持常见流加密、AEAD 和 Shadowsocks 2022。Shadowsocks 支持 simple-obfs 的 HTTP 和 TLS 模式，以及关闭多路复用的 v2ray-plugin WebSocket 模式。 |
| VMess AEAD、VLESS、Trojan | 支持 TCP、带 HTTP 头的 TCP、WebSocket、gRPC、HTTPUpgrade 和 XHTTP。VMess 支持 `auto`、`aes-128-gcm` 和 `chacha20-poly1305`，要求 `alterId` 为 0 或省略。VLESS 可使用 Reality。Vision 要求原始 TCP 搭配 TLS 或 Reality。 |
| Hysteria、Hysteria 2 | 第一版使用标准 QUIC，需提供上下行速率。第二版支持 Salamander、Gecko 和端口跳跃。 |
| TUIC | v4 用令牌，v5 用 UUID 和密码。只支持固定端口。 |
| AnyTLS | 支持 v2。每个 TCP 流单独建立并验证 TLS 连接。 |
| Snell | 支持 v1 至 v5，每个 TCP 流单独连接。五个版本均支持 HTTP 混淆，v1 至 v3 还支持 TLS 混淆。建议明确指定版本。省略时，Surge 节点行默认 v1，`snell://` 链接默认 v4。 |
| Mieru | 支持 v3 的 TCP 模式，可叠加 TLS。使用单个固定端口、标准握手和用户名密码，每条连接只开一个会话。可读取 `mierus://` 简易链接。 |
| SSH | 使用密码认证，必须指定 Ed25519 服务器公钥或其 SHA256 指纹。仅允许 TCP 转发。 |

Fastway 只转发应用的 TCP 流量。Hysteria、Hysteria 2、TUIC 和 HTTP/3 节点需要本地网络允许 UDP 出站。若网络禁止 UDP，请固定使用 TCP 连接上游的节点。TrustTunnel 会向节点发送平台名称和 Fastway 应用名。

订阅上限为 20 MiB、16,384 条节点记录，文本节点行上限为 64 KiB。**设置**会显示跳过的文本记录数。无法连接的协议或参数组合可能在**节点**页显示为**不支持**。无兼容节点、节点重名或固定节点失效时，刷新失败并保留原缓存。按序号选择的私人备用线路要求每条节点记录均可解析，以免选中其他服务器。

Fastway 不会跳过 TLS 证书校验。simple-obfs 和 Snell 的 TLS 混淆仅模拟数据格式，不提供证书校验。订阅不能加载本机设备身份、导入 WireGuard 私钥、加入 Tailscale 网络或启动外部程序。

## 选择私人网关传输方式

连接[已配对的私人网关](../deploy/private-proxy.md)时，在本地配置中使用 `type: fastway-mtls`。Fastway 按服务器的 IPv4 地址和端口查找设备身份。请将私钥保存在配置文件之外。订阅中的 `type: hysteria2` 节点使用订阅自身的凭据。

| 私人节点设置 | 网关服务 | 适用场景 |
| --- | --- | --- |
| 省略 `network` | TCP 443 | 自动生成的配置为每条连接单独建立 HTTP/1.1 CONNECT 隧道。 |
| `network: h2` | 原有 TCP 服务 | 多个请求共用已认证的连接。与旧版网关协商时仍可使用 HTTP/1.1。 |
| `network: hysteria2` | 独立的 UDP 443 服务 | 沿用原证书，[同时测试 QUIC 和 TCP](../deploy/private-proxy.md#并行测试-hysteria-2)。每个会话最多承载 64 条并发 TCP 流。 |

只有两种 TCP 方式支持[临时备用订阅](../deploy/private-proxy.md#临时使用旧订阅作备用)。私人 Hysteria 2 配置只能包含一个节点，不能设置订阅提供方、备用策略或策略组备用线路。省略策略组时，内核会创建手动选择的 `select` 组，不安排定时测速。连接失败时直接返回错误，不会换用 TCP 或其他节点重试。显式的 `DIRECT` 和 `REJECT` 规则仍然生效。

## 连接和断开

- **系统代理**适用于遵守 macOS 代理设置的应用。Fastway 先通过本地代理向 `www.gstatic.com` 和 `cp.cloudflare.com` 发起 HTTPS 连接检查。至少一个地址返回 204 后才应用代理设置。断开时恢复本次会话修改的设置。发生崩溃时，独立恢复进程会尝试还原。
- **TUN 代理**为忽略系统代理的应用接管 TCP 和 DNS。首次安装服务需要管理员授权。服务由 launchd 管理，只允许安装账户在本机控制台发起会话。直接以 TUN 启动会保留原系统代理设置。首次从 TUN 切到系统代理时若取消授权，TUN 继续工作。
- TUN 先确认 IPv4 和 IPv6 共四条 `/1` 路由，再发布临时 DNS。每 10 秒复查路由。路由失效时隧道退出，临时 DNS 随之撤销。虚拟 DNS 保留域名供规则匹配，节点、订阅和上游 DNS 仍通过物理网卡访问。通用 UDP 和 QUIC 不在转发范围内。
- 点击已选中的连接方式即可断开。关闭主窗口只隐藏窗口和 Dock 图标，菜单栏仍在运行。要结束会话，请选**退出 Fastway**。若提示系统代理恢复失败，先按提示重试，保留恢复记录。

完全退出后，可用下面的命令按上次的连接方式启动一次。正常打开应用仍需手动连接。

```sh
dist/Fastway.app/Contents/MacOS/Fastway --connect
```

## 操作速查

| 界面 | 操作 |
| --- | --- |
| 连接 | 切换规则、全局或直连模式。打开**管理节点**，或复制当前本地代理地址 |
| 流量 | 切换最近 30 秒、1 分钟或 5 分钟。暂停显示时仍在转发和采样 |
| 节点 | 离线搜索缓存。连接后可测速、取消测速、按延迟排序，双击或按回车固定节点 |
| 规则 | 按类型、目标或关键词筛选。原文和列表都保留匹配顺序，可复制筛选结果 |
| 设置 | 管理订阅、外观和菜单栏速率。清空地址不会删除已保存的订阅 |

在**连接 → 当前线路**或**节点**页查看协议和传输方式。将指针停在协议文字上，可以查看 `type` 和已配置的 `network`。例如，`type: fastway-mtls` 表示客户端和网关用证书相互验证。`network: h2` 优先使用 HTTP/2，旧网关仍可协商 HTTP/1.1。`network: hysteria2` 使用 Hysteria 2。这里显示的是配置，单次连接协商的结果可能不同。

用 `⌘1` 至 `⌘5` 切换页面。在节点和规则页用 `⌘F` 搜索。修改订阅地址前先断开。只改刷新间隔会保留地址。订阅更新若移除已固定的节点，或让它变为不支持的协议，内核会拒绝更新。重新选择或取消固定后再刷新。

## 读懂私人连接统计

在**连接**页将指针移到**主线新建连接**的统计数字上，可查看最近 64 次私人连接的结果。统计不含直连和测速，只保存在内存中，不记录目标域名。

- **成功 8/10** 表示 10 次新建连接中有 8 次主线成功，另 2 次可能由备用接替，也可能最终失败。预连接命中单独统计。中位耗时只统计主线成功的样本，包含网关连接目标的时间，不含网页加载时间。
- **主线失败**按阶段显示。TCP 网关分别统计 TCP、TLS 和 CONNECT。私人 Hysteria 2 网关中，**QUIC** 包括会话建立和认证，**目标连接**包括认证后的请求及网关连接目标的过程。
- **退避等待**表示连续失败后有多少请求等待过。等待过的请求也可能成功。即使备用接替成功，主线失败仍会计数。仅凭这些数字无法判断网络是否被封锁。

## 看懂选路结果

规则模式按顺序匹配。全局和直连模式跳过规则表。直连会使用当前网络出口。**节点**页显示最近一次延迟。`url-test` 组还会参考最近五次测速的失败比例和持续波动。网络出口或节点配置变更后，内核重新积累记录。

只有未固定、成员全是节点且有其他可用选项的 `url-test` 组会错开尝试多条线路。首选节点没有响应时，内核等 400 毫秒再尝试不同入口。明确失败时立即继续。最多尝试三个候选。其他候选可能看到目标地址，只有胜出的连接收到应用数据。内核不迁移已建立的连接，也不重放请求。`fallback` 组按顺序尝试。

### 优化开关

这些开关位于 YAML 顶层。下面的片段用于关闭三项优化。普通自动组仍会测速。只想手动选节点时，请使用示例中的 `select` 组。

```yaml
x-fastway-optimized: false
x-fastway-mux: false
x-fastway-preconnect: false
```

- 通过订阅地址新建配置时，`x-fastway-optimized` 为 `true`。导入配置缺少此字段时保持原规则。若存在 `AUTO` 组且最后一条是 `MATCH,AUTO`，优化会在这条规则前加入 `.cn` 及[部分常用域名](../Core/src/config.rs)的直连规则。更早的规则优先。启用临时备用的私人配置不会自动添加这些规则。私人配置可单独启用 [HTTP/2 连接复用和国内直连](../deploy/private-proxy.md#复用连接和选择直连域名)，直连目标使用本地网络和 DNS。
- 新建的优化订阅会为 ChatGPT、OpenAI 和相关资源建立独立的**域名策略 · OpenAI / Codex** 组。兼容的默认测速配置会检查 `https://chatgpt.com/robots.txt` 的 HTTP 200 响应。自定义地址、特殊预期状态和过滤条件会保留。
- 在规则模式下，若该自动组同时处理 `chatgpt.com` 和 `openai.com`，内核可以复测最多四个健康节点。ChatGPT、Codex、登录和 API 优先共用主线。官网和静态资源可以走另一条实测更合适的线路。固定该组后不再进行这项复测。
- 每轮复测最多增加 24 次不带登录凭据的请求，目标包括两站的 `robots.txt`、Codex 页面和 OpenAI 首页。复用试验最多再增加六次小请求和一次公开 Codex 页下载，校验上限为 1 MiB。
- 允许复用时，内核只试用兼容的 VMess 或 VLESS TCP 节点。测速和整页校验通过后，主线可使用 Xray Mux.Cool。每池最多四条子连接。首条网页连接独立传输。池满、响应持续变慢或出错时，新连接可改走普通连接。
- 允许预连接时，内核收到实际回包后，才为符合条件的 `chatgpt.com`、`api.openai.com` 和 `openai.com` 的 443 端口各准备至多一条连接。等待时间取决于最近的回包间隔。[私人代理](../deploy/private-proxy.md#使用范围)还会在预连接反复闲置过期时暂停为该域名补充连接。空闲上限为 VMess 和 VLESS 10 秒、SSR 8 秒、其他协议 6 秒。切换网络或选路方案会清除旧连接。预连接本身不发送网页请求，但上游能看到连接目标。

## 卸载 TUN 服务

先断开 TUN 并退出 Fastway。以下命令需要管理员权限，只移除 Fastway 的服务和辅助程序。再次开启 TUN 时会重新申请安装。

```sh
sudo launchctl bootout system/com.aiomni.fastway.tun
sudo rm -f /Library/LaunchDaemons/com.aiomni.fastway.tun.plist \
    /Library/PrivilegedHelperTools/com.aiomni.fastway.tun
```
