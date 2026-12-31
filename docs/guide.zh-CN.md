# Fastway 配置与排障指南

[返回首页](../README.zh-CN.md) · [English](guide.md) · [私人代理](../deploy/private-proxy.md)

Fastway 只处理实际进入运行中内核的流量。先确定哪些应用使用 Fastway，再决定每个目标走哪条线路。

1. [选择本地配置或订阅](#选一种配置)。
2. 如果公司允许，先在断开状态下[保存公司目标](#公司-vpn)。
3. [启动 TUN 或系统代理](#连接和断开)，再单独登录公司 VPN。
4. 用新连接核对实际线路，再[调整组策略](#看懂选路结果)。

## 接入业务前核对线路

| 现象 | 在哪里看 | 处理方式 |
| --- | --- | --- |
| 不确定节点来自哪个订阅 | **设置 → 订阅管理** | 选中对应来源，检查刷新结果。不同来源可能发布同名节点。 |
| 较慢的节点仍被选中 | **节点** | 核对手动固定、组策略和容差。解除固定后再观察自动选择。 |
| 探测成功，业务连接仍失败 | [选路和恢复](#如何选路和恢复) | 探测只检查指定网址。下次探测成功后，用新连接复测业务目标。 |
| 通话无法接通 | [UDP 转发](#udp-转发) | 分别确认入口、路由、节点能力和网关放行的端口。 |
| 出口地址发生变化 | **当前线路**、分流规则和 **TUN 事件记录** | 排查显式直连、备用线路与隧道中断。在预期线路恢复前暂停敏感流量。 |

## 选一种配置

| 需求 | 操作 | 会产生的网络请求 |
| --- | --- | --- |
| 自己选择节点 | 复制[示例配置](../examples/subscription.example.yaml)，在仓库外替换订阅地址，再导入 | `select` 组不会发起定时测速。仍会刷新订阅、检查连接 |
| 自动比较多个节点 | 在**设置**的**订阅管理**中保存订阅地址和刷新间隔 | 新建配置会启用优化规则、定时测速和符合条件的站点复测 |
| 保留已有规则 | 断开后点**导入配置**，选择 YAML 或 JSON | 取决于配置的订阅源、策略组和优化开关 |
| 只有自己的服务器 | 导入 [`fastway-server profile`](../deploy/private-proxy.md#首次部署) 生成的 `fastway.yaml` | 配置含一个私人 H2 节点，开启网站预连接。备用订阅需单独配置 |

订阅地址可能包含访问凭据。使用可信的 HTTPS 订阅源。Fastway 直接访问订阅源，即使此时已经连上代理。断开时点**立即刷新**只更新所选来源。查看本地缓存不会触发下载。下载或校验失败时保留原缓存。

不要移动导入配置所依赖的相对路径文件。应用把配置和元数据保存在 `~/Library/Application Support/Fastway/`，仍从原目录读取本地订阅文件。编辑、导入和离线刷新共用会话锁。遇到占用提示时先退出其他实例。配置写入中断后，应用会在下次取得锁时尝试恢复。

## 连接和断开

- **系统代理**适用于遵守 macOS 代理设置的应用。Fastway 先通过本地代理向 `www.gstatic.com` 和 `cp.cloudflare.com` 发起 HTTPS 连接检查。至少一个地址返回 204 后才应用代理设置。断开时恢复本次会话修改的设置。发生崩溃时，独立恢复进程会尝试还原。
- **TUN 代理**为忽略系统代理的应用接管 TCP、UDP 和 DNS。安装或升级服务需要管理员授权。root 服务负责设备、路由和 DNS，数据包处理进程降权到当前会话用户。出现升级提示时需更新服务，确保辅助程序和内核使用相同的转发协议。服务由 launchd 管理，只允许安装账户在本机控制台发起会话。直接以 TUN 启动会保留原系统代理设置。首次从 TUN 切到系统代理时若取消授权，TUN 继续工作。
- TUN 先确认 IPv4 和 IPv6 共四条 `/1` 路由，再发布临时 DNS。每 10 秒复查路由。路由失效时隧道退出，临时 DNS 随之撤销。虚拟 DNS 保留域名供规则匹配，节点、订阅和上游 DNS 仍通过物理网卡访问。辅助程序通过受限的本地 Unix 套接字向内核传递原始连接地址，用于识别进程。
- 点击已选中的连接方式即可断开。关闭主窗口只隐藏窗口和 Dock 图标，菜单栏仍在运行。要结束会话，请选**退出 Fastway**。若提示系统代理恢复失败，先按提示重试，保留恢复记录。

完全退出后，可用下面的命令按上次的连接方式启动一次。正常打开应用仍需手动连接。

```sh
dist/Fastway.app/Contents/MacOS/Fastway --connect
```

### TUN 自动恢复

在菜单栏打开 **TUN 事件记录**，可按时间从新到旧查看中断原因和恢复结果。Fastway 在 `~/Library/Application Support/Fastway/tun-events.json` 中保留最近 32 条记录。每条记录包含时间、事件类型，以及适用的原因代码和重试序号。不保存地址、节点名、订阅链接或辅助程序的原始输出。

**TUN 自动恢复**默认开启。已连接的 TUN 遇到路由丢失、DNS 配置消失或物理网络切换时，Fastway 会先释放旧隧道，等待临时 DNS 撤销。内核、本地代理端口、分流模式和固定节点保持不变。三次尝试前分别等待 5、10 和 20 秒。短时间内反复中断会共用这三次机会。稳定运行一分钟后，次数重置。

Fastway 先核对路由和 DNS，再通过新隧道向 `www.gstatic.com/generate_204` 和 `cp.cloudflare.com/generate_204` 发起 HTTPS 检查。每次尝试最多检查三轮，至少一个地址返回 HTTP 204 才算恢复成功。关闭 **TUN 自动恢复** 可停用自动重试和这些额外请求。点击**取消恢复**可停止本次恢复并断开连接。

TUN 中断期间，应用可能绕过 Fastway 使用当前网络，已有连接也可能断开。恢复过程不会切换到系统代理或请求管理员授权。如果内核已退出、服务需要安装或重试次数已用完，请手动重新连接。手动断开或退出应用会停止恢复。

## 公司 VPN

请先向公司 IT 确认可使用 OpenConnect 和分流模式，且网关支持 Cisco AnyConnect SSL VPN。需要 HTTPS 网关地址、PEM 格式的服务器 CA 证书、P12 或 PFX 客户端身份文件，以及允许访问的域名后缀和 IPv4 网段。当前登录流程不支持 IKEv2、浏览器单点登录、交互式二次验证或设备合规检查。

### 准备本地配置

| 字段 | 可用输入 |
| --- | --- |
| 网关 | HTTPS 地址，可含端口和路径。不能含账号、密码、查询参数或片段。 |
| 证书 | PEM 格式的 CA 文件（`.pem`、`.crt` 或 `.cer`）与客户端身份文件（`.p12` 或 `.pfx`）。保存后保留原路径。 |
| 公司目标 | 1 至 64 个小写域名后缀或 IPv4 网段。编码后总长不超过 4,096 字节。网段使用网络地址，前缀为 `/1` 至 `/32`。 |

例如，`corp.example.com` 包含 `wiki.corp.example.com`。直接访问 IP 时，需要匹配的网段，如 `10.42.0.0/16`。只允许一个地址时用 `10.42.0.8/32`。请向 IT 确认范围，反馈问题时不要附上真实公司目标。

### 保存、连接与验证

1. 用 `brew install openconnect` 安装 [OpenConnect](https://www.infradead.org/openconnect/manual.html)。若标准安装位置找不到程序，Fastway 还会检查 `~/Library/Application Support/Fastway/Tools/openconnect`。OpenConnect 以当前用户身份运行，安装包不包含该程序。
2. 断开 Fastway，保留原代理配置，按 **⌘7** 打开**公司 VPN**。填写完整网关地址，例如 `https://vpn.example.com/team`。按需填写用户名和认证组，选择 CA 证书和客户端证书。
3. 在**公司目标**填写最多 64 个小写域名后缀或 IPv4 网段，例如 `corp.example.com, 10.42.0.0/16`。后缀匹配域名本身及其子域名。单个 IP 使用 `/32`。点**保存配置**。
4. 按 **⌘1** 打开**连接**，选 **TUN 代理**或**系统代理**。已保存相应连接方式时，也可在**公司 VPN**页直接连接。首次启用 TUN 可能需要管理员授权。
5. 按 **⌘7**，确认当前连接方式。按需分别输入证书密码和账号密码，点**连接公司 VPN**。在本页或菜单栏确认**公司 VPN 已连接**，再分别访问一个内网站点和一个平时走代理的站点。
6. 点**断开公司 VPN**会保留当前的 TUN 或系统代理。切换这两种连接方式前，先断开公司 VPN，切换后重新登录。要让公司目标恢复普通分流，先断开 Fastway，再点**移除配置**。

Fastway 将设置和文件路径保存在代理配置旁的 `company-vpn.json` 中。请将证书文件保留在原位置。密码通过专用管道传递，仅用于本次登录。订阅和应用启动都不会触发公司 VPN 登录。

### 命中公司目标后如何处理

| 条件 | Fastway 运行时的行为 |
| --- | --- |
| VPN 离线或认证失败 | 阻止请求，普通代理的故障切换策略不会接管。 |
| VPN 在线，使用全局或直连模式 | 匹配的请求仍进入公司隧道。全局组明确选择 `REJECT` 时仍会阻止请求。 |
| 规则模式下显式拒绝或命中冲突的具体 `DIRECT` 规则 | 阻止请求。仅在末尾设置 `MATCH,DIRECT` 不会覆盖公司目标。 |
| 命中的组启用了 `disable-udp` | 阻止该 UDP 请求。仅仅是普通节点不支持 UDP，不影响公司 UDP。 |
| 未命中公司目标 | 使用原代理配置，包括其中的显式直连规则。 |

### DNS 与物理网络切换

**TUN 模式**下，Fastway 的虚拟 DNS 保留应用请求的域名。内核将匹配的域名交给公司 VPN 解析。OpenConnect 通过本机临时的 SOCKS5 连接访问公司网关。该端口只监听回环地址，每次登录单独认证，只允许连接配置中的网关主机和端口。网关本身通过物理网卡和对应的 DNS 访问，不经过普通代理节点。外层使用 TLS，关闭 DTLS。网关要求更新密钥时，OpenConnect 可以在同一会话中重新连接该网关，无须再次提交账号密码。若网关重定向到其他主机或端口，请向 IT 索取最终网关地址。

**系统代理模式**下，OpenConnect 直接连接网关。对自行设置代理的应用，可使用 HTTP 代理或支持远端解析的 SOCKS5。两种模式都使用所选 CA 验证网关。OpenConnect 不会额外修改 macOS 路由或 DNS。

只有经过 Fastway 的请求受保护。应用可能绕过系统代理、使用自己的 DNS，或通过更具体的本地路由绕过 TUN。网段只匹配请求中的 IP。若应用既用域名又直接使用 IP，请同时填写域名后缀和网段。TUN 恢复时若物理网络发生变化，Fastway 会结束原 VPN 会话。请等 TUN 恢复后重新登录公司 VPN。

公司隧道承载 IPv4 TCP 和 UDP。应用数据报可通过 TUN 或 SOCKS5 UDP ASSOCIATE 进入。

### 排查连接时保护内网信息

VPN 流量计入总量，本地控制接口 `/connections` 不列出公司目标。公司域名只通过 VPN 下发的首个可用 IPv4 DNS 服务器解析。若显示**公司 VPN 已连接，域名不可用**，网关未下发可用的 IPv4 DNS，此时仍可访问已列入公司目标的 IP。

网关需要分配 IPv4 地址和 1280 至 9000 的 MTU。登录失败时，请向 IT 核对 CA、网关名称、认证组和两个密码。若公司要求使用官方客户端，请遵循公司的要求。

看到 **网络已更换，请重新登录公司 VPN** 时，等物理网络稳定后再登录。反馈问题时只需提供连接方式、状态文字，以及失败的是域名还是 IP。不要附上 `company-vpn.json`、证书文件、真实地址或凭据。

## 多订阅与自适应选路

1. 断开连接，打开**设置 → 订阅管理**。首次填写地址后点**保存**。添加第二个来源时点**新增订阅**，核对将加入的组，再点**添加**。同一服务商的不同链接可以共存，完全相同的地址会被拒绝。
2. 普通订阅配置可在**选路策略**中切到**自适应**，影响全部订阅。恢复**测速优选**会重新允许符合条件的 `url-test` 组并发尝试。两种策略都保留原有分流规则、固定记录和刷新间隔。复杂配置请在 YAML 中明确设置各组的 `type` 和 `use`。
3. 连接后打开**节点**查看主线、独立的大流量线路和暂时排除的节点。手动固定会覆盖自动选择，即使该节点刚刚探测失败。取消固定可恢复自动选路。要移除普通配置的订阅，先清除固定记录，并保留至少一个来源。

每个订阅的 `interval` 单位是秒，默认 3600，范围 60 到 86400。应用中填写分钟。运行时同时最多刷新四个来源。遇到临时网络故障或部分服务端错误，依次等待 15、30、60 和 120 秒重试，最长不超过常规间隔。之后恢复常规间隔。无效配置、会破坏固定记录的更新和带 `Retry-After` 的 HTTP 错误不会触发加速重试。其他来源照常更新。配置未变的节点保留探测和排除记录。

### 按规则分开私人网关和订阅节点

复制[双订阅](../examples/adaptive.example.yaml)或[两台 VPS 与两个订阅](../examples/multiple-gateways.example.yaml)到仓库外，替换示例地址和端口。第二个示例中，`work-b.example.com` 固定走 VPS-B，`downloads.example.com` 使用公共订阅组，其余目标只走私人组。请按实际需要调整规则。同一个组的不同连接可走不同协议，单条连接只使用一条线路。

每台 VPS 单独配对。私人节点用 `type: fastway-mtls`，`server` 和 `port` 仍指向配对的 IPv4 和主端口。要加入额外协议，先确认[服务端辅助监听器](../deploy/private-proxy.md#增设多协议服务)已启用。为每条线路另取节点名，填写 `network` 和不同于主端口的 `x-fastway-transport-port`，再加入私人组。例如在同一台 VPS 上并用 H2 和 H3 时，只给 H3 节点填写辅助端口。

| 监听器 | 可用的 `network` |
| --- | --- |
| 主 TCP | `h2`（优先 HTTP/2）、`tcp`（HTTP/1.1）。两者都省略 `x-fastway-transport-port` |
| 辅助 TCP | `anytls`、`vless`、`trojan`、`ss`、`naive`、`trusttunnel`、`socks5`、`socks4a`、`socks4`、`vmess`、`ssr`、`snell`、`mieru`、`ssh` |
| 辅助 QUIC | `h3`、`hysteria`、`tuic`、`tuic4` |

这些线路都使用本机设备身份。SOCKS4 只支持 IPv4 目标，域名探测会失败。应用 UDP 仍需节点授权和网关放行目标端口。自适应组不能嵌套，不能混合私人网关和普通节点，只允许省略空组回退或设置 `empty-fallback: REJECT`。单网关的协议对比、顶层监听端口覆盖、WireGuard、隐私模式、私人 Hysteria 2 和临时备用策略请继续使用独立配置。

**先检查本机配对身份，再测试流量。** 示例使用文档专用 IP。原样运行多网关示例的 `--check` 时，可能出现 `invalid Fastway mTLS endpoint or identity`。请换成自己的配对地址，密钥保存在配置之外。通过离线检查只说明本地输入有效，仍需验证实际连通性。

| 示例中的新目标 | 命中结果 | 路径不可用时 |
| --- | --- | --- |
| `work-b.example.com` | 按节点名称指定 VPS-B | 单独检查 VPS-B。此规则跳过私人组的自动选择。 |
| `downloads.example.com` | `Public` | 分别看两份订阅的刷新结果。空组会拒绝转发。 |
| 其余域名 | `Private` | 逐台核对配对身份与最近探测结果。该组不接收订阅节点。 |

### 如何选路和恢复

- **探测**。组的 `interval` 与订阅刷新间隔分开，默认 300 秒，范围 60 到 86400。默认目标是 `https://cp.cloudflare.com/generate_204`，也可指定 `url` 和 `expected-status`。优化订阅的 OpenAI 组沿用下文的专用探测。`adaptive` 不增加站点复测、预连接或主动下载。改为 `select` 可停用该组的定时探测。
- **主线**。在符合规则的节点中，内核优先使用已测线路，综合最近五次探测的延迟、失败和波动，以及真实 TCP 建连耗时。差距不超过 `tolerance` 时保留当前线路，默认 40 毫秒。没有数据时按配置顺序选择。
- **大流量**。内核使用已有目标域名、端口和字节计数，不解密内容，也不根据 `sniffer` 重写域名。对 80、443 端口的公开域名，记录实际下载前 8 MiB 的传输速率。常见视频和下载域名、大文件传输后 10 分钟内的同域名同端口新连接，优先走实测吞吐量最高的可用节点。已识别的 AI 域名仍走主线。最多在内存里记住 128 个下载目标。建连和下载样本按 25% 新值平滑，30 分钟无新样本即过期。
- **故障**。最新探测失败或连续两次网络建连故障会暂时排除节点。仍对其探测，新的成功探测可解除排除。单次请求失败时不改拨其他节点，不重放数据，也不自动直连。新选择只影响后续连接。没有可用候选时，等待探测恢复或手动处理。显式分流规则始终优先。

如果探测成功而真实建连持续失败，最先遇到故障的两次请求可能失败。需要在同一请求中尝试备用节点，且信任所有候选节点时，可使用普通订阅的**测速优选**。[查看两种策略的故障对照](benchmarks.zh-CN.md#探测正常业务连接却失败时)。

独立内核支持 `--add-subscription MINUTES`、`--remove-subscription NAME` 和 `--set-auto-policy adaptive` 或 `--set-auto-policy url-test`。与 `--config PATH` 配合使用。新增地址通过标准输入传入，编辑命令向标准输出写完整配置。请保护输出，切勿直接重定向覆盖输入文件。修改同一来源站点的多个订阅时用 `--provider NAME` 明确指定。

## 看懂选路结果

| 策略 | 新 TCP 连接如何选路 | 谁能看到目标 |
| --- | --- | --- |
| `select` | 使用选定的组成员。 | 所选路径。 |
| `adaptive` | 选择一条可用路径，故障路径在探测成功前暂停参与。 | 一次连接只向一个节点发送目标。后续连接可能改选。 |
| `url-test` | 比较探测结果，符合条件时错开建连。 | 最多三个候选节点。 |
| `fallback` | 按配置顺序尝试。 | 所有实际尝试的节点。 |

规则模式按顺序匹配。全局和直连模式跳过规则表。直连会使用当前网络出口。**节点**页显示最近一次延迟。`url-test` 组还会参考最近五次测速的失败比例和持续波动。网络出口或节点配置变更后，内核重新积累记录。

处理 TCP 时，只有未固定、成员全是节点且有其他可用选项的 `url-test` 组会错开尝试多条线路。首选节点没有响应时，内核等 400 毫秒再尝试不同入口。明确失败时立即继续。最多尝试三个候选。候选中有私人网关时不并发拨号，私人节点证书错误或认证后拒绝连接会终止本次请求。其他候选可能看到目标地址，只有胜出的连接收到应用数据。内核不迁移已建立的连接，也不重放请求。`fallback` 组按顺序尝试。

排查下载慢时，在**节点**页点**下载**，确认节点名后测试，再用**下载优先**比较结果。每次确认只通过该节点向 `speed.cloudflare.com` 发起一次经证书校验的 HTTPS 请求，下载 1 MiB。显示的 MB/s 不含建连时间。测试会消耗订阅流量，同时只允许一次请求，15 秒超时。它不会固定节点或改用备用线路。跳过测试即可避免这次请求。结果只反映本次访问该站点的表现。降低延迟、缩短故障切换时间都不能增加节点本身的带宽。

### 优化开关

这些开关位于 YAML 顶层。下面的片段用于关闭三项优化。普通自动组仍会测速。只想手动选节点时，请使用示例中的 `select` 组。

```yaml
x-fastway-optimized: false
x-fastway-mux: false
x-fastway-preconnect: false
```

- 通过订阅地址新建配置时，`x-fastway-optimized` 为 `true`。导入配置缺少此字段时保持原规则。若存在 `AUTO` 组且最后一条是 `MATCH,AUTO`，优化会在这条规则前加入 `.cn` 及[部分常用域名](../Core/src/config.rs)的直连规则。更早的规则优先。启用临时备用的私人配置不会自动添加这些规则。私人配置可单独启用 [HTTP/2 连接复用和国内直连](../deploy/private-proxy.md#复用连接和选择直连域名)，直连目标使用本地网络和 DNS。
- 新建的优化订阅会为 ChatGPT、OpenAI 和相关资源建立独立的**域名策略 · OpenAI / Codex** 组。兼容的默认测速配置会检查 `https://chatgpt.com/robots.txt` 的 HTTP 200 响应。自定义地址、特殊预期状态和过滤条件会保留。
- 在规则模式下，若该 `url-test` 组同时处理 `chatgpt.com` 和 `openai.com`，内核可以复测最多四个健康节点。ChatGPT、Codex、登录和 API 优先共用主线。官网和静态资源可以走另一条实测更合适的线路。固定该组后不再进行这项复测。
- 每轮复测最多增加 24 次不带登录凭据的请求，目标包括两站的 `robots.txt`、Codex 页面和 OpenAI 首页。复用试验最多再增加六次小请求和一次公开 Codex 页下载，校验上限为 1 MiB。
- 允许复用时，内核只试用兼容的 VMess 或 VLESS TCP 节点。测速和整页校验通过后，主线可使用 Xray Mux.Cool。每池最多四条子连接。首条网页连接独立传输。池满、响应持续变慢或出错时，新连接可改走普通连接。
- 允许预连接时，内核收到实际回包后，才为符合条件的 `chatgpt.com`、`api.openai.com` 和 `openai.com` 的 443 端口各准备至多一条连接。等待时间取决于最近的回包间隔。[私人代理](../deploy/private-proxy.md#使用范围)还会在预连接反复闲置过期时暂停为该域名补充连接。空闲上限为 VMess 和 VLESS 10 秒、SSR 8 秒、其他协议 6 秒。切换网络或选路方案会清除旧连接。预连接本身不发送网页请求，但上游能看到连接目标。

## 操作速查

| 界面 | 操作 |
| --- | --- |
| 连接 | 切换规则、全局或直连模式。打开**管理节点**，或复制当前本地代理地址 |
| 流量 | 切换最近 30 秒、1 分钟或 5 分钟。暂停显示时仍在转发和采样 |
| 节点 | 离线搜索缓存。连接后可测延迟、单节点下载速度或排序，双击或按回车固定节点 |
| 规则 | 按类型、目标或关键词筛选。原文和列表都保留匹配顺序，可复制筛选结果 |
| 设置 | 管理订阅、外观和菜单栏速率。清空地址不会删除已保存的订阅 |
| 服务器 | 对比私人协议、查看测速历史、为新连接指定协议或选择自动模式 |
| 公司 VPN | 指定公司目标，通过 OpenConnect 登录或断开 VPN |

在**连接 → 当前线路**或**节点**页查看协议和传输方式。将指针停在协议文字上，可以查看 `type` 和已配置的 `network`。例如，`type: fastway-mtls` 表示客户端和网关用证书相互验证。`network: h2` 优先使用 HTTP/2，旧网关仍可协商 HTTP/1.1。`network: hysteria2` 使用 Hysteria 2。这里显示原始配置。要确认最近一次私人连接实际使用的协议，请查看**服务器 → 最近协商**。

用 `⌘1` 至 `⌘7` 切换页面。在节点和规则页用 `⌘F` 搜索。修改订阅地址前先断开。只改刷新间隔会保留地址。订阅更新若移除已固定的节点，或让它变为不支持的协议，内核会拒绝更新。重新选择或取消固定后再刷新。

### 记住节点

默认只在本次连接中固定节点。在**节点**页双击节点后，点击**记住节点**，下次连接时会恢复选择。每个策略组可记住一个节点，最多 64 组，记录总长上限为 64 KiB。Fastway 在本机配置的元数据中保存名称和摘要。该选项适用于单个代理节点，不包括嵌套策略组、内置动作、全局覆盖和私人网关。

刷新订阅时，以及应用系统代理或 TUN 设置前，Fastway 会核对来源、服务器、端口、协议和传输设置，包括 TLS 校验方式。若任何一项固定记录不匹配，在线刷新会保留旧线路，重新连接会停止。请先核实订阅来源。断开时可在**节点**页点击**清除固定记录**，确认后清除全部记录。

点**取消记住**可保留本次连接的固定选择。换节点或恢复自动会清除该组记录。导入配置或替换已有订阅地址会清除全部记录。新增订阅、切换选路策略或只改刷新间隔会保留记录。

### QUIC BBR

服务器页显示 UDP 端口。仅在[部署并验证并行服务](../deploy/private-proxy.md#quic-bbr)后，在本地单节点 H2 配置顶层加入 `x-fastway-quic-port: 9443` 和 `x-fastway-hy2-port: 9444`，重新连接后生效。删掉这两个字段可恢复原端口。TCP 和默认 H2 不变。H3 会在成功收发数据时更新活动时间，空闲约 75 秒后停止复用。连接可能提前关闭。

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
| Shadowsocks、ShadowsocksR | Shadowsocks 支持常见流加密、AEAD 和 2022。Shadowsocks 支持 simple-obfs 的 HTTP 和 TLS 模式，以及关闭多路复用的 v2ray-plugin WebSocket 模式。[SSR 选项](#shadowsocksr)覆盖 28 种加密方式、14 种协议和 6 种混淆。 |
| VMess AEAD、VLESS、Trojan | 支持 TCP、带 HTTP 头的 TCP、WebSocket、gRPC、HTTPUpgrade 和 XHTTP。VMess 支持 `auto`、`aes-128-gcm` 和 `chacha20-poly1305`，要求 `alterId` 为 0 或省略。VLESS 可使用 Reality。Vision 要求原始 TCP 搭配 TLS 或 Reality。 |
| Hysteria、Hysteria 2 | 第一版使用标准 QUIC，需提供上下行速率。第二版支持 Salamander、Gecko 和端口跳跃。 |
| TUIC | v4 用令牌，v5 用 UUID 和密码。只支持固定端口。 |
| AnyTLS | 支持 v2。每个 TCP 流单独建立并验证 TLS 连接。 |
| Snell | 支持 v1 至 v5，每个 TCP 流单独连接。五个版本均支持 HTTP 混淆，v1 至 v3 还支持 TLS 混淆。建议明确指定版本。省略时，Surge 节点行默认 v1，`snell://` 链接默认 v4。 |
| Mieru | 支持 v3 的 TCP 模式，可叠加 TLS。使用单个固定端口、标准握手和用户名密码，每条连接只开一个会话。可读取 `mierus://` 简易链接。 |
| SSH | 使用密码认证，必须指定 Ed25519 服务器公钥或其 SHA256 指纹。仅允许 TCP 转发。 |

各传输的[应用 UDP 转发范围](#udp-转发)需单独确认。

订阅上限为 20 MiB、16,384 条节点记录，文本节点行上限为 64 KiB。**设置**会显示跳过的文本记录数。无法连接的协议或参数组合可能在**节点**页显示为**不支持**。无兼容节点、节点重名或固定节点失效时，刷新失败并保留原缓存。按序号选择的私人备用线路要求每条节点记录均可解析，以免选中其他服务器。

Fastway 不会跳过 TLS 证书校验。simple-obfs 和 Snell 的 TLS 混淆仅模拟数据格式，不提供证书校验。订阅不能加载本机设备身份、导入 WireGuard 私钥、加入 Tailscale 网络或启动外部程序。

### ShadowsocksR

公共 SSR 节点使用 `type: ssr` 或 `ssr://` 链接，转发应用 TCP。Fastway 支持以下选项。服务端通常只实现其中一部分，组合必须与服务端一致。

| 字段 | 支持的值 |
| --- | --- |
| `cipher` | `none`、`table`、`rc4`、`rc4-md5-6`、`rc4-md5`、`aes-128-cfb`、`aes-192-cfb`、`aes-256-cfb`、`aes-128-ctr`、`aes-192-ctr`、`aes-256-ctr`、`bf-cfb`、`camellia-128-cfb`、`camellia-192-cfb`、`camellia-256-cfb`、`cast5-cfb`、`des-cfb`、`idea-cfb`、`rc2-cfb`、`seed-cfb`、`salsa20`、`chacha20`、`chacha20-ietf`、`aes-128-gcm`、`aes-192-gcm`、`aes-256-gcm`、`chacha20-ietf-poly1305`、`xchacha20-ietf-poly1305` |
| `protocol` | `origin`、`verify_simple`、`auth_simple`、`auth_sha1`、`auth_sha1_v2`、`auth_sha1_v4`、`auth_aes128_md5`、`auth_aes128_sha1`、`auth_chain_a`、`auth_chain_b`、`auth_chain_c`、`auth_chain_d`、`auth_chain_e`、`auth_chain_f` |
| `obfs` | `plain`、`http_simple`、`http_post`、`http_mix`、`tls1.2_ticket_auth`、`tls1.2_ticket_fastauth` |

协议和混淆默认分别为 `origin` 和 `plain`。请保留服务商给出的 `protocol-param` 和 `obfs-param`。AES 认证和链式认证接受用冒号分隔的数字用户 ID 和密钥。`auth_chain_f` 可在末尾加 `#秒数` 指定时间间隔。HTTP 和票据混淆可填逗号分隔的主机名列表。HTTP 模式允许在 `#` 后附加用转义换行分隔的请求头，Host 由主机名列表决定。

默认情况下，`verify_simple` 和 `auth_simple` 使用早期 SSR 参考服务端的报文格式。如果对端要求旧版 Fastway 格式，请在该节点设置 `protocol-param: fastway-legacy`。旧格式的 CRC-32 校验值不同，每帧载荷最多 2,000 字节。`auth_simple` 的服务端还会发送 12 字节的开场信息。Fastway 在连接前选定格式，验证失败就关闭连接，不按另一种格式重发请求。

保留这些选项是为了兼容旧服务器。`none` 不在加密层保护内容，多种旧算法缺少认证，票据混淆也不验证 TLS 证书。能控制两端时，优先使用带认证的加密方式。私人网关的 **SSR** 选项在已配对的双向认证连接内运行。

## 导入本地 Clash 配置

1. 断开连接，点击**导入配置**，选择本地 YAML 或 JSON。可先用[示例配置](../examples/clash-rules.example.yaml)做离线检查。连接前请把 `127.0.0.1:1081` 换成可信的 SOCKS5 节点。
2. 如需单次运行可信的 [Clash Verge 脚本](https://www.clashverge.dev/guide/script.html)，勾选**选择本地 Clash Verge 脚本（仅本次导入）**，选择本地 `.js`，点**运行并预览**。[示例脚本](../examples/clash-rules.example.js)只允许 `ExampleVPN` 直连 `corp.test` 及其子域名。它访问其他目标、其他进程访问这些域名时，原有拒绝规则依旧生效。
3. 核对策略组、规则数量和直连提示，确认后保存本次结果。取消会保留原配置。后续连接和刷新订阅均不再运行脚本。

脚本能读取完整配置，包括密码和订阅地址，运行前请先审阅。定义同步函数 `main(config, profileName)` 并返回配置对象。`profileName` 是含扩展名的文件名。只允许改动 `rules` 和 `proxy-groups`。脚本不能新增测速地址，也不能用于包含私人身份或备用设置的配置。自动策略组未指定地址时会请求 `cp.cloudflare.com`。改动分流规则可能改变哪些节点能看到你的访问目标。

可选的 JavaScriptCore 辅助程序在独立进程中运行，沙箱默认拒绝访问。脚本不能使用文件、网络、命令行、原生模块或异步扩展。隔离失败会终止导入。配置上限为 20 MiB，脚本上限为 1 MiB，CPU 时间上限为 2 秒，另设 5 秒超时。辅助程序会采样检查内存用量，阈值为 256 MiB，短时峰值可能超过阈值。

### 分流规则和数据文件

导入器支持部分 [Mihomo 规则](https://wiki.metacubex.one/config/rules/)。未知规则或不存在的策略目标会阻止导入。遇到内嵌脚本、外部控制器、自定义 DNS 等被忽略的设置时会提示。命令行可用 `fastway-core --config examples/clash-rules.example.yaml --check-import` 离线检查，数据目录不同时加 `--asset-dir DIR`。

| 规则 | 匹配方式 |
| --- | --- |
| `PROCESS-NAME`、`PROCESS-PATH` | 匹配本地套接字所属进程的可执行文件名或完整路径，忽略 ASCII 大小写。`-WILDCARD` 变体支持 `*` 和 `?`。`-REGEX` 变体使用 Rust 正则语法，默认区分大小写。 |
| `NETWORK,tcp`、`NETWORK,udp` | 按应用流量类型匹配。可用 `AND`、`OR` 和 `NOT` 组合条件。 |
| `GEOIP,CN`、`GEOIP,private`、`GEOSITE,cn` | 分别使用本地国家或地区数据、内置私有和保留网段、本地域名数据。国家代码或分类名前的 `!` 表示取反。内置私有网段与其他客户端的清单可能有差异。 |
| `RULE-SET,internal` | 引用同名的[规则集](https://wiki.metacubex.one/config/rule-providers/)。`domain`、`ipcidr`、`classical` 可用 YAML 或文本，MRS 支持域名和 IP 列表。`classical` 只写匹配条件，不带策略目标，不能嵌套其他规则集。 |

仅在需要判断进程规则时，内核才会查询 macOS 或 Linux 上属于同一用户的套接字和进程信息。实际建连的可能是浏览器辅助程序、VPN 客户端或前置代理。无法确认归属或归属有歧义时会阻断该流量，`NOT` 中的条件也一样。排在前面的规则仍可先匹配，建议把范围较小的例外放在前面。不同程序可能同名，请仅将进程匹配用于选路。

域名请求遇到 IP 规则时可能交给本地 DNS 解析。需要解析但查询失败时会阻断流量。给该规则加 `no-resolve` 后，它只匹配目标本来就是 IP 的请求，域名留给后续规则或节点解析。若最终直连，仍可能需要本地 DNS。TUN 虚拟 DNS 会为规则匹配保留域名。

发布版应用带有指定版本的 `geoip.dat` 和 `geosite.dat`。独立内核使用外部分组时需要本地数据文件。可把 V2Fly 数据或 `Country.mmdb`（读取 `country.iso_code`）放到配置旁边，也可以用 `x-fastway-geoip` 和 `x-fastway-geosite` 指定相对路径。本地文件优先。会话内重载时沿用已选定的本地路径，文件丢失或损坏会保留原规则。重连时会重新查找默认文件。要一直使用指定文件，请明确填写路径，文件缺失或损坏时配置无法启用。小型自定义数据可用按分类列出条目的 YAML 或每行 `分类,值` 的文本。运行时不会按 `geox-url` 下载地理库。

不需要远程下载时，可选 `type: inline` 搭配 `payload`，或 `type: file` 搭配相对 `path`。文件路径不能越出配置目录或经过符号链接。`type: http` 会经物理网络直连被引用的规则源。请用可信的 HTTPS 地址。明文 HTTP 仅允许回环 IP，不跟随重定向。提供方可以看到你的 IP，也能改变哪些目标命中规则。没有缓存时首次下载必须成功。按 `interval` 秒刷新，默认 86,400 秒，范围为 60 至 604,800 秒。刷新失败保留上一份通过校验的数据。修改远程来源后请断开重连。最多 64 个规则源，每份列表上限 20 MiB，规则集索引的估算总量上限为 128 MiB。

## UDP 转发

使用 TUN 或支持 [SOCKS5 UDP ASSOCIATE](https://datatracker.ietf.org/doc/html/rfc1928) 的本地客户端。只设置 HTTP 系统代理不能接管任意应用 UDP。SOCKS5 控制连接需保持打开。UDP 中继绑定回环地址，只接受同一个客户端端点，不支持 SOCKS 分片。空闲 UDP 流在 60 秒后过期。

| 线路 | 应用 UDP 支持范围 |
| --- | --- |
| `DIRECT` | 明确选中时使用当前物理网络。 |
| SOCKS5、Shadowsocks | 普通 SOCKS5 要求中继与控制端 IP 相同。Shadowsocks 支持无插件的原生 AEAD 和 2022。 |
| VLESS、VMess、Trojan | 使用兼容的流式传输。VMess 和 Trojan 支持原生 TCP、WebSocket、HTTPUpgrade。VMess 和 VLESS 可用 XUDP。Vision 仍遵守 UDP/443 限制。 |
| 公共 Hysteria 2、TUIC v4/v5 | 上游需允许 UDP。TUIC 支持原生数据报和 QUIC 流中继。实际包长受路径 MTU 和协议限制。 |
| 已配对的 `fwp-wg` 或 `fwp-h3` | 节点需开启 `udp: true`。WireGuard 后端解密后按目标端口放行。MASQUE 通过 CONNECT-UDP 使用原生 QUIC 数据报。超过路径上限的报文可能丢失。 |
| 私人 `fastway-mtls` 的 TLS 传输 | [两端都开启](../deploy/private-proxy.md#转发应用-udp)后，可通过选定的认证流转发应用 UDP，含私人 Hysteria 2。支持复用的传输按应用 TCP、UDP 分开建连，首次发送 UDP 会多一次握手。 |
| [单独配对的 WireGuard](../deploy/wireguard-mac/README.md) | 使用独立的 UDP 通道和密钥。TLS 网关的端口清单不适用于 WireGuard。可在节点设置 `udp: false` 或在组设置 `disable-udp: true` 禁用应用 UDP。 |
| 其他节点，含公共 SSR | 不转发应用 UDP。 |

节点的 UDP 标记表示本机实现具备转发能力，运营方是否放行还要实测。可在节点设置 `udp: false`，在订阅源设置 `override: {udp: false}`，或在策略组设置 [`disable-udp: true`](https://wiki.metacubex.one/config/proxy-groups/)。订阅源不能重新启用节点已禁用的 UDP。策略组禁用 UDP 后，经过该组的流量也受此限制，包括手动固定的成员。要在规则模式下拒绝所有应用 UDP，请将 `NETWORK,udp,REJECT` 放到首行。

不支持的 UDP-over-TCP 设置和封包格式会阻止该节点转发 UDP。自动组可在发包前跳过只支持 TCP 的成员，选择支持 UDP 的代理。若选中的私人网关未启用 UDP，则阻止该报文。手动固定优先。UDP 不抢跑、不向另一节点重发已发送的包，也不会因代理缺少 UDP 就改走直连。更改策略会终止旧流。TUN 的 MTU 为 1,500 字节，不重组 IP 分片，超过 MTU 的 UDP 回包会丢弃。

Hysteria、Hysteria 2、TUIC 和 HTTP/3 节点自身需要本地网络允许 UDP 出站。TrustTunnel 会向节点发送平台名称和 Fastway 应用名。

## 选择私人网关传输方式

多台 VPS 请[为每条路径单独建节点](#按规则分开私人网关和订阅节点)。只有一台 H2 网关时，可使用下面的传输控件。[固定隐私模式](../deploy/privacy.md)要使用独立配置。订阅无法建立设备配对。

连接[已配对的私人网关](../deploy/private-proxy.md)时，在本地配置中使用 `type: fastway-mtls`。Fastway 按服务器的 IPv4 地址和端口查找设备身份。请将私钥保存在配置文件之外。订阅中的 `type: hysteria2` 节点使用订阅自身的凭据。

| 私人节点设置 | 网关服务 | 适用场景 |
| --- | --- | --- |
| `network: fwp-wg` | 同一专用端口的 TCP 和 UDP | 高性能隐私模式使用独立 WireGuard 设备密钥、双向认证控制连接和等长包头保护。 |
| `network: fwp-h3` | 专用 UDP 端口 | HTTP/3 隐私模式通过 QUIC 双向认证。TCP 使用 CONNECT，应用数据报使用 CONNECT-UDP。 |
| 省略 `network` | TCP 443 | 每条连接单独建立 HTTP/1.1 CONNECT 隧道。旧配置可继续使用。 |
| `network: h2` | 原有 TCP 服务 | 新生成的配置使用 H2 复用已认证的连接。旧版网关仍可协商 HTTP/1.1。 |
| `network: hysteria2` | 独立的 UDP 443 服务 | 沿用原证书，[同时测试 QUIC 和 TCP](../deploy/private-proxy.md#并行测试-hysteria-2)。每个会话最多承载 64 条并发流。 |

先[配对隐私网关](../deploy/privacy.md)，再导入对应的本地配置。**服务器**页会显示固定模式，更换配置才能切换。私人连接失败后不会改走其他协议、裸 WireGuard 或直连。全局直连模式和显式 `DIRECT` 规则仍会绕过网关。连接页会隐藏所有逐条记录，包括直连记录，汇总计数仍可查看。

旧名称 `privacy-wg`、`privacy-h3` 仍可读入，应用显示 `fwp-wg`、`fwp-h3`。配对 `fwp-wg` 时可选严格 DNS over TLS，查询加密至指定解析器，认证失败即停止。原有 53 端口配置保持不变。HTTP/3 网关使用系统解析器。两种模式都保留可观察的流量大小、时序和网关 IP。见[浏览器对照实测](fwp-validation.zh-CN.md)。

只有两种 TCP 方式支持[临时备用订阅](../deploy/private-proxy.md#临时使用旧订阅作备用)。私人 Hysteria 2 配置只能包含一个节点，不能设置订阅提供方、备用策略或策略组备用线路。省略策略组时，内核会创建手动选择的 `select` 组，不安排定时测速。连接失败时直接返回错误，不会换用 TCP 或其他节点重试。显式的 `DIRECT` 和 `REJECT` 规则仍然生效。

已有配置可在私人节点上增加 `network: h2`。如需按实际请求连接网站，请在配置顶层设置 `x-fastway-preconnect: false`。这两项只改本地配置，保留原有规则和备用截止时间，无需重新部署网关。

## 对比私人协议

连接仅含一个本地 `fastway-mtls` 节点、`network: h2` 且没有订阅提供方的配置。打开**服务器**或按 **⌘6**。列表显示客户端支持的选项，选择前请核对[网关已启用的监听器](../deploy/private-proxy.md#增设多协议服务)。[一个 systemd 服务](../deploy/private-proxy.md#用一个服务运行多个工作进程)可以用同一份配对身份运行全部 21 种 TLS 1.3 传输。[独立配对 WireGuard](../deploy/wireguard-mac/README.md) 后会多出一项，使用独立公钥认证。

1. 在**性能对比**里按住 ⌘，选中 H2 和至少一条候选线路。点击**测速所选**，也可以用**全部测速**测试所有选项。点击**对比 H2 与 WireGuard**可只测这两项。测速可随时取消。
2. 查看下载、上传、首字节延迟、波动、成功率、复用率和最近失败原因。**测速历史**为当前网络的每种协议保留最近 8 次记录。页面另列实际连接的统计。
3. 选择**手动指定**并锁定协议，或选择自动模式。点击**应用设置**。**新连接**显示选择结果，实际访问后可在**最近协商**确认成功使用的协议。`network: h2` 仍表示原始配置。
4. 选择**默认 H2** 并应用，恢复原有的协议协商、预连接和限时备用。重启内核也会恢复此默认值。

设置仅影响新的私人连接，已建立的 TCP 流可以继续。切换私人传输或选择模式时，原有的私人 UDP 会话结束，显式直连的会话继续。手动和自动模式不取用旧的预连接，不启用备用订阅，也不会换协议重试同一请求。显式直连和拒绝规则继续生效。SOCKS4 只接收 IPv4 地址，访问域名请选 SOCKS4a。

WireGuard 复用当前 TUN 或本地代理，支持公网 IPv4 的 TCP 和 UDP。选择 WireGuard 时，需代理的域名经隧道向 `1.1.1.1:53` 查询 IPv4 地址，直连规则仍使用本地网络。组或节点禁用 UDP 时，应用的 UDP 代理仍会被拒绝。复用率反映设备复用，不能据此推断握手次数。切换物理网络可能中断原有 WireGuard 连接。移除配置顶层的 `x-fastway-wireguard-port` 并重连即可停用。

### 按流量分流

[配对 WireGuard](../deploy/wireguard-mac/README.md) 后，按 **⌘6** 打开**服务器**。选择**按流量分流**，点击**应用设置**，无需先测速。要让国内和局域网流量直连，请使用规则模式，将[直连规则放在最后一条 MATCH 前](../deploy/wireguard-mac/README.md#pair-the-mac)。只有命中私人网关的流量才会选择协议。全局模式会跳过直连规则。

| 新连接 | 协议 |
| --- | --- |
| 日常浏览、已识别的 AI 域名、直接指定 IP 的连接、80 和 443 以外的端口 | H2 |
| 已知的视频域名，如 `*.googlevideo.com` 和 `*.nflxvideo.net` 的 80 和 443 端口 | WireGuard |
| 已知的下载域名，如 `release-assets.githubusercontent.com` 和 `dl.google.com` 的 80 和 443 端口 | WireGuard |
| 近期识别为大流量的同一主机和端口 | WireGuard |

Fastway 根据目标地址和接收字节数判断，不解密 HTTPS 来检查文件。未识别的域名先走 H2。如果访问该域名 80 或 443 端口的单条普通 TCP 连接收到 8 MiB，Fastway 会记住这个完整域名和端口 10 分钟。当前传输继续走 H2。期间访问同一主机和端口的其他新请求也可能走 WireGuard。已识别的 ChatGPT、Claude 和 Gemini 等 AI 域名不参与学习。[域名列表](../Core/src/state/private/traffic.rs)无法覆盖所有服务。

**最近协商**和**最近流量类型**显示最近成功的私人连接，不包含测速。**近期大流量**表示该域名和端口曾达到 8 MiB 阈值。

学习记录仅保存在内存中，最多 128 条。切换策略、清除测速记录或更换网络都会清空记录。已有 TCP 连接继续使用原协议，UDP 仍受节点和组的限制。分流模式不使用备用订阅或预连接，失败后不会换协议重试。选回**默认 H2** 或重启内核可关闭分流。

### 自动选择依据

| 模式 | 选择依据 |
| --- | --- |
| **智能选择** | 吞吐量占 45%，延迟占 35%，稳定性占 20% |
| **极速优先** | 按各项最佳实测值归一化后，下载占 80%，上传占 20% |
| **低延迟优先** | 首字节延迟中位数较低 |
| **稳定优先** | 成功率较高，相邻两次首字节延迟的差值较小 |

自动模式从 H2 开始，使用最近 30 分钟内已完成的对比更新选择。请同时测 H2 和当前协议。候选项须完成上传、下载和至少两次延迟测量。SOCKS4 不参与自动选择。评分提升超过 5% 才切换，60 秒冷却结束后会重新评估待选结果。依据过期后恢复 H2。内核出口变更或 Mac 检测到主 IPv4 网卡、网络服务、地址或网关发生变化时，会取消测速、清空记录，并将自动模式恢复到 H2。如果两个网络使用相同的设置，切换后请重新测速。手动指定的协议会保留。

### 测速流量

只有主动点击测速，内核才会依次通过选定的私人协议访问 `https://speed.cloudflare.com`。每项向 `/__down` 发出 3 次单字节请求和 1 次 1 MiB 下载，再向 `/__up` 上传 256 KiB 合成数据。对比两项约传输 2.5 MiB，21 项约 26.25 MiB，含 WireGuard 的 22 项约 27.5 MiB，另有协议开销。只有 SOCKS4 测速会通过本机出口 DNS 解析该固定域名。不会上传浏览内容。

每个请求限时 15 秒。首字节耗时包含私人拨号和 HTTPS 握手。传输速率从发出 HTTP 请求算到收到并验证响应。结果只反映经当前网关到 Cloudflare 的路径，无法预测其他网站速度或将来的可用性。不点击测速即可避免这些请求。策略组探测和连接检查由各自的设置控制。

## 读懂私人连接统计

在**连接**页将指针移到**主线新建连接**的统计数字上，可查看最近 64 次私人连接的结果。统计不含直连和测速，只保存在内存中，不记录目标域名。

- **成功 8/10** 表示 10 次新建连接中有 8 次主线成功，另 2 次可能由备用接替，也可能最终失败。预连接命中单独统计。中位耗时只统计主线成功的样本，包含网关连接目标的时间，不含网页加载时间。
- **主线失败**按阶段显示。TCP 网关分别统计 TCP、TLS 和 CONNECT。私人 Hysteria 2 网关中，**QUIC** 包括会话建立和认证，**目标连接**包括认证后的请求及网关连接目标的过程。
- **退避等待**表示连续失败后有多少请求等待过。等待过的请求也可能成功。即使备用接替成功，主线失败仍会计数。仅凭这些数字无法判断网络是否被封锁。

## 本机安装包

应用的部署目标为 macOS 13 及以上。在构建用的 Mac 上，从仓库根目录运行 `./scripts/package-app.sh`，可生成对应架构的安装包和 `.sha256` 文件。在 `dist/` 目录运行 `shasum -a 256 -c Fastway-*.pkg.sha256` 校验。安装位置为 `/Applications`。升级前请先断开并退出 Fastway。

通用包 `universal` 会在两种 Mac 上选择原生程序。若希望下载体积更小的安装包，Apple 芯片选择 `arm64` 版，Intel 选择 `x86_64` 版。在 Apple 芯片上运行 Intel 精简包需要 Rosetta 转译，可能[延长首次启动时间](private-udp-verification.zh-CN.md#新路径直接启动内核)。

在 Apple 芯片的 Mac 上构建通用包需要支持 Intel 的 macOS SDK。把下方的 `universal` 改为 `x86_64` 可单独制作 Intel 包，此时还需要 Rosetta 运行验收测试。

```sh
(cd Core && rustup target add x86_64-apple-darwin)
FASTWAY_ARCH=universal ./scripts/package-app.sh
```

默认构建给应用做本地临时签名，生成的安装包未签名。若已有相应证书，可用 `SIGNING_IDENTITY` 设置应用签名，用 `INSTALLER_IDENTITY` 设置安装包签名。公开分发还需单独处理 [Apple 公证](https://developer.apple.com/documentation/security/notarizing-macos-software-before-distribution)。随包校验文件用于核对完整性，请独立核验安装包来源。

发布版构建使用 [bundle-rules.py](../scripts/bundle-rules.py) 列出的文件和哈希。预先备好缓存时，可用 `FASTWAY_RULES_DIR` 指定数据目录，`FASTWAY_OFFLINE_BUILD=1` 禁用数据下载。Cargo 依赖也已缓存时，可加 `CARGO_NET_OFFLINE=true`。调试版只在 `FASTWAY_BUNDLE_RULES=1` 时附带地理库。

## 卸载 TUN 服务

先断开 TUN 并退出 Fastway。以下命令需要管理员权限，只移除 Fastway 的服务和辅助程序。再次开启 TUN 时会重新申请安装。

```sh
sudo launchctl bootout system/com.aiomni.fastway.tun
sudo rm -f /Library/LaunchDaemons/com.aiomni.fastway.tun.plist \
    /Library/PrivilegedHelperTools/com.aiomni.fastway.tun
```
