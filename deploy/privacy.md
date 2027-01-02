# 配对 Fastway 隐私网关

[English](privacy.en.md) · [客户端指南](../docs/guide.zh-CN.md) · [测量方法](../docs/benchmarks.zh-CN.md#固定隐私模式)

本页描述使用独立监听器的固定模式。为同一台普通网关配置两个 IP 时，请使用[双栈配置](private-proxy.md#双栈配置)。Android 请按[手机配对流程](private-proxy.md#配对-android-手机)操作，增加入口地址不会开放手机私人模式的应用 UDP。

为一台设备选择一种模式。客户端和服务端从同一提交构建。每套监听器分别生成密钥和签发材料。如果要在自适应组中组合多台网关，请使用[已配对的 H2 路径](private-proxy.md#组合多台网关)。

**开放端口前**，先区分公网监听器和 WireGuard 后端。后端 UDP 51821 必须保持对公网关闭。私人路径失败时不会自动转到订阅或直连。显式直连规则仍然有效，请先核对。

## 签发前确认客户端

本页专用配置适用于桌面内核。Android APK 请使用[手机配对流程](private-proxy.md#配对-android-手机)，导入该设备的证书和服务器 CA。手机不能沿用桌面端 WireGuard 身份，也不能通过订阅导入本页专用配置。

## 连接由谁处理？

Fastway 专用监听器使用自己的设备身份。单位管理的 AnyConnect 网关请参阅[公司 VPN](../docs/guide.zh-CN.md#公司-vpn)。公司的 CA 和客户端身份文件留在本机。不要复制到这台服务器，也不要把专用监听器用作公司目标的备用出口。

| 本地设置 | 示例公网入口 | 应用流量 |
| --- | --- | --- |
| `fwp-wg` | TCP 和 UDP 16443 | TLS 1.3 双向认证和 UDP 回程确认后，使用独立的原生 WireGuard 密钥。Linux 后端解密后检查目标地址和端口。 |
| `fwp-h3` | UDP 16444 | TLS 1.3 双向认证的 HTTP/3。TCP 用 CONNECT 访问 80 和 443，UDP 用 [CONNECT-UDP](https://www.rfc-editor.org/rfc/rfc9298.html) 和 [HTTP 数据报](https://www.rfc-editor.org/rfc/rfc9297.html)。 |

旧配置里的 `privacy-wg` 和 `privacy-h3` 仍可读取，服务端也接受旧参数。新配置和服务使用 `fwp-wg` 和 `fwp-h3`。改名保留设备密钥、证书路径及线上报文格式。

高性能模式是首选验证路径。Fastway 参考 [LWO](https://mullvad.net/en/blog/introducing-lightweight-wireguard-obfuscation) 的低额外流量思路，使用自己的双端包头格式，无法和 Mullvad LWO 直接互通。它只等长处理包头，认证、加密和重放保护仍由 WireGuard 完成。系统没有持续发送掩护流量。握手、确认和正常的协议维护会产生额外流量。旁观者仍能看到网关 IP、包长、时序和流量规模，可能据此识别连接。该格式尚未经过独立安全审计。

高性能模式在专用端口上通过加密控制消息确认版本。客户端不在公开的 [TLS ClientHello](https://www.rfc-editor.org/rfc/rfc7301.html#section-3.1) 里声明 Fastway 协议名。双方验证证书和版本后才会验证 UDP 回程，确认成功后才放行 WireGuard。HTTP/3 使用标准 `h3` 协商。两种模式都不会冒用第三方服务身份。

## 1. 准备自己的服务器

以下命令适用于使用 systemd 的 Debian 服务器。用同一源码构建 `Server` 的 Linux 发布版，将其安装到 `/usr/local/bin/fastway-server`，仅允许管理员写入。已有服务器请先备份，避免覆盖正在使用的程序和证书。不要把旧 H2 服务的端口、证书或密钥用于新模式。

WireGuard 后端需要 `wireguard-tools`、`iproute2`、`iptables`、`ip6tables`，以及名为 `eth0` 的 IPv4 出口。需要已启用 IPv4 转发的专用网关。安装器不更改全局转发设置。若已有 `fwpi.service`，它必须正在运行且已启用。请预留 `10.207.72.0/30`，并在上游防火墙始终关闭 UDP 51821。已有 `fwmac.service` 时，安装器会拒绝覆盖。不要使用旧教程中开放 51821 的步骤。

在服务器项目根目录用新的 root shell 执行以下命令。HTTP/3 模式改用 `MODE=h3`。保留这个 shell，后续服务器命令要用到同一组变量。

```sh
set -eu
umask 077
MODE=wg
USER_NAME=fastway-private-$MODE
DIR=/etc/$USER_NAME
useradd --system --user-group --no-create-home --shell /usr/sbin/nologin "$USER_NAME"
mkdir -m 750 "$DIR"
chgrp "$USER_NAME" "$DIR"
openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 -out "$DIR/server.key"
openssl req -new -key "$DIR/server.key" -subj /CN=fastway-server -out "$DIR/server.csr"
chown "$USER_NAME:$USER_NAME" "$DIR/server.key"
chmod 400 "$DIR/server.key"
```

通过已验证的管理通道把 `$DIR/server.csr` 复制到 Mac。`server.key` 仅保存在服务器。

## 2. 在 Mac 上签发设备和服务器证书

在 Mac 项目根目录打开独立 shell。将 `GATEWAY_IPV4` 设置为网关实际公网 IPv4，将 `SERVER_CSR` 设置为已核验的请求文件路径。HTTP/3 模式使用 `MODE=h3` 和 `PORT=16444`。下例使用 Homebrew 的 OpenSSL 3。

```sh
set -eu
umask 077
MODE=wg
PORT=16443
: "$GATEWAY_IPV4" "$SERVER_CSR"
PAIR="$(mktemp -d)/pair"
export OPENSSL="$(brew --prefix openssl@3)/bin/openssl"
scripts/issue-identity.sh --privacy "$GATEWAY_IPV4" "$SERVER_CSR" "$PAIR"
ID="$HOME/.fastway/identities/$GATEWAY_IPV4-$PORT"
mkdir -p "$HOME/.fastway/identities"
mkdir -m 700 "$ID"
install -m 600 "$PAIR/client/"* "$ID/"
if [ "$MODE" = wg ]; then
    swift scripts/wireguard-identity.swift generate "$ID"
fi
printf '%s\n' "$PAIR/server"
```

脚本使用分开的私有 CA 签发有效期 365 天的证书。客户端验证服务器 IP，服务器验证客户端证书链和已配对的叶证书。`wg` 模式先打印 Mac 的 WireGuard 公钥。最后一行是网关材料目录。只把该目录里的三个公开证书通过管理通道发往服务器。`client.key` 和 `wireguard.key` 留在 Mac。妥善保管签发目录中的客户端副本。

回到服务器，将 `PAIRED_SERVER_DIR` 设为收到的证书目录。按实际应用缩小 UDP 放行范围。每项可为 80、443、1024 到 65535 之间的端口或高端口连续区间，最多 64 项，合计不超过 4096 个端口。

```sh
: "$PAIRED_SERVER_DIR"
install -m 440 -g "$USER_NAME" "$PAIRED_SERVER_DIR/"*.crt "$DIR/"
install -m 644 deploy/fastway-private@.service /etc/systemd/system/
UDP_PORTS=443,3478-3481
```

## 3. 配置选中的传输

### 高性能隐私模式

网关必须看到 TCP 控制连接和 UDP 注册来自同一个公网 IPv4。注册成功后，这次会话绑定到确认过的 UDP 地址和端口。若多条上行线路使用不同的出口地址，注册会失败。切换网络或 NAT 映射改变后，可能需要重新连接。两种情况下都不会改用未保护的后端。

两端约定同一个 `DNS_IPV4`，它是受信任的解析器公网 IPv4，须与网关不同。Fastway 不会替你选解析服务商。先选择一种方式，两端要配套。

| 方式 | 网关参数 `RESOLVER` | Mac 配对命令 | 可见范围 |
| --- | --- | --- | --- |
| 严格 DNS over TLS | `"dot:$DNS_IPV4"` | `pin-dot` | 解析器可读查询。网关能看到解析器地址、TLS 名称和业务目的 IP。 |
| 兼容旧配置 | `"$DNS_IPV4"` | `pin-privacy` | 隧道内用 53 端口，截断后改用 TCP。网关和出口链路可能看到查询。 |

**在网关上**，将 `MAC_PUBLIC` 设为上一步的 Mac 公钥。以下例子使用严格模式。使用旧方式时，把赋值改为 `RESOLVER="$DNS_IPV4"`。安装器先限制后端端口，再启动内核 WireGuard。IPv4 仅允许专用服务账户通过回环访问后端，IPv6 禁止访问该端口。请保留这些防火墙规则。

```sh
: "$MAC_PUBLIC" "$DNS_IPV4"
RESOLVER="dot:$DNS_IPV4"
bash deploy/wireguard-mac/install.sh --privacy-only "$MAC_PUBLIC" "$RESOLVER" "$UDP_PORTS"
install -d -m 755 /etc/systemd/system/fastway-private@wg.service.d
install -m 644 deploy/wireguard-mac/backend.conf /etc/systemd/system/fastway-private@wg.service.d/
printf '%s\n' 'LISTEN=0.0.0.0:16443' 'OPTIONS=51821' > "$DIR/listener.conf"
```

核对安装器输出和 `wg show fwmac public-key` 一致。通过已验证的管理通道核验公钥。严格模式阻断客户端的 TCP 和 UDP 53，只允许到指定解析器的 TCP 853。兼容模式仅向指定解析器放行 53。其他公网 TCP 和明确列出的公网 UDP 仍受地址检查。

**在 Mac 上**，将核验后的公钥设为 `SERVER_PUBLIC`。严格模式还需设置 `DNS_TLS_NAME`，填写该解析器证书中的 DNS 名称。下面使用内置公有根。使用专用私有 CA 时，先核验其证书，把唯一一张 PEM 格式的 CA 证书以 600 权限放入 `$ID/dns-ca.crt`，再将最后一个参数改成 `private`。只复制公开证书。

```sh
swift scripts/wireguard-identity.swift pin-dot "$ID" "$SERVER_PUBLIC" "$DNS_IPV4" "$DNS_TLS_NAME" public
```

兼容模式只执行 `swift scripts/wireguard-identity.swift pin-privacy "$ID" "$SERVER_PUBLIC" "$DNS_IPV4"`。工具拒绝覆盖已有配对文件。DNS 选项只从本机的配对目录读取，不能从订阅指定。

严格模式通过隧道连接指定 IP，验证 TLS 1.3 证书和名称，不向解析器提供设备证书。解析器不可达、证书无效或答复不匹配时，本次请求失败，不改用 53 端口或系统解析器。短时复用仅限当前隧道，最多保留一条空闲连接，5 秒后关闭。解析器仍可将同一连接内的查询关联起来。应用也可能通过独立的 DNS 或 TLS 请求暴露域名。

### HTTP/3 隐私模式

在服务器上配置独立的 UDP 入口。应用 UDP 直接使用 MASQUE。网关可见 CONNECT 目标，按网关的系统配置解析域名。上节的 `pin-dot` 仅适用于 `fwp-wg`。为保护 HTTP/3 网关的 DNS 出口，管理员可配置严格加密的系统解析器，并单独验证上游故障时没有明文回退。

```sh
printf '%s\n' 'LISTEN=0.0.0.0:16444' "OPTIONS=--udp-ports $UDP_PORTS" > "$DIR/listener.conf"
```

省略 `--udp-ports` 时网关拒绝应用 UDP。网关解析域名后检查所有候选地址，拒绝含受限地址的结果。对端缺少原生数据报支持时，UDP 关联失败。超出路径容量的报文可能丢失。没有可靠流回退，也没有 WireGuard over MASQUE。

若新建 CONNECT-UDP 关联在收到答复前超时或被取消，客户端停止把这条 HTTP/3 连接分配给新请求。其他已建立的关联可以继续使用它。新请求会重新认证，客户端不会重发失败请求。网关重启后，通话应用可能需要重新建立关联。

**可选的网关 DNS 保护。** 专用 Debian 网关使用 `systemd-resolved` 时，可在管理员控制的解析策略中指定 `DNS=解析器IPv4#证书名称`、`DNSOverTLS=yes` 和 `Domains=~.`，并清空 `FallbackDNS=`。确认所有上游和各接口没有额外的明文 DNS，系统名称查询确实经过本机存根，保留已有 DNSSEC 验证。这个设置会影响使用该系统解析器的其他进程。Fastway 不会自动修改它。[Debian 解析器说明](https://manpages.debian.org/trixie/systemd-resolved/resolved.conf.5.en.html)列出了按接口配置的优先级。错误证书会引起多次握手和等待，需在你的环境中验证失败行为。

## 4. 启动并连接

服务器只开放所选模式的公网入口。从服务器执行以下命令，最后一行应显示 `active`。

```sh
systemctl daemon-reload
systemctl enable --now "fastway-private@$MODE.service"
systemctl is-active "fastway-private@$MODE.service"
```

在 Mac 保存以下本地 YAML。将 `GATEWAY_IPV4` 替换为签发证书时的实际 IPv4。HTTP/3 模式同时改为 `network: fwp-h3` 和 `port: 16444`。

```yaml
mode: rule
proxies:
  - name: Private
    type: fastway-mtls
    network: fwp-wg
    server: GATEWAY_IPV4
    port: 16443
    udp: true
rules:
  - MATCH,Private
```

在 Fastway 导入文件，连接后在**节点**和**服务器**页核对模式。切换模式时更换本地配置。应用 UDP 需要 TUN 或支持 SOCKS5 UDP ASSOCIATE 的本地应用。只设置系统 HTTP 代理不能接管所有通话。把 `udp` 设为 `false` 可关闭应用 UDP。

两种模式均不使用订阅节点、备用线路、自动选路或预连接。私人线路失败时停止，不重发到其他出口。显式 `DIRECT`、全局直连和 `REJECT` 仍然生效。IP 规则需使用 `no-resolve`。远程规则集仍会经物理网络更新，完全本地的配置应使用本地规则文件。应用自行发出的 DNS 和未进入 Fastway 的流量不受这项设置保护。

如果希望所有由 Fastway 接管的连接都走网关，请保留示例中的唯一 `MATCH,Private` 规则，关闭 `x-fastway-optimized` 和 `x-fastway-domestic-direct`。这两个选项可能生成直连规则。导入时检查所有直连提醒。该配置无法阻止应用在 Fastway 之外另建连接。

两种模式都会隐藏 Fastway 的逐条连接明细，包括直连记录，并保留汇总计数。网关仍需处理目标地址，操作系统、防火墙、解析器和目标服务可能另有记录。

固定的手动组不会定期测速。在节点页手动测试延迟时，网关会访问组内配置的测速地址，默认是 `https://cp.cloudflare.com/generate_204`。不需要这次请求时，跳过手动测速即可。

## 确认停止的是哪一层

下载结束、TCP 流关闭和设备身份被撤销是三件事。使用 Mac TUN 时，[一个方向仍可继续传输](../docs/guide.zh-CN.md#tcp-传输何时结束)。验证撤销时，在网关分别检查已有流量和新建请求。仅凭本机连接列表为空无法确认撤销成功。测试报告不要包含设备身份或真实目标。

## 5. 验证和撤销

用新连接确认实际使用的监听器。`fwp-wg` 要在服务器本机检查后端，并核对两端 DNS 策略。`fwp-h3` 要检查 UDP 可达性和网关解析器。记录结果时省略真实域名、密钥与请求内容。

向你控制的已放行端口发送合成 UDP，核对接收端与回包。再向一个未放行的端口发送数据，接收端应收不到。高性能模式可用 `wg show fwmac latest-handshakes` 和 `wg show fwmac transfer` 在服务器本地核对。不要发布命令输出。

要撤销授权，在服务器移走配对文件并停止入口。若已存在 `disabled.crt`，先换用新的备份文件名。

```sh
mv "$DIR/privacy-client.crt" "$DIR/disabled.crt"
systemctl stop "fastway-private@$MODE.service"
```

网关每 200 毫秒复核配对文件。文件缺失、不可读或证书改变都会结束服务。复核停滞时，一秒租约到期即停止放行。每次转发 UDP 前都会检查设备和服务器的证书有效期。撤销不会收回已经交付的数据。

更换设备时生成新的证书和 WireGuard 密钥。彻底移除高性能模式前，先禁用并停止 `fastway-private@wg.service`。确认不再需要这台 Mac 的独立后端后，再用 `bash /etc/fastway-wg-mac/install.sh uninstall` 删除后端、专用防火墙规则和后端私钥。卸载后端不会删除两端的 TLS 配对目录。
