# Fastway 私人代理

[返回首页](../README.zh-CN.md) · [English](private-proxy.en.md) · [使用指南](../docs/guide.zh-CN.md)

这套配置适合一台 Mac 和一台有公网 IPv4 的 Linux 服务器。Fastway 用 TLS 1.3 双向证书验证连接，默认的 TCP 服务再用 HTTP CONNECT 请求目标。两个方向使用独立的签发证书，客户端核对服务器证书中的 IP。服务端只接受指定签发方的客户端证书。

使用 `fwp-wg` 或 `fwp-h3` 时，请按[专用网关说明](privacy.md)配对。原有部署脚本和服务器页的协议切换菜单用于已有的 H2 方案。

## 使用范围

- 每项服务最多同时处理 32 个未完成的握手，同一来源 IP 最多占 8 个名额。共用公网 IP 的设备共享这一上限。认证完成、失败、取消或 8 秒超时后释放名额。原 TCP 和 Hysteria 2 服务各自执行这些限制。多协议服务的 TCP 与 UDP 共用一组限额。
- 服务端仍然要求可信的客户端证书。请求客户端证书时不再附带客户端 CA 名称列表。发起握手的一方仍能读取服务端证书和签发者信息。
- 自动生成的配置只有一个节点，没有订阅和直连备用。选用规则模式时，连接失败会报错。手动切到直连、退出 Fastway 或关闭 TUN 后，系统可以直接联网。系统代理模式只覆盖遵守代理设置的应用。
- 配置中的 `x-fastway-preconnect: true` 会在收到实际回包后为 `chatgpt.com`、`api.openai.com`、`openai.com` 的 443 端口各保留至多一个备用连接。预连接使用经过双向认证的通道，不会提前发送网页请求，闲置 6 秒后关闭。同一域名连续两次预连接过期后，暂停补充。若请求间隔有规律，允许再延后尝试一次。6 秒内收到两次实际回包也会恢复补充。命中可用的预连接后，过期计数清零。即使不再访问该站点，预连接也会多发送一次对该站点的 CONNECT。设为 `false` 可关闭网站预连接，保留 H2 网关连接复用。
- TCP 只转发公网 IPv4 的 80 和 443 端口。[应用 UDP](#转发应用-udp) 需明确放行目标端口。域名传给服务器解析，私网、本地地址、元数据地址及其他保留地址都会被拒绝。不支持纯 IPv6 目标和目标端口 22。
- 服务器能看到目标域名、地址和流量特征。请使用 HTTPS 保护到网站的内容。Fastway 服务本身不记录访问目标，系统日志、DNS 服务商和云平台各有自己的记录策略。
- 私钥以权限受限的文件保存。同一 Mac 账户下的其他进程和管理员可能读取它。本机其他进程也能使用正在运行的本地代理。YAML 不含私钥，单独复制 YAML 不能在新设备上连接。请勿把密钥目录交给订阅源或上传到代码库。

## 复用连接和选择直连域名

脚本新生成的配置使用 `network: h2`，国内直连默认关闭。现有配置保持原样。要复用网关连接，请在私人节点上添加 `network: h2`。示例还用 `x-fastway-domestic-direct: true` 开启了可选的国内直连。请编辑原有私人配置，保留实际服务器 IP、预连接选项、已有规则和备用截止时间。下面的示例使用文档专用地址。

```yaml
mode: rule
x-fastway-domestic-direct: true
proxies:
  - {name: Private, type: fastway-mtls, server: 192.0.2.10, port: 443, network: h2}
proxy-groups:
  - {name: AUTO, type: select, proxies: [Private]}
rules:
  - MATCH,AUTO
```

- **连接复用**。同一端口通过 TLS 协商 HTTP/2，旧端可以继续使用 HTTP/1.1。连接池优先复用第一条连接，容量用完时可再建第二条。每条连接正在建立和使用中的流合计最多 96 条。收到网关通告的较低上限后，按较低的值分配新流。更换网络后，新请求不再使用旧连接池。客户端空闲连接在 1 分钟后关闭，连续 5 分钟无数据传输的隧道也会关闭。共用同一条 TCP 连接的请求可能一起受到丢包影响。删除节点上的 `network: h2` 即可恢复 HTTP/1.1。CONNECT 失败时不会重放请求。
- **设备认证**。每条新建的私人 TCP 连接都完成独立的 TLS 1.3 握手。若网关未请求设备证书，或客户端未能选用证书，Fastway 会在发送应用数据前关闭连接，不启用备用。
- **流量控制**。私人 H2 的接收窗口为每条流 1280 KiB、每条连接 4 MiB。更新客户端影响下载，更新网关影响上传。三条停读流最多占用 3840 KiB，还有 256 KiB 可供其他流使用。
- **国内直连**。规则模式下先匹配已有规则。Fastway 在末尾的 MATCH 前插入[域名清单](../Core/src/config.rs)，覆盖 `.cn`、百度、京东、哔哩哔哩、虎扑、闲鱼等站点，以及 `doubanio.com`、`pddpic.com` 等专用资源域名。配置需要只有一个静态私人节点、没有订阅提供方，最后一条 MATCH 指向该节点或仅包含它的组。未列出的域名、第三方资源和裸 IP 仍按原规则处理。直连使用本地 DNS，本地网络可见目标，网站看到你的本地出口 IP。删除顶层字段 `x-fastway-domestic-direct` 或设为 `false` 即可关闭。直连失败不会转到旧订阅。
- **网关 DNS**。服务器按域名和端口缓存最多 256 条成功结果，每条最多 16 个通过检查的 IPv4 地址，保留 5 秒。每次连接都会重新排除本机和受限地址。地址变化可能需要 5 秒才生效。
- **连续失败后的等待**。同一网关在认证前连续两次发生网络故障后，下一次新握手先等待 250 毫秒。若继续失败，等待时间逐次翻倍，最长 2 秒。认证成功或切换网络后重置。可用的现有连接继续复用。等待计入主线建连时限，等待本身不会触发备用，也不会启动后台重试。
- **连接统计**。在**连接**页将指针移到**主线新建连接**的数字上，可[查看最近的连接结果](../docs/guide.zh-CN.md#读懂私人连接统计)。TCP 配置显示 TCP、TLS 和 CONNECT 失败次数。私人 Hysteria 2 配置分别统计 QUIC 会话建立和目标连接失败次数。复用会话后，网关 IP、连接时间和流量大小仍然可见。

### 直连域名变更

如果已经启用 `x-fastway-domestic-direct`，从 0.2.11 升级后，以下 15 个域名及其子域名也会匹配直连规则。要让某个主机继续走私人节点，可在最后一条 `MATCH` 之前加入显式规则，例如 `DOMAIN,bbs.hupu.com,Private`。将 `Private` 换成实际节点名。

`c-ctrip.com`、`cctv.com`、`doubanio.com`、`dpfile.com`、`fliggy.com`、`goofish.com`、`hupu.com`、`iqiyipic.com`、`meituan.net`、`pddpic.com`、`qunarzz.com`、`suning.com`、`xiachufang.com`、`xinhuanet.com`、`ykimg.com`。

## 转发应用 UDP

以下说明适用于 21 个 TLS 传输选项。[独立配对的 WireGuard](wireguard-mac/README.md) 使用自己的密钥和转发设置。

客户端和网关都需升级到 0.3.3 或更新版，两端默认关闭。按应用实际需求放行目标端口。本机能访问 Fastway 混合代理的进程都能使用这些端口。

1. **新网关**在下方首次部署命令中加上 `--udp-ports 443,3478-3481`。脚本会配置主服务，在生成的本地配置中设置 `udp: true`。**已有网关**请先备份服务文件和程序，升级程序后，在服务原有的 `ExecStart` 中添加该选项。保留原来的证书路径、监听地址和模式参数。使用默认主服务时，可执行 `sudo systemctl edit fastway-server.service` 写入以下覆盖配置。

```ini
[Service]
ExecStart=
ExecStart=/usr/local/bin/fastway-server --udp-ports 443,3478-3481 --listen 0.0.0.0:443 --credentials-dir %t/fastway-server
```

2. 执行 `sudo systemctl daemon-reload`，在维护时段重启已修改的服务。重启会中断现有连接。通过 `systemctl is-active fastway-server.service` 确认服务状态。如果还会使用多协议、Hysteria 2 或 BBR 服务，请分别为相应服务设置允许的端口，保留各自单元中的模式和路径。这里指定的是网关向外发送 UDP 的目标端口，无需新增监听端口。
3. 在已有本地配置的配对节点上加 `udp: true`，保留真实的服务器 IP、端口和传输模式。下方 IP 仅作示例。重连后使用 TUN 或支持 UDP ASSOCIATE 的 SOCKS5 客户端。确认选中的节点、UDP 流量计数和已知目标的实际回包。TCP 探测成功或界面出现 UDP 标记都不足以确认已转发。

```yaml
proxies:
  - {name: Private, type: fastway-mtls, server: 192.0.2.10, port: 443, network: h2, udp: true}
```

用逗号分隔单个端口和包含两端的范围，不加空格或前导零。可选端口为单独的 80、443，以及 1024 至 65535。最多 64 项，合计最多 4,096 个端口，重叠范围重复计数。网关解析域名后会核查返回的 IPv4 地址和本机接口，为每条流建立一个只连接到获准目标的 UDP 套接字。私人 SOCKS4 要求目标为公网 IPv4 地址。

21 种配对传输都可在认证流内传送应用数据报。网关先发送版本标识，客户端确认后才发送实际目标，网关放行后才发送应用数据。缺少开关、对端版本过旧、认证失败或目标被拒绝时，当前流结束。UDP 不启用备用订阅、不自动直连、不抢跑、不重放。私人 Hysteria 2 仍只协商 QUIC 流。可靠传输遇到丢包时，后续报文可能被延迟。网关单帧最多承载 65,507 字节，应用和 TUN 的包长限制依旧生效。

H2、Hysteria 2、Hysteria、TUIC v4/v5 和 HTTP/3 分别为应用 TCP 和 UDP 复用独立的连接。首个 UDP 目标会额外建立双向认证连接，后续目标可以复用它。每种流量在每个 H2 连接池中最多保留两条连接，每条最多 96 个并发流。每种 QUIC 传输为两类流量各缓存一个会话，每个会话最多 64 个并发流。两类流量共用设备身份和握手退避策略，仍会争用实际线路带宽。

每个网关进程最多接纳 128 条 UDP 流，闲置 60 秒即关闭。向目标发送的数据共享 64 MiB/s 的额度，允许突发 8 MiB，每包至少按 1 KiB 计。证书过期规则照常生效。要停止转发，在本地移除 `udp: true` 后重连。要取消所有客户端的访问，还需移除服务器参数，重启相应服务。TCP 目标仍限 80 和 443。

## 增设多协议服务

Fastway 0.3.0 可在同一台网关上[切换和比较 21 个选项](../docs/guide.zh-CN.md#对比私人协议)。已有 TCP 服务继续处理默认 H2 和 HTTP/1.1 CONNECT。下表端口为默认值，未安装对应服务的选项会失败。

| 监听地址 | 配对客户端可选的协议 |
| --- | --- |
| TCP 443 | HTTP/2 CONNECT、HTTP/1.1 CONNECT |
| UDP 443 | Hysteria 2 |
| UDP 8443 | TUIC v4、TUIC v5、Hysteria、HTTP/3 CONNECT（MASQUE TCP） |
| TCP 8443 | AnyTLS v2、VLESS、Trojan、Shadowsocks、ShadowsocksR、VMess、Snell v4、Mieru v3、SSH、SOCKS4、SOCKS4a、SOCKS5、NaiveProxy 和 TrustTunnel |

`fastway-multi` 在 8443 上按 ALPN 匹配处理程序，要求 TLS 1.3 双向证书认证。部分协议使用配对专用的会话凭据或上游连接确认，只供配套的 Fastway 客户端使用。网关没有明文代理入口。SSH 只接受一条 `direct-tcpip` 通道，不提供系统登录。NaiveProxy 和 TrustTunnel 每条连接使用一个 H2 流。MASQUE 使用 HTTP/3 CONNECT 流，不提供 CONNECT-UDP。所有模式都执行相同的目标限制。新进程会合并同时到达的相同 DNS 查询，缓存成功结果 5 秒，并在连接前复核地址。

确认已有网关的证书路径与 [systemd 单元](fastway-multi.service) 一致，TCP、UDP 8443 都空闲，两个安装路径均未使用。按需限制防火墙的来源地址。在服务器上使用适配其架构的 0.3.3 Linux 构建。下列操作保留原有服务和证书。

```sh
sudo install -m 0755 ./fastway-server /usr/local/bin/fastway-multi
sudo install -m 0644 ./deploy/fastway-multi.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl start fastway-multi.service
sudo systemctl is-active fastway-server.service fastway-multi.service
sudo ss -lntp 'sport = :8443'
sudo ss -lnup 'sport = :8443'
```

改用其他端口时，同步修改新服务的 `--listen` 和本地配置顶层的 `x-fastway-multi-port`，然后重新启动内核。节点的 `port` 仍为原端口，决定加载哪套设备身份。用**服务器 → 测速所选**验证 TCP 和 UDP 各一项，再执行 `sudo systemctl enable fastway-multi.service`。要撤回，在客户端恢复默认 H2，再运行 `sudo systemctl disable --now fastway-multi.service`。原 443 服务不需要重启。所有服务共用一个 IP，无法隔离整个 IP 不可达的风险。

## 并行测试 Hysteria 2

从 Fastway 0.2.13 起，可以用 QUIC 把应用的 TCP 请求送到同一网关。可选的 Rust 服务监听 UDP 443，与原 TCP 服务独立运行。两者读取同一套证书，都要求设备通过双向认证，对 TCP 执行相同的公网网页目标限制。Hysteria 2 的认证字段使用公开标记 `fastway-mtls`，连接仍需配对的客户端证书和私钥。

先确认已有私人网关，UDP 443 空闲且可达。准备与服务器架构匹配的新版 Linux 二进制文件。以下命令只适用于两个新路径均未占用的情况，在服务器上执行。保留原 TCP 可执行文件和服务。

```sh
sudo install -m 0755 ./fastway-server /usr/local/bin/fastway-hysteria2
sudo install -m 0644 ./deploy/fastway-hysteria2.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl start fastway-hysteria2.service
sudo systemctl is-active fastway-server.service
sudo systemctl is-active fastway-hysteria2.service
```

在 Mac 上将以下配置保存在仓库外的 `~/.config/fastway/trial.yaml`。将示例 IPv4 地址和端口改为现有设备身份对应的值。只留一个私人节点，省略订阅源、备用策略、密码和证书选项。示例使用手动选择组，不安排定时测速。省略策略组时，内核会自动创建同类型的组。

```yaml
mode: rule
proxies:
  - {name: Trial, type: fastway-mtls, server: 192.0.2.10, port: 443, network: hysteria2}
proxy-groups:
  - {name: AUTO, type: select, proxies: [Trial]}
rules:
  - MATCH,AUTO
```

在仓库根目录先离线检查配置和本地身份，再启动独立内核。离线检查不会访问网关。若已启用 TUN，请事先将 `FASTWAY_TUN_EGRESS` 设为物理网卡名，将 `FASTWAY_TUN_DNS` 设为该网卡的 DNS 服务器地址，多个地址用英文逗号分隔，避免测试流量再次经过隧道。

```sh
trial="$HOME/.config/fastway/trial.yaml"
Core/target/release/fastway-core --config "$trial" --check &&
  Core/target/release/fastway-core --config "$trial" --proxy-port 0
```

保持内核运行。在另一个终端里，把 `ip` 设为预期的公网出口 IPv4 地址，把 `trial_port` 设为刚打印的 `proxyPort`。以下可选检查通过 HTTP CONNECT 和 SOCKS5 向 `www.cloudflare.com` 以及 `www.gstatic.com` 或 `cp.cloudflare.com` 发送 HTTPS 请求，不会更改系统代理设置。

```sh
python3 -B scripts/verify-private.py "$ip" --port "$trial_port"
```

客户端在同一网卡上按应用 TCP 和 UDP 分别复用已认证的 QUIC 会话，每个会话最多承载 64 条并发流。距离上次申请新流满 60 秒后，下一个请求会建立新会话，原有数据流可继续传输。网关会关闭连续 5 分钟没有进度的 TCP 流。任一端的证书到期时，网关会终止会话。

请求失败后不会换用 TCP 或其他节点重放。QUIC 传输异常后，后续请求可以重新建立会话并认证。要恢复 TCP，退出测试内核，继续使用原配置。

要让服务随服务器启动，执行 `sudo systemctl enable fastway-hysteria2.service`。若只想停用 UDP 服务，执行 `sudo systemctl disable --now fastway-hysteria2.service`。将来换证后，分别重启已启用的服务才能加载新证书。两种传输共用一个 IP，一次请求成功无法证明长期可用。

## 临时使用旧订阅作备用

只有使用 HTTP/1.1 或 HTTP/2 的私人配置支持临时备用，默认关闭。可以从现有订阅缓存中指定一两个可信节点。备用服务商能看到经它转发的目标和流量特征。Fastway 无法保证持续可用或避免封锁。

启用时，在私人配置的顶层添加以下内容。用 Mac 上 `~/Library/Application Support/Fastway/subscriptions/` 内缓存的实际信息替换占位符。请在本机核对节点，不要发送或上传缓存。

```yaml
x-fastway-standby:
  cache: "<缓存文件名去掉 .yaml 后的 64 位小写十六进制字符串>"
  sha256: "<整个缓存文件的 SHA-256 小写十六进制摘要>"
  until: 1900000000
  indices: [0, 1]
```

- `until` 是授权截止时间，单位为 Unix 秒。上面的数字仅作格式示例。实际截止时间取它与缓存首行 `Fastway-Usage` 中 `Expire` 的较早值。`indices` 按尝试顺序选择一至两个不同的节点，首个节点的序号为 0。只选自己信任且已核验的加密节点。
- 缓存必须是当前账户拥有、权限为 0400 或 0600 的普通文件。内核在连接时读取一次，核对文件摘要。不下载新订阅，也不运行缓存中的规则。缓存缺失、改动、无有效到期时间或节点无法载入时，只使用私人节点。要重新选择备用节点或修改截止时间，请先断开，再导入新的配置。
- 每个新的网页连接都优先使用私人节点。主节点 TCP 连接不可达、认证前网络重置或实际建连和握手耗时达到 3 秒时（排队和退避不计入这 3 秒），依次尝试已选备用节点，每个节点的建连上限为 1.25 秒。主节点证书验证失败、主节点已认证后的 CONNECT 错误或网站返回错误时，不会切到旧订阅。备用 A 未能建立连接时可继续尝试备用 B。
- 旧服务商能看到经它转发的目标和流量信息，访问网站时应当使用 HTTPS。备用节点不参与自动测速或预连接。在「连接」页可查看备用状态和当前备用连接数。「备用待命」表示配置已通过本机检查，实际连通性取决于当时的网络和账号状态。
- 主线路恢复后，新连接优先走主线路，不重放已有请求。旧连接可继续使用原节点，截止时强制结束。到期后不再尝试旧订阅。若要提前停用备用，请导入原先只有私人节点的 `fastway.yaml`。
- 除非明确启用 `x-fastway-domestic-direct`，备用配置不会添加国内直连规则，不允许策略组把 `DIRECT` 作为成员或空组备用。用户显式编写的直连规则、手动直连模式和退出应用仍会影响出站方式。

## 首次部署

目标机需要 systemd、OpenSSL、iproute2、tar、coreutils 和空闲的 TCP 443。先从云控制台核对 SSH 主机指纹，在本机为这台机器配置 SSH 别名，并确认可以无交互登录。部署脚本需要 root 权限，普通管理员账号可加 `--sudo` 使用免交互 sudo。脚本不修改 SSH 或防火墙。

在 Mac 上从项目根目录构建应用。

```sh
./scripts/build-app.sh release
```

在与云主机同架构的 Linux 环境中，从项目根目录构建服务端。macOS 生成的 Mach-O 文件不能用于 Linux。

```sh
(cd Server && cargo build --release --locked)
```

将 Linux 的服务端文件复制到 Mac 的独立目录。以下示例假定它保存在 `$HOME/fastway-linux/`。请将 SSH 别名和文档示例地址 `192.0.2.1` 替换为实际值。客户端需要 Python 3.9 及以上和 OpenSSL 3。若系统使用 LibreSSL，可将 `OPENSSL` 指向已有的 OpenSSL 3 可执行文件。

```sh
host=your-ssh-alias
ip=192.0.2.1
binary="$HOME/fastway-linux/fastway-server"
python3 -B scripts/deploy-server.py "$host" "$ip" "$binary"
```

脚本拒绝覆盖已有服务、程序、证书目录或本机身份。服务器在本机生成自己的私钥，只送回证书请求。Mac 在内存中生成两把临时签发密钥，签发后不保存它们。上传前后核对程序和证书的 SHA-256。服务以 systemd 动态用户启动，限制进程权限、内存和并发，随系统启动。

若上传时 SSH 中断，先检查远端的 `systemctl status fastway-server`、`ss -ltnp 'sport = :443'` 和 `/etc/.fastway-*`。不要直接删除本机身份或覆盖运行中的服务。

## 连接和验证

1. 保留原配置及其关联文件。在 Fastway 中断开旧连接，点「导入配置」。按 ⇧⌘G 打开路径栏，输入 `~/.fastway/identities/`，进入对应的 `IP-443` 目录，选 `fastway.yaml`。
2. 选择 TUN 或系统代理。连接后应显示服务节点 `Private`。如果应用报告配置不可用，确认正在使用带 `fastway-mtls` 支持的新版内核。
3. 在项目根目录运行下面任一命令。测试通过 HTTPS 向 Cloudflare 核对出口，再请求 Google 或 Cloudflare 的 204 连接检查地址。若云主机通过 NAT 访问公网，使用云主机实际的出口地址作比较。

```sh
python3 -B scripts/verify-private.py "$ip" --tun
# 或使用「连接」页显示的本地代理端口
python3 -B scripts/verify-private.py "$ip" --port 7890
```

## 停用、换证和恢复

在服务器执行 `systemctl disable --now fastway-server` 可立即断开 TCP 会话并停止 TCP 服务的开机启动。若装过 UDP 服务，停用旧身份前还要执行 `systemctl disable --now fastway-hysteria2.service`。装有多协议服务时一并执行 `systemctl disable --now fastway-multi.service`。每个进程各自持有已加载的凭据。需要恢复旧网络时，先断开 Fastway，再导入原配置。使用备份恢复时，`profile.yaml` 与 `profile.json` 必须来自同一份备份，完全退出应用后才可还原。

证书有效期为 365 天。可用以下命令检查到期时间，第二条在到期前 30 天内返回非零退出码。

```sh
cert="$HOME/.fastway/identities/$ip-443/client.crt"
openssl x509 -in "$cert" -noout -enddate
openssl x509 -in "$cert" -noout -checkend 2592000
```

换证或私钥丢失时要重新签发两端的身份。先停用服务器，把本机对应的 `IP-443` 目录和服务器的 `/etc/fastway-server` 移到各自受限的备份目录。将该服务的 `/usr/local/bin/fastway-server` 和 `/etc/systemd/system/fastway-server.service` 一并移出原位置，执行 `systemctl daemon-reload`，按首次部署步骤重装、导入并验证。如果发生密钥泄露，不要恢复旧身份。云主机公网 IP 变化时也需要重新签发。

## QUIC BBR

使用 0.3.3 Linux 构建和现有证书。先检查两个新 UDP 端口与安装路径空闲，按需限制来源。下列命令在仓库根目录运行，假定 Linux 二进制位于当前目录。原服务保持运行。

```sh
for unit in fastway-quic-bbr fastway-hysteria2-bbr; do
  sudo install -m 0755 fastway-server "/usr/local/bin/$unit" || exit 1
  sudo install -m 0644 "deploy/$unit.service" /etc/systemd/system/ || exit 1
done
sudo systemctl daemon-reload
sudo systemctl enable --now fastway-quic-bbr fastway-hysteria2-bbr
sudo journalctl -u fastway-quic-bbr -u fastway-hysteria2-bbr -o cat | grep '^fastway_quic '
```

UDP 9443 承载 H3、TUIC 和 Hysteria 1，9444 承载 Hysteria 2。验证各协议后按[指南](../docs/guide.zh-CN.md#quic-bbr)设置客户端端口。回退时先恢复客户端原端口，再执行 `sudo systemctl disable --now fastway-quic-bbr fastway-hysteria2-bbr`。

两个单元通过 `--quic-stats` 向本机日志写入认证后每条连接的累计值，不含地址或目标。只汇总 `final=1`，限流或异常退出可能漏记。拥塞事件和判丢包数分别统计，`retransmitted_stream_bytes` 仅计重新发送的 STREAM 载荷字节。要停用统计，移除该参数、重载单元并重启对应的并行服务。
