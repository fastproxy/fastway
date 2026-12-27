# Fastway 私人代理

[返回首页](../README.zh-CN.md) · [English](private-proxy.en.md) · [使用指南](../docs/guide.zh-CN.md)

这套配置适合一台 Mac 和一台有公网 IPv4 的 Linux 服务器。Fastway 用 TLS 1.3 双向证书验证连接，再用 HTTP CONNECT 请求目标。两个方向使用独立的签发证书，客户端核对服务器证书中的 IP。服务端只接受指定签发方的客户端证书。

## 使用范围

- 自动生成的配置只有一个节点，没有订阅和直连备用。选用规则模式时，连接失败会报错。手动切到直连、退出 Fastway 或关闭 TUN 后，系统可以直接联网。系统代理模式只覆盖遵守代理设置的应用。
- 配置中的 `x-fastway-preconnect: true` 会在收到实际回包后为 `chatgpt.com`、`api.openai.com`、`openai.com` 的 443 端口各保留至多一个备用连接。预连接使用经过双向认证的通道，不会提前发送网页请求，闲置 6 秒后关闭。设为 `false` 可关闭。
- 只转发公网 IPv4 的 TCP 80 和 443。域名传给服务器解析，私网、本地地址、元数据地址及其他保留地址会被拒绝。纯 IPv6 目标、SSH、通用 UDP 和 QUIC 不受支持。应用需要能回退到 TCP。
- 服务器能看到目标域名、地址和流量特征。请使用 HTTPS 保护到网站的内容。Fastway 服务本身不记录访问目标，系统日志、DNS 服务商和云平台各有自己的记录策略。
- 私钥以权限受限的文件保存。同一 Mac 账户下的其他进程和管理员可能读取它。本机其他进程也能使用正在运行的本地代理。YAML 不含私钥，单独复制 YAML 不能在新设备上连接。请勿把密钥目录交给订阅源或上传到代码库。

## 复用连接和选择直连域名

自动生成的配置默认使用 HTTP/1.1，国内直连默认关闭。可以单独开启任一选项。请编辑原有私人配置，保留实际服务器 IP、预连接选项、已有规则和备用截止时间。下面的示例使用文档专用地址。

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

- **连接复用**。同一端口通过 TLS 协商 HTTP/2，旧端可以继续使用 HTTP/1.1。首个请求建立一条连接，已有 8 条活跃数据流时，新请求可以再开一条。每条连接最多承载 96 条并发数据流。更换网络后，新请求不再使用旧连接池。客户端空闲连接在 1 分钟后关闭，连续 5 分钟无数据传输的隧道也会关闭。共用同一条 TCP 连接的请求可能一起受到丢包影响。删除节点上的 `network: h2` 即可恢复 HTTP/1.1。CONNECT 失败时不会重放请求。
- **国内直连**。规则模式下先匹配已有规则。Fastway 在末尾的 MATCH 前插入[域名清单](../Core/src/config.rs)，覆盖 `.cn`、百度、京东和哔哩哔哩等。配置需要只有一个静态私人节点、没有订阅提供方，最后一条 MATCH 指向该节点或仅包含它的组。未列出的域名、第三方资源和裸 IP 仍按原规则处理。直连使用本地 DNS，本地网络可见目标，网站看到你的本地出口 IP。删除顶层字段 `x-fastway-domestic-direct` 或设为 `false` 即可关闭。直连失败不会转到旧订阅。
- **网关 DNS**。服务器按域名和端口缓存最多 256 条成功结果，每条最多 16 个通过检查的 IPv4 地址，保留 5 秒。每次连接都会重新排除本机和受限地址。地址变化可能需要 5 秒才生效。
- **连接质量**。内存中只保留最近 64 次私人连接的结果，不记录目标域名。中位耗时统计主线成功新建连接到 CONNECT 完成的时间。预连接命中和备用接替单独计数，直连和测速不计入。复用连接后，服务器 IP、时间和流量大小仍然可见，仅凭这些统计无法判断是否遭遇封锁。

## 临时使用旧订阅作备用

从 Fastway 0.2.10 起，单个私人节点可选用已缓存的订阅作为临时备用。默认部署仍然只使用私人节点。备份线路能在主节点暂时不可达时维持部分访问，无法保证某个 IP、端口或协议长期可用。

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
- 每个新的网页连接都优先使用私人节点。主节点 TCP 连接不可达、认证前网络重置或 3 秒内未完成握手时，依次尝试已选备用节点，每个节点的建连上限为 1.25 秒。主节点证书验证失败、主节点已认证后的 CONNECT 错误或网站返回错误时，不会切到旧订阅。备用 A 未能建立连接时可继续尝试备用 B。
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

在服务器执行 `systemctl disable --now fastway-server` 可立即断开现有会话并停止开机启动。需要恢复旧网络时，先断开 Fastway，再导入原配置。使用备份恢复时，`profile.yaml` 与 `profile.json` 必须来自同一份备份，完全退出应用后才可还原。

证书有效期为 365 天。可用以下命令检查到期时间，第二条在到期前 30 天内返回非零退出码。

```sh
cert="$HOME/.fastway/identities/$ip-443/client.crt"
openssl x509 -in "$cert" -noout -enddate
openssl x509 -in "$cert" -noout -checkend 2592000
```

换证或私钥丢失时要重新签发两端的身份。先停用服务器，把本机对应的 `IP-443` 目录和服务器的 `/etc/fastway-server` 移到各自受限的备份目录。将该服务的 `/usr/local/bin/fastway-server` 和 `/etc/systemd/system/fastway-server.service` 一并移出原位置，执行 `systemctl daemon-reload`，按首次部署步骤重装、导入并验证。如果发生密钥泄露，不要恢复旧身份。云主机公网 IP 变化时也需要重新签发。
