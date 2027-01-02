# Fastway 私人代理

[返回首页](../README.zh-CN.md) · [English](private-proxy.en.md) · [使用指南](../docs/guide.zh-CN.md)

本页适用于自己管理的 Fastway 服务器。访问单位的 Cisco AnyConnect 网关请使用[公司 VPN](../docs/guide.zh-CN.md#公司-vpn)，无需在公司网关上安装 Fastway 服务。

准备一台有公网 IPv4 或 IPv6 的 Linux VPS 和一台客户端。两端通过 TLS 1.3 双向认证。客户端会核对网关证书中的 IP。每把私钥都应留在生成它的设备上。

| 场景 | 操作入口 | 示例中的公网监听端口 |
| --- | --- | --- |
| 首次接入一台设备 | [配对安装](#首次部署)后[验证连接](#连接和验证) | 仅需 HTTPS 时，全程省略 `--unified --workers 2`，只开放 TCP 443 |
| 一台 VPS 上运行多进程或多种协议 | 安装前[预览统一服务](#用一个服务运行多个工作进程) | 443 和 8443 各自同时监听 TCP 与 UDP |
| 同时使用多台 VPS | 每台分别配对，再[组合多台网关](#组合多台网关) | 使用各自的主端口和辅助端口 |
| 专用 WireGuard 或 MASQUE | [配置专用监听器](privacy.md) | 独立于 H2 服务 |

部署统一服务时，先运行 `fastway-server plan --unified --workers 2 --json` 并保存方案。预览不会检查 VPS，也无法确认端口空闲。安装前要在目标机执行预检。统一服务已占用的端口不能再启动第二套监听器。

## 使用范围

- 每组监听器最多同时处理 32 个未完成的握手，同一来源 IP 最多占 8 个名额。共用公网 IP 的设备共享这一上限。认证完成、失败、取消或 8 秒超时后释放名额。主服务和 Hysteria 2 各自执行这些限制。多协议组的 TCP 与 UDP 共用一组限额。
- 服务端仍然要求可信的客户端证书。请求客户端证书时不再附带客户端 CA 名称列表。发起握手的一方仍能读取服务端证书和签发者信息。
- 自动生成的配置只有一个节点，没有订阅和直连备用。选用规则模式时，连接失败会报错。手动切到直连、退出 Fastway 或关闭 TUN 后，系统可以直接联网。系统代理模式只覆盖遵守代理设置的应用。
- 配置中的 `x-fastway-preconnect: true` 会在收到实际回包后为 `chatgpt.com`、`api.openai.com`、`openai.com` 的 443 端口各保留至多一个备用连接。预连接使用经过双向认证的通道，不会提前发送网页请求，闲置 6 秒后关闭。同一域名连续两次预连接过期后，暂停补充。若请求间隔有规律，允许再延后尝试一次。6 秒内收到两次实际回包也会恢复补充。命中可用的预连接后，过期计数清零。即使不再访问该站点，预连接也会多发送一次对该站点的 CONNECT。设为 `false` 可关闭网站预连接，保留 H2 网关连接复用。
- TCP 只转发公网 IPv4 和 IPv6 的 80 和 443 端口。[应用 UDP](#转发应用-udp) 需明确放行目标端口。域名传给服务器解析，私网、本地地址、元数据地址及其他保留地址都会被拒绝。不支持目标端口 22。
- 服务器能看到目标域名、地址和流量特征。请使用 HTTPS 保护到网站的内容。Fastway 服务本身不记录访问目标，系统日志、DNS 服务商和云平台各有自己的记录策略。
- 私钥以权限受限的文件保存。同一 Mac 账户下的其他进程和管理员可能读取它。本机其他进程也能使用正在运行的本地代理。YAML 不含私钥，单独复制 YAML 不能在新设备上连接。请勿把密钥目录交给订阅源或上传到代码库。

## 配对 Android 手机

连接前打开 **设置 → 应用分流**，按包名核对测试应用，确认保存的模式会接管该应用。手机配对不会引入[标准订阅的自动直连规则](../Android/README.md#构建-7-的变化)。

配对后，亮屏和熄屏时各请求一次可核验的公网 IPv4 或 IPv6 网页，从接收端确认送达。熄屏后通知可能由速率改为显示 80/443 端口限制。先亮屏核对累计字节数，再决定是否调整监听器。

为手机准备独立监听器，打开[手机配对页面](../Android/README.md#私人网关)。手机在本地生成私钥。首次部署第 2 步用手机导出的 `client.csr` 代替桌面端请求，不要复制其他设备的私钥。

签发后只需返回 `pair/client/client.crt` 和 `pair/client/server-ca.crt`。在手机输入签发时使用的 IP 地址和主端口。双栈配对时用英文逗号隔开两个 IP。可分别用公网 IPv4 和 IPv6 网站的 TCP 443 验证。手机私人模式阻止局域网、保留地址、应用 UDP 和其他 TCP 端口。改用 QUIC 传输也不会改变该限制。下文的多网关配置和备用线路适用于桌面端。

## 双栈配置

IPv4 客户端访问不了纯 IPv6 网站时，先查网关出口。手机无法通过 IPv6 连上网关时，先查监听地址、入站防火墙和证书。可用[回环验证](../docs/benchmarks.zh-CN.md#双栈验证)单独检查地址选择。

入口和出口独立选路。只升级网关并提供 IPv6 出站路由，就可以继续用原 IPv4 配置和证书，通过域名访问纯 IPv6 网站。双栈域名的出口地址可能改变。使用出口白名单时请同时核对两个公网地址。

单地址入口保留现有设置。新建纯 IPv6 入口时，监听参数用 `--listen '[2001:db8::10]:443'`。证书和配置中的地址不加方括号。身份目录使用主 IP 的规范形式，例如 `2001:db8::10-443`。YAML 中用引号包住 IPv6。

要给同一台 VPS 启用两个入口，请按下文首次部署步骤做以下调整。示例地址仅供说明。

1. 核对两族防火墙和路由。预检、配置校验和安装都加上 `--listen '[::]:443'`，同一组端口会监听所有 IPv4 和 IPv6 接口。默认仍为 `0.0.0.0:443`。
2. 签发时用 `identity issue --ip 192.0.2.10 --alternate-ip 2001:db8::10`，保留原命令的 `--client-csr` 和 `--out`。生成配置时用 `profile 192.0.2.10 --alternate-ip 2001:db8::10 --installed`。旧证书若只覆盖一个 IP，需先为两个地址重新配对。请在新目录生成，保留旧凭据和配置以便恢复。
3. 核对本地节点。两个地址共用端口和设备身份。Android 配对时在地址栏输入 `192.0.2.10,2001:db8::10`。

```yaml
proxies:
  - name: Private
    type: fastway-mtls
    server: 192.0.2.10
    x-fastway-alternate-ip: "2001:db8::10"
    port: 443
    network: h2
rules:
  - MATCH,Private
```

客户端先尝试 `server`。网络不可达时立即尝试另一个地址，握手仍在等待时则在 250 毫秒后启动第二次尝试。只有先通过认证的连接会收到目标。客户端校验实际连接的 IP。证书错误和网关拒绝不会触发地址切换。删除 `x-fastway-alternate-ip` 即可固定入口。私人 Hysteria 2 只在 QUIC 内切换。如果底层无法区分证书错误和网络错误，连接会停止。

网关先检查 DNS 返回的所有地址。任何一项属于本机、内网或保留范围都会拒绝整组。TCP 先尝试解析结果中的首选地址族，失败或等待 250 毫秒后尝试另一族。UDP 仅在建立套接字失败时换地址，不重发数据。SOCKS4 和 SOCKS4a 无法编码 IPv6 字面地址。独立配对的 WireGuard 隧道可使用单个 IPv4 或 IPv6 入口，仍只承载 IPv4 目标。自动模式遇到 IPv6 字面地址会避开这些不兼容的协议，手动指定的协议保持不变。

## 首次部署

以下命令安装统一服务。仅需 HTTPS 时，预检、校验和安装都要省略 `--unified --workers 2`。任一步失败都应暂停。已有网关请先阅读[迁移步骤](#迁移已有网关)，不要提前停止当前服务。

Linux VPS 需提供 systemd、procfs、`/usr/bin/systemctl` 和 `/usr/bin/install`，查询日志还需 `/usr/bin/journalctl`。服务和管理 CLI 集成在同一个 Rust 二进制中。管理 VPS 无需 Python 或 Mac，命令不会修改 SSH 和防火墙设置。

### 1. 准备 VPS

选择可信的、与 VPS 架构匹配的 Linux 构建。自行编译时，在同架构 Linux 的仓库根目录运行 `(cd Server && cargo build --release --locked)`，使用 `Server/target/release/fastway-server`。先从云控制台核对 SSH 主机指纹。示例使用 SSH 别名 `gateway` 和文档地址 `192.0.2.10`，请替换成自己的主机和公网 IPv4 地址。

从管理电脑将二进制上传到新的私有目录，对比可信构建的 SHA-256 后再执行。多进程模式需要允许指定来源访问 443 和 8443 的 TCP 和 UDP。仅部署 HTTPS 时，后续所有步骤都省略 `--unified --workers 2`，只放行 TCP 443。

```sh
ssh gateway 'mkdir -m 700 fastway-setup'
scp ./fastway-server gateway:fastway-setup/fastway-server
ssh gateway 'cd fastway-setup && chmod 700 fastway-server && sha256sum fastway-server'
```

在 VPS 上检查已有安装和端口占用。预检会短暂绑定新端口，不会监听请求。已有服务请参照[迁移说明](#迁移已有网关)。

```sh
cd ~/fastway-setup
sudo ./fastway-server preflight --unified --workers 2 --json
```

### 2. 创建客户端证书请求

在实际运行 Fastway 客户端的设备上，新建身份目录并生成私钥和公开签名请求。`client.key` 始终保留在这台设备上。若管理电脑和客户端分开，只通过可信渠道交换公开的证书请求和证书。

```sh
umask 077
ip=192.0.2.10
dir="$HOME/.fastway/identities/$ip-443"
mkdir -p "$HOME/.fastway/identities"
./fastway-server identity request --out "$dir"
scp "$dir/client.csr" gateway:fastway-setup/client.csr
```

此处使用对应客户端系统的构建。若设备上没有可执行的 `fastway-server`，可以用下面的 OpenSSL 3 命令替换 `identity request` 这一行。

```sh
mkdir -m 700 "$dir" &&
  openssl req -new -newkey ec -pkeyopt ec_paramgen_curve:P-256 -noenc -sha256 \
    -subj /CN=fastway-client -keyout "$dir/client.key" -out "$dir/client.csr"
```

### 3. 在 VPS 上签发证书并安装

确认请求来自预期设备。使用上传文件的普通账号签发身份并检查待安装的凭据。服务端私钥留在 VPS 上。CLI 为两端使用不同的临时签发密钥，签发后不保存这些密钥。

```sh
cd ~/fastway-setup
./fastway-server identity issue --ip 192.0.2.10 --client-csr client.csr --out pair
./fastway-server config validate --credentials-dir pair/server --unified --workers 2
sudo ./fastway-server install --credentials-dir pair/server --unified --workers 2 --json
sudo /usr/local/bin/fastway-server doctor --json
/usr/local/bin/fastway-server profile 192.0.2.10 --installed > pair/client/fastway.yaml
```

任何一步失败都先停下检查。安装命令将自身复制到 `/usr/local/bin/fastway-server`，将凭据存入 `/etc/fastway-server`，启动 `/etc/systemd/system/fastway-server.service` 并设置为开机启动。服务以动态用户运行。安装命令拒绝覆盖已有单元、凭据目录或其他二进制。验证通过后，妥善保管或清理 `pair/server` 中暂存的服务端私钥，保留已安装的凭据。

### 4. 取回客户端公开文件

在客户端设备上沿用第二步的 `dir`，确保私钥仅限本人读取，身份目录权限为 0700。若主端口不是 443，各步骤请统一使用对应的 `IP-PORT` 目录。

```sh
scp gateway:fastway-setup/pair/client/client.crt gateway:fastway-setup/pair/client/server-ca.crt gateway:fastway-setup/pair/client/fastway.yaml "$dir/"
```

## 连接和验证

**分别验证不同路径。** 选一个不在公司目标列表内、也不命中直连规则的测试目标。核对实际网关和响应。私人网关正常时，公司目标仍可能被阻止。请勿把真实公司域名放进公网连通性测试。

1. 保留原配置及其关联文件。在 Fastway 中断开旧连接，点「导入配置」。按 ⇧⌘G 打开路径栏，输入 `~/.fastway/identities/`，进入对应的 `IP-443` 目录，选 `fastway.yaml`。
2. 选择 TUN 或系统代理。连接后应显示服务节点 `Private`。如果应用报告配置不可用，确认正在使用带 `fastway-mtls` 支持的新版内核。
3. 如需从客户端验证外网连接，可在项目根目录运行下面任一 Python 命令。测试通过 HTTPS 向 Cloudflare 核对出口，再请求 Google 或 Cloudflare 的 204 连接检查地址。若云主机通过 NAT 访问公网，使用云主机实际的出口地址作比较。双栈出口可在验证命令中加上 `--alternate-ip 2001:db8::10`，将示例地址换成第二个实际出口 IP。

```sh
python3 -B scripts/verify-private.py "$ip" --tun
# 或使用「连接」页显示的本地代理端口
python3 -B scripts/verify-private.py "$ip" --port 7890
```

## 排查取消下载后仍在的连接

先检查单条连接，再决定是否重启网关。使用 Android VPN 或 macOS TUN 时，应用重置连接可以释放正在等待上游的转发任务。正常结束发送后，客户端仍可接收响应。半关闭后连续 60 秒没有数据，客户端才会按空闲规则释放该连接。

1. 核对实际接收请求的节点。不要把内网目标发给公网测试服务。
2. 通过同一网关发起另一条请求。单条流结束后，共用的 H2 连接仍可能保留。
3. 用[本地数据包测试](../docs/benchmarks.zh-CN.md#tun-数据包转发)复现。客户端的空闲计时不改变网关授权或监听配置。

## 组合多台网关

1. 分别验证每台网关生成的配置。保留主 IP、主端口及对应的本地身份目录。
2. 把[多网关示例](../examples/multiple-gateways.example.yaml)复制到仓库外。替换网关地址和订阅链接，为每条路径设置唯一名称。
3. 要增加 H3，先验证辅助 UDP 监听器。节点的 `port` 保持为主端口，另用 `x-fastway-transport-port` 指定 H3 端口。主端口用于识别配对身份。
4. 连接前核对规则。显式指定 VPS-B 的规则会跳过自动选择。进入公共组的目标可能被订阅节点看到。最后的规则将剩余目标交给私人组。

参阅[组限制与故障恢复](../docs/guide.zh-CN.md#按规则分开私人网关和订阅节点)。单网关协议对比、限时备用和私人 Hysteria 2 分别使用独立配置。

## 用一个服务运行多个工作进程

请使用当前代码构建的 Linux 发布版，并满足[首次部署](#首次部署)的要求。一个 `fastway-server.service` 启动一个主进程和三组工作进程，共用同一份二进制文件和配对身份。各组覆盖的 [21 种传输](#增设多协议服务)见下文。

| 分组 | 默认监听 | 使用 `--workers 2` |
| --- | --- | --- |
| HTTPS | TCP 443 | 2 个进程处理 HTTP/2 和 HTTP/1.1 |
| Hysteria 2 | UDP 443 | 2 个进程处理私有 Hysteria 2 |
| 多协议 | TCP 和 UDP 8443 | 2 个进程，每个都同时处理 TCP 和 UDP |

这个例子共运行 7 个进程。省略 `--workers` 时每组默认 1 个工作进程。省略所有合并部署选项时保留原来的单进程 TCP 部署。WireGuard、专用隐私模式和可选的 BBR 监听器仍需另行配置。

### 预览服务

可以在 VPS 上使用 Linux 版本，也可以在本地使用为当前系统编译的版本。下面的预览命令不会联网或写入文件。

```sh
./fastway-server plan --unified --workers 2 --json
./fastway-server unit --unified --workers 2
./fastway-server profile 192.0.2.10 --unified --workers 2
```

[首次部署](#首次部署)时沿用预览参数。要替换 8443，加上 `--multi-port 18443`。生成的 H2 配置通过 `x-fastway-multi-port` 记录辅助端口，仍用主端口查找配对身份。三组共用可选的 [UDP 目标端口允许列表](#转发应用-udp)。关闭应用 UDP 转发时仍可使用 QUIC。

### 管理服务

在 VPS 上运行 `fastway-server --help`。使用 Windows PowerShell、Linux 或 macOS 时，可通过 SSH 调用同一个 CLI。把 `gateway` 换成已核对主机指纹的 SSH 别名。仅在管理员账号已有免交互授权时使用 `sudo -n`，否则登录 VPS 后交互式执行 `sudo`。CLI 调用本机 systemd，无需开放管理端口。

```sh
ssh gateway 'fastway-server status --json'
ssh gateway 'sudo -n /usr/local/bin/fastway-server doctor --json'
```

PowerShell 可用 `(ssh gateway 'fastway-server status --json' | ConvertFrom-Json).running_workers` 直接读取字段。自动化管理时还需检查 SSH 退出码，连接失败时可能收不到 JSON。

| 接在 `fastway-server` 后的命令 | 用途 |
| --- | --- |
| `status`、`workers list` | 查询服务、开机启动状态和各组进程 PID。对照 `running_workers` 和 `workers_per_group` 检查数量。服务停止或未安装时，状态查询仍可成功。 |
| `protocols list`、`protocols list --installed` | 列出全部配对协议，或只列出已安装单元配置的协议。 |
| `config show`、`config validate` | 查看已安装的配置，或用 sudo 检查服务单元和凭据。 |
| `verify`、`doctor` | 用 sudo 核对运行中的程序和参数、工作进程、监听套接字的归属和运行目录中的证书副本。`doctor` 还会检查已安装的凭据并逐项报告失败原因。配对流量需要另行验证。 |
| `logs -n 50`、`logs --follow` | 读取最多 1,000 条近期日志或持续跟踪新日志。日志权限受限时使用 sudo。 |
| `start`、`stop`、`restart` | 启动、停止或重启服务。停止和重启会断开所有分组的连接。 |
| `enable`、`disable` | 设置是否开机启动，当前运行状态保持不变。 |
| `workers scale 4` | 把运行中的多进程服务调到每组 4 个进程。 |
| `config set --multi-port 18443`、`config set --https-only` | 修改指定的设置，或恢复到单个 HTTPS 监听器。调整监听端口时同步检查防火墙和客户端配置。 |

变更操作使用 sudo。修改配置会重启正在运行的各组进程，断开已有连接。已停止的服务保持停止，重复应用相同配置不会改变 PID。重启或监听检查失败时，CLI 会尝试恢复原单元和运行状态。操作中断或回滚失败后，先检查 `status`、`logs` 和单元内容。CLI 拒绝改写自定义单元或带有额外覆盖配置的单元。

所有管理命令都支持 `--json`。退出码 0 表示成功，1 表示操作失败，2 表示参数错误。标准输出是包含 `ok` 的 JSON 对象，失败时还包含 `error` 字符串。`logs --follow --json` 每行输出一个对象。Agent 可使用仓库内的 [Fastway VPS 英文技能](../.agents/skills/fastway-vps/SKILL.md)。

每个工作进程使用各自的监听套接字，Linux 在共享端口的进程间分配新连接。一条复用连接始终由同一进程处理。主进程会保留套接字并替换意外退出的工作进程。退出进程上的连接会中断，Fastway 不会重放请求。一分钟内替换次数超过 8 次或工作进程启动失败时，主进程退出。systemd 单元限制自动重启次数。

各组的握手名额分给组内的工作进程，繁忙的进程可能先用完自己的份额。会话和应用 UDP 限额按进程执行。整个单元最多使用 576 MiB 内存和 192 个任务。增加进程数前请检查资源占用。主进程在当前 Linux 网络命名空间内为这个服务保留两个端口号。

### 迁移已有网关

保留客户端配对身份和 `/etc/fastway-server`。先备份旧程序、单元文件、覆盖配置、开机启动设置和客户端配置。若各组需要不同的应用 UDP 策略，请继续分开部署。

1. 将 `fastway-server unit` 的输出与现有单元对比，迁移前逐项检查本地覆盖配置。在维护时段换上匹配的 Linux 程序。正在运行的旧进程需要重启才能加载新程序。
2. 停止并禁用占用新端口的独立 `fastway-multi` 和 `fastway-hysteria2` 服务，保留原文件以便回退。
3. 对于标准 HTTPS 单元，运行 `sudo fastway-server restart` 加载新程序，再运行 `sudo fastway-server config set --unified --workers 2`。用 `sudo fastway-server doctor --json` 检查服务，再从每组各选一种传输实际测试。
4. 沿用已有路由规则，使 `x-fastway-multi-port` 和各端口覆盖项与新监听端口一致。如需回退，停止合并后的服务，恢复原文件，执行 `sudo systemctl daemon-reload`，再恢复原本的开机启动设置和运行状态。

## 复用连接和选择直连域名

新生成的配置使用 `network: h2`，国内直连默认关闭。现有配置保持原样。要复用网关连接，请在私人节点上添加 `network: h2`。示例还用 `x-fastway-domestic-direct: true` 开启了可选的国内直连。请编辑原有私人配置，保留实际服务器 IP、预连接选项、已有规则和备用截止时间。下面的示例使用文档专用地址。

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
- **网关 DNS**。服务器按域名和端口缓存最多 256 条成功结果，每条最多 16 个通过检查的 IP 地址，保留 5 秒。每次连接都会重新排除本机和受限地址。地址变化可能需要 5 秒才生效。
- **连续失败后的等待**。同一网关在认证前连续两次发生网络故障后，下一次新握手先等待 250 毫秒。若继续失败，等待时间逐次翻倍，最长 2 秒。认证成功或切换网络后重置。可用的现有连接继续复用。等待计入主线建连时限，等待本身不会触发备用，也不会启动后台重试。
- **连接统计**。在**连接**页将指针移到**主线新建连接**的数字上，可[查看最近的连接结果](../docs/guide.zh-CN.md#读懂私人连接统计)。TCP 配置显示 TCP、TLS 和 CONNECT 失败次数。私人 Hysteria 2 配置分别统计 QUIC 会话建立和目标连接失败次数。复用会话后，网关 IP、连接时间和流量大小仍然可见。

### 直连域名变更

如果已经启用 `x-fastway-domestic-direct`，从 0.2.11 升级后，以下 15 个域名及其子域名也会匹配直连规则。要让某个主机继续走私人节点，可在最后一条 `MATCH` 之前加入显式规则，例如 `DOMAIN,bbs.hupu.com,Private`。将 `Private` 换成实际节点名。

`c-ctrip.com`、`cctv.com`、`doubanio.com`、`dpfile.com`、`fliggy.com`、`goofish.com`、`hupu.com`、`iqiyipic.com`、`meituan.net`、`pddpic.com`、`qunarzz.com`、`suning.com`、`xiachufang.com`、`xinhuanet.com`、`ykimg.com`。

## 转发应用 UDP

以下说明适用于 21 个 TLS 传输选项。[独立配对的 WireGuard](wireguard-mac/README.md) 使用自己的密钥和转发设置。

客户端和网关都需升级到 0.3.3 或更新版，两端默认关闭。按应用实际需求放行目标端口。本机能访问 Fastway 混合代理的进程都能使用这些端口。

1. **新网关**请在预检、验证和安装命令中加上 `--udp-ports 443,3478-3481`。根据已安装单元生成的客户端配置会带上 `udp: true`。所有工作进程组共用同一份允许列表。
2. **已有托管单元**请在维护时段运行 `sudo fastway-server config set --udp-ports 443,3478-3481`，再运行 `sudo fastway-server doctor`。变更会重启正在运行的服务。使用 `--no-udp` 可关闭转发。若单独部署了其他服务，请分别在对应单元的 `ExecStart` 中设置端口，保留原有模式和路径。此选项指定出站 UDP 目标端口，无需新增监听端口。
3. 在已有本地配置的配对节点上加 `udp: true`，保留真实的服务器 IP、端口和传输模式。下方 IP 仅作示例。重连后使用 TUN 或支持 UDP ASSOCIATE 的 SOCKS5 客户端。确认选中的节点、UDP 流量计数和已知目标的实际回包。TCP 探测成功或界面出现 UDP 标记都不足以确认已转发。

```yaml
proxies:
  - {name: Private, type: fastway-mtls, server: 192.0.2.10, port: 443, network: h2, udp: true}
```

用逗号分隔单个端口和包含两端的范围，不加空格或前导零。可选端口为单独的 80、443，以及 1024 至 65535。最多 64 项，合计最多 4,096 个端口，重叠范围重复计数。网关解析域名后会核查返回的 IPv4 和 IPv6 地址和本机接口，为每条流建立一个只连接到获准目标的 UDP 套接字。私人 SOCKS4 要求目标为公网 IPv4 地址。

21 种配对传输都可在认证流内传送应用数据报。网关先发送版本标识，客户端确认后才发送实际目标，网关放行后才发送应用数据。缺少开关、对端版本过旧、认证失败或目标被拒绝时，当前流结束。UDP 不启用备用订阅、不自动直连、不抢跑、不重放。私人 Hysteria 2 仍只协商 QUIC 流。可靠传输遇到丢包时，后续报文可能被延迟。网关单帧最多承载 65,507 字节，应用和 TUN 的包长限制依旧生效。

H2、Hysteria 2、Hysteria、TUIC v4/v5 和 HTTP/3 分别为应用 TCP 和 UDP 复用独立的连接。首个 UDP 目标会额外建立双向认证连接，后续目标可以复用它。每种流量在每个 H2 连接池中最多保留两条连接，每条最多 96 个并发流。每种 QUIC 传输为两类流量各缓存一个会话，每个会话最多 64 个并发流。两类流量共用设备身份和握手退避策略，仍会争用实际线路带宽。

每个网关进程最多接纳 128 条 UDP 流，闲置 60 秒即关闭。向目标发送的数据共享 64 MiB/s 的额度，允许突发 8 MiB，每包至少按 1 KiB 计。证书过期规则照常生效。要停止转发，在本地移除 `udp: true` 后重连。要取消所有客户端的访问，还需移除服务器参数，重启相应服务。TCP 目标仍限 80 和 443。

## 增设多协议服务

Fastway 可在同一台网关上[切换和比较 21 个选项](../docs/guide.zh-CN.md#对比私人协议)。已有 TCP 服务继续处理默认 H2 和 HTTP/1.1 CONNECT。下表端口为默认值，未安装对应服务的选项会失败。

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

在 Mac 上将以下配置保存在仓库外的 `~/.config/fastway/trial.yaml`。将示例 IP 地址和端口改为现有设备身份对应的值。只留一个私人节点，省略订阅源、备用策略、密码和证书选项。示例使用手动选择组，不安排定时测速。省略策略组时，内核会自动创建同类型的组。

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

保持内核运行。在另一个终端里，把 `ip` 设为预期的公网出口 IP 地址，把 `trial_port` 设为刚打印的 `proxyPort`。以下可选检查通过 HTTP CONNECT 和 SOCKS5 向 `www.cloudflare.com` 以及 `www.gstatic.com` 或 `cp.cloudflare.com` 发送 HTTPS 请求，不会更改系统代理设置。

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

## QUIC BBR

使用配套的 Linux 构建和现有证书。先检查两个新 UDP 端口与安装路径空闲，按需限制来源。下列命令在仓库根目录运行，假定 Linux 二进制位于当前目录。原服务保持运行。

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

## 停用、换证和恢复

在服务器执行 `sudo fastway-server stop` 会断开所有托管分组的连接。执行 `sudo fastway-server disable` 可关闭开机启动。若装过 UDP 服务，停用旧身份前还要执行 `systemctl disable --now fastway-hysteria2.service`。装有多协议服务时一并执行 `systemctl disable --now fastway-multi.service`。每个进程各自持有已加载的凭据。需要恢复旧网络时，先断开 Fastway，再导入原配置。使用备份恢复时，`profile.yaml` 与 `profile.json` 必须来自同一份备份，完全退出应用后才可还原。

设备证书有效期为 365 天。在服务器上运行 `sudo fastway-server doctor --json` 或 `sudo fastway-server config validate --json`，可从 `valid_for.server_seconds` 和 `valid_for.client_ca_seconds` 读取服务端证书和客户端 CA 的剩余有效秒数。客户端证书请在设备上单独检查，第二条命令在到期前 30 天内返回非零退出码。

```sh
cert="$HOME/.fastway/identities/$ip-443/client.crt"
openssl x509 -in "$cert" -noout -enddate
openssl x509 -in "$cert" -noout -checkend 2592000
```

换证或私钥丢失时要重新签发两端的身份。先停用服务器，把本机对应的 `IP-443` 目录和服务器的 `/etc/fastway-server` 移到各自受限的备份目录。将该服务的 `/usr/local/bin/fastway-server` 和 `/etc/systemd/system/fastway-server.service` 一并移出原位置，执行 `systemctl daemon-reload`，按首次部署步骤重装、导入并验证。如果发生密钥泄露，不要恢复旧身份。云主机公网 IP 变化时也需要重新签发。
