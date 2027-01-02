# Fastway for Android 0.2.5

[简体中文](#安卓客户端) · [English](#android-client) · [Build](#build) · [Verify](#verify)

| 使用场景 · Use case | 选项 · Mode | 限制 · Limit |
| --- | --- | --- |
| 订阅与本地规则 · Providers and local rules | [配置模式](#从订阅开始) · [Profile](#connect-a-subscription) | 可用 UDP 取决于规则与出口 · UDP depends on the route |
| 自建网关 · Self-hosted server | [手机配对](#私人网关) · [Pairing](#private-gateway) | 公网 IPv4 和 IPv6 TCP 80/443 · Public IPv4 and IPv6 web traffic |
| 验证安装包 · Check a build | [构建](#build) · [Tests](#verify) | Android 13+, `arm64-v8a` |

## 安卓客户端

[配对私人网关](#私人网关)时，先确认服务器证书覆盖填写的每个 IP，再分别测试入口和目标。仅使用订阅的用户可直接[从订阅开始](#从订阅开始)。

支持 Android 13 及以上的 ARM64 手机。原生 Android 界面通过 JNI 在应用内运行 [Fastway Rust Core](../Core/src/mobile.rs)，使用系统 VPN 接收数据包。**只用订阅时，无需服务器、证书或电脑端代理。**

### 构建 7 的变化

**应用分流** 支持按应用名称或包名连续搜索。断开 VPN，打开 **设置 → 应用分流 → 选择应用**。先选 **仅选中** 或 **排除选中**，根据图标和包名勾选应用，再点 **保存**。清除搜索会保留勾选，**取消** 放弃这次修改。**全部应用** 只预览可启动的应用，实际接管范围包括没有启动图标的应用，Fastway 自身除外。

如果无法保存，先清空搜索。**仅选中** 和 **排除选中** 都需要至少勾选一项。已卸载或不可用的应用仍在列表中时，先移除这些项。图标相似时请核对包名。

**国内 IP 和部分微信域名** 已纳入标准订阅的 **规则** 模式。通过 **添加订阅** 创建的标准配置会自动使用这些规则。升级后即使 0.2.4 的开关原来为关闭，也会生效。概览页会显示直连提示。使用这些规则无需在应用分流里排除微信。

同一配置下的所有订阅和 VPN 接管的所有应用共用以下规则。命中的 TCP 和 UDP 连接通过本机网络直连，目的服务可看到本机网络的出口地址。

- **仅有 IP 地址的连接**。内置 GeoIP 库将目标 IPv4 或 IPv6 归为中国大陆时直连。`GEOIP,CN,DIRECT,no-resolve` 不会为其他域名额外查询 DNS。地址归属取决于随包数据。
- **微信相关域名**。`wechat.com`、`servicewechat.com`、`weixinbridge.com`、`weixinsxy.com` 及其子域名直连。原有的 `.cn` 和 `qq.com` 规则已覆盖 `qpic.cn` 和 `weixin.qq.com`。

其他目标仍按原规则和已记住的节点转发。要让新连接统一使用代理，可切到 **全局**。需要自行指定哪些目标直连时，导入含明确规则的本地配置。已有明确规则、手动选择组和私人网关不受此次更新影响。

重新导入相同的标准订阅 YAML 也会启用这些规则。更换自动策略或重新固定节点不会取消直连。**全局** 只影响已接管的新连接，排除的应用和订阅刷新仍走本机网络。

覆盖安装前核对包名 `org.fastway.android`、版本 `0.2.5`、构建号 `7` 和签名。卸载会清除本机密钥。

### 构建 5 的变化

[模拟器实测](../docs/benchmarks.zh-CN.md#android-023-本地-vpn-实测)中，保持 128 条连接时，原生堆新增分配中位数从 20.03 降至 12.21 MiB。每个转发方向的复制缓冲区从 64 降至 32 KiB。持续积压时，扩大的 TCP 窗口仍可能增加内存用量。

- **TCP 转发** 调整了与 macOS TUN 共用的本地 TCP 窗口，减少大文件传输中等待确认的次数。接收端仍可缩小窗口或暂停接收。Android 还缩小了每条 TCP 连接预留的转发缓冲区。
- **熄屏** VPN 继续转发和累计用量，通知改为显示应用接管范围或私人网关的端口限制。亮屏后恢复速率采样。采样间隔超过 2.5 秒时，图表从新样本开始，熄屏期间的流量不会计入瞬时峰值。

### 构建 4 的变化

- **启动图标** 随启动器的圆形或其他遮罩裁切，提供日间、夜间背景和单色图层。图标外观取决于系统主题和启动器设置。
- **下载取消** 应用重置 TCP 连接时，转发器会释放正在等待上游的任务。正常上传结束后仍能接收回复。只有半关闭的 TCP 连接连续 60 秒没有数据，才会触发[空闲清理](../docs/guide.zh-CN.md#tcp-传输何时结束)。

### 从订阅开始

1. [构建并安装](#build)后，点 **添加订阅**，粘贴可信的 HTTPS 地址并保存。首次添加或更换地址时立即下载节点。每个订阅可单独设为每 1–1440 分钟刷新，默认 60 分钟。自动刷新只在配置运行时进行。
2. 点 **连接**，同意系统 VPN 请求。通知权限可选。允许后可从通知栏看速率和断开，也可以添加 **Fastway VPN** 快捷设置图块。已连接表示转发服务启动，具体节点的可用性请在 **节点** 中检查。
3. 在 **概览** 切换 **规则、全局、直连**。直连模式让新连接走设备当前网络。选择策略组可搜索、排序、测速、固定节点，或 **选择并记住** 以便下次连接继续使用。同名节点按订阅区分。恢复自动选择可解除固定。
4. **流量** 显示本次会话的上下行、累计用量与峰值。轻触或横向拖动图表查看采样值，暂停图表不会停止传输。点活动连接可查看转发路径和命中的规则，也可关闭该连接。**规则** 支持搜索、筛选、复制和刷新远程规则集。
5. 在 **设置** 中切换或立即刷新某一订阅。服务商提供用量时显示余额和到期时间。先断开 VPN，再新增、编辑、移除或改变选路策略。标准订阅配置支持多源，自定义配置需有唯一可追加的组。刷新失败或使固定节点失效时保留原缓存。更换地址或导入配置成功会清除已记住的节点，移除订阅前请先清除固定记录。

支持 Clash/Stash、Surge/Surfboard、Quantumult X 和纯文本或 Base64 分享链接列表，详见[订阅格式和节点协议](../docs/guide.zh-CN.md#订阅格式和节点协议)及 [UDP 转发](../docs/guide.zh-CN.md#udp-转发)。订阅只提供节点。转发应用 UDP 还需要节点和所选协议支持。仅有 QUIC 传输不代表支持应用 UDP。

### 导入配置与流量范围

- **导入配置** 接受不超过 8 MiB 的本地 YAML 或 JSON。先预览，再确认替换。预览不会下载订阅或执行脚本。支持内置 GeoIP、GeoSite、内联规则与远程规则集。请将本地节点和规则写入同一份文件。Android 不加载桌面进程规则、外部节点文件、本机身份、私人备用线路或配置脚本。
- **设置 → 应用分流** 默认接管除 Fastway 外的全部应用，也可仅接管或排除选中的可启动应用。未接管的应用及 Fastway 自身使用系统网络。订阅模式接管 IPv4 和 IPv6，普通 DNS 查询在手机上映射到临时地址，域名交由内核选路。直连规则可使用本机 DNS。严格私人 DNS 或应用自带的加密 DNS 可能影响域名规则。
- 新订阅启用优化规则，部分常用域名和 `.cn` 直连。**测速优选** 在符合条件时最多向三个候选节点发送目标地址，只有获选线路会收到应用数据。**自适应** 每次只尝试一个节点。默认探测经节点访问 `cp.cloudflare.com`，优化组还可访问 `chatgpt.com` 和 `openai.com`。如需关闭定时探测、预连接和优化直连，请修改并导入[手动选择示例](../examples/subscription.example.yaml)。手动下载测试经指定节点访问 `speed.cloudflare.com`，每次下载 1 MiB。
- 即使 VPN 已连接，订阅和远程规则更新也会直接访问对应服务。只使用可信 HTTPS 地址。HTTP 仅允许回环 IP 字面量进行本机测试。订阅地址默认隐藏，点 **查看地址** 需使用强生物识别或锁屏凭据，离开页面或 30 秒后隐藏。配置、缓存和私钥保存在应用私有的无备份目录，未另做文件加密。
- **自动恢复** 默认关闭。开启后，转发意外退出且接口仍在时，分别等待 5、10、20 秒重试。上游连接失败不会触发请求重放。恢复失败或已连接的网关证书到期时，应用保留接口并阻止接管的流量。手动断开、系统撤销授权或结束进程后，设备可能恢复直连。可在设置中查看或清除最近 64 条隧道事件。

### 私人网关

1. 打开 **私人 → 配对私人网关 → 导出证书请求**。只把 `client.csr` 交给可信管理员。私钥留在手机上。再次导出沿用同一密钥，清除应用数据或卸载后需要重新配对。
2. 管理员按[首次部署](../deploy/private-proxy.md#首次部署)配置新监听器，用手机的 CSR 替代第 2 步，按实际连接的网关 IP 签发。双栈入口需用 `--alternate-ip` 将另一个地址也写入服务器证书。保留其他设备的凭据。通过可信渠道取回 `pair/client/client.crt` 和 `pair/client/server-ca.crt`。
3. 填写网关 IP 和 HTTPS 端口。可以填写单个 IPv4 或 IPv6，也可以用英文逗号隔开两个地址，例如 `192.0.2.10,2001:db8::10`。先尝试第一个地址，不加方括号。已有配对可以继续使用。新配对时选择两份 PEM 证书，点 **验证并保存**。连接时验证服务器证书链和 IP。默认 TLS 1.3 双向认证，优先 HTTP/2，可协商 HTTP/1.1。在 **私人** 切换协议或比较性能，按实际监听器填写可选端口。协议测速每项经网关访问 `speed.cloudflare.com`，约 1.25 MiB，SOCKS4 测速使用本机 DNS。

一次运行一份可含多个订阅的配置，也可断开后切换到单独配对的一个私人网关。网关可见目标并负责解析域名，只转发公网 IPv4 和 IPv6 的 TCP 80 和 443。SOCKS4 只接受 IPv4 地址。其他端口、应用 UDP、局域网和保留地址在私人模式下被阻止。Android 暂不提供公司 OpenConnect、本地 WireGuard 配对、桌面系统代理或始终开启 VPN。

## Android client

For a [paired gateway](#private-gateway), check that the server certificate covers every IP you enter. Verify the entry address and the destination separately. Subscription users can [connect without pairing](#connect-a-subscription).

Fastway runs on ARM64 phones with Android 13 or later. Its native Android Views call the same [Rust core](../Core/src/mobile.rs) as the desktop client through JNI. Android's VPN service supplies the packets. A subscription works without a private gateway, desktop app or device certificate. The UI is in Simplified Chinese.

### Changes in build 7

**App routing** lets you search continuously by app name or package name. Disconnect, then go to **设置 → 应用分流 → 选择应用**. Choose **仅选中** (include) or **排除选中** (exclude), check the icons and package names, select the apps, and tap **保存**. Clearing the search keeps selections. **取消** discards the draft. **全部应用** previews launchable apps. Its actual coverage includes apps without launcher icons and excludes Fastway itself.

If **保存** is unavailable, clear the search. Include and exclude modes both require at least one selection. Remove unavailable entries from the selection and check the package name if two icons look alike.

**Rule mode** now routes mainland China IP addresses and selected WeChat domains directly in standard profiles created with **添加订阅**. This also applies on upgrade, including profiles where the 0.2.4 switch was off. The overview displays the direct routing policy. You can leave WeChat in the VPN.

The following rules apply to all subscriptions in the profile and all apps using the VPN. Matching TCP and UDP connections use the device network directly. Destinations can see that network's public IP address.

- **Connections without a hostname** go direct if the bundled GeoIP database classifies the IPv4 or IPv6 address as mainland China. The rule `GEOIP,CN,DIRECT,no-resolve` does not trigger DNS lookups for other hosts. Classification depends on the bundled data.
- **WeChat domains** include `wechat.com`, `servicewechat.com`, `weixinbridge.com`, `weixinsxy.com`, and their subdomains. Existing `.cn` and `qq.com` rules already cover `qpic.cn` and `weixin.qq.com`.

Other destinations keep their previous rules and saved node selections. Choose **全局** (global) to proxy new connections, or import a local profile with explicit rules to control which destinations go direct. Existing explicit rules, manual selection groups and private gateways keep their behavior.

Reimporting the same standard subscription YAML also enables these routes. Switching automatic policies or pinning a different node leaves them in place. Global mode applies to new connections inside the VPN. Excluded apps and subscription refreshes still use the device network.

Before upgrading, check the application ID `org.fastway.android`, version `0.2.5`, version code `7`, and signer. Uninstalling removes the device key.

### Changes in build 5

With 128 connections open, median extra native heap allocation fell from 20.03 to 12.21 MiB in the [emulator comparison](../docs/benchmarks.md#android-023-on-a-local-vpn). Each copy buffer shrank from 64 to 32 KiB per direction. A sustained backlog can still increase memory use with the larger TCP window.

- **TCP relay.** The local TCP stack shared with macOS TUN can send more data before it waits for an acknowledgment. Receivers can still reduce their window or pause delivery. Android also reserves less memory for the two copy buffers on each TCP connection.
- **Screen off.** The VPN continues to forward traffic and count bytes. The notification shows the app routing scope or the private gateway’s port restrictions. Rate sampling resumes when the screen turns on. After a gap over 2.5 seconds, the chart starts with fresh samples so traffic during sleep does not inflate the peak rate.

### Changes in build 4

- **Launcher icon.** Android applies the launcher's mask to an adaptive icon. The app provides light and dark background resources and a monochrome layer for themed icons.
- **Download cancellation.** A TCP reset releases a relay waiting on a silent server. Finishing an upload still allows a reply. The [60-second idle rule](../docs/guide.md#when-a-tcp-transfer-ends) applies only after one direction closes.

### Connect a subscription

1. [Install the APK](#build). Choose **添加订阅** (add subscription), paste a trusted HTTPS URL and save it. Adding or replacing a URL immediately downloads the nodes. Each subscription refreshes every 1–1,440 minutes, by default every 60 minutes, while the profile is running.
2. Tap **连接** and approve the system VPN. Notification permission is optional. The notification shows throughput and a disconnect button. You can also add the **Fastway VPN** Quick Settings tile. Connected means the forwarding service is running. Check individual nodes under **节点**.
3. Use **概览** (overview) to switch between rule, global and direct routing. Direct mode sends new connections over the device network. Open a group to search, sort, test or pin a node. Choose **选择并记住** to restore a selection after reconnecting. The provider distinguishes nodes with identical names. Resume automatic selection to release a pin.
4. Under **流量** (traffic), tap or drag across the chart to inspect samples. Pausing the chart keeps the session running. Tap a connection to see the route and matched rule or close the flow. Under **规则** (rules), search, filter, copy or refresh remote rule sets.
5. In **设置** (settings), select a subscription to refresh it or view its remaining quota and expiry when supplied. Disconnect before editing sources or changing the selection policy. Standard profiles support multiple subscriptions. Custom profiles need an unambiguous group for additions. Failed refreshes and updates that invalidate pins retain the old cache. Importing a profile or successfully replacing an address clears saved pins. Clear pins before removing a source.

The core recognizes Clash/Stash, Surge/Surfboard, Quantumult X and plain or Base64 lists of share links. Subscriptions supply nodes only. Check [formats and node protocols](../docs/guide.md#subscription-formats-and-node-protocols) and [UDP support](../docs/guide.md#udp-forwarding) separately. Application UDP requires a compatible node and protocol, even with a QUIC transport.

### Profiles and traffic scope

- Choose **导入配置** to preview a local YAML or JSON file up to 8 MiB. Confirm before replacing the current profile. Preview does not fetch providers or run scripts. Built-in GeoIP and GeoSite data, inline rules and remote rule sets are available. Keep local nodes and rules in one document. Android does not load desktop process rules, file-backed proxy providers, local device identities, private standby paths or import scripts.
- **设置 → 应用分流** covers all apps except Fastway by default. Include only selected launchable apps or exclude a list. Fastway and uncovered apps use the system network. Profile mode captures IPv4 and IPv6. Ordinary DNS queries receive temporary addresses so the core can route by name. Direct routes may use local DNS. Strict Private DNS and in-app encrypted DNS can affect domain rules.
- New subscription profiles enable [optimized routing](../docs/guide.md#optimization-switches), including direct routes for selected sites and `.cn`. Eligible **测速优选** groups can send a destination to up to three candidate nodes. Only the winner receives application data. **自适应** tries one node per connection. Scheduled checks use `cp.cloudflare.com` through the nodes. Optimized groups can also contact `chatgpt.com` and `openai.com`. Edit and import the [manual example](../examples/subscription.example.yaml) to avoid scheduled probes, preconnections and optimized direct rules. A confirmed download test transfers 1 MiB from `speed.cloudflare.com` through the chosen node.
- Subscription and remote rule updates contact their sources directly, even while connected. Use trusted HTTPS URLs. Plain HTTP is limited to literal loopback IPs for local tests. **查看地址** reveals a saved URL after strong biometric or device credential verification. It hides on leaving the page or after 30 seconds. Profiles, caches and the device key live in app-private no-backup storage without additional file encryption.
- **自动恢复** (automatic recovery) defaults to off. When enabled, unexpected packet processing failures with the VPN interface still open trigger retries after 5, 10 and 20 seconds. An upstream connection failure does not replay a request. If recovery fails or an active gateway certificate expires, Fastway holds the interface and blocks captured traffic. Disconnecting, revoking permission or terminating the app can restore direct access. Settings lets you review or clear up to 64 local tunnel events.

### Private gateway

1. Choose **私人 → 配对私人网关 → 导出证书请求**. Send only `client.csr` to the trusted gateway operator. The key stays on the device. Exporting again reuses it. Clearing app data or uninstalling requires pairing again.
2. Follow [first deployment](../deploy/private-proxy.en.md#first-deployment) for a new listener. Substitute the phone's CSR for step 2 and issue for the IP the phone will use. For dual stack, add the other address to the gateway certificate with `--alternate-ip`. Keep other devices' credentials intact. Return `pair/client/client.crt` and `pair/client/server-ca.crt` through a trusted channel.
3. Enter the gateway IP and HTTPS port. Use one IPv4 or IPv6 address, or enter both separated by a comma, for example `192.0.2.10,2001:db8::10`. Fastway tries the first address first. Omit brackets. Existing pairings need no changes. Select the two PEM files and tap **验证并保存**. Connections verify the server chain and IP. The default uses mutual TLS 1.3 and prefers HTTP/2 with HTTP/1.1 negotiation. Configure optional ports to match the gateway's listeners. Under **私人** you can select or compare protocols. Each confirmed test transfers about 1.25 MiB via the gateway to `speed.cloudflare.com`. SOCKS4 tests use local DNS.

Disconnect to switch between a subscription or local profile and one separately paired gateway. The gateway sees the destination, resolves names and forwards TCP to public IPv4 and IPv6 destinations on ports 80 and 443. SOCKS4 accepts IPv4 literals only. Private mode blocks other ports, app UDP, LAN and reserved addresses. Android does not currently offer OpenConnect for company VPNs, local WireGuard pairing, desktop system proxy listeners or always-on VPN.

## Build

### 构建与安装

准备 JDK 17、Python 3、rustup 和 Android SDK 命令行工具，将 `ANDROID_HOME` 指向 SDK。按下方命令从仓库根目录构建。调试 APK 仅用于测试，安装前用 `adb devices` 确认目标是自己的测试设备。已有安装的签名不同时，更新会失败。清除应用数据或卸载会丢失手机配对密钥。

| Gradle task | Output under `Android/app/build/outputs/apk/` | 用途 · Purpose |
| --- | --- | --- |
| `:app:assembleDebug` | `debug/app-debug.apk` | 调试签名，仅供测试 · Debug signing for testing |
| `:app:assembleRelease` | `release/app-release-unsigned.apk` | 发布前需私下签名 · Sign before distribution |

### Build from source

Use macOS or Linux, JDK 17, Python 3, rustup and Android SDK command-line tools. The wrapper downloads and verifies Gradle 8.14.3. Set `ANDROID_HOME` to your SDK directory. Run these commands from the repository root.

```sh
sdkmanager "platforms;android-36" "build-tools;36.0.0" "platform-tools" "ndk;28.2.13676358"
(cd Android/native && rustup target add aarch64-linux-android)
(cd Android && ./gradlew :app:assembleDebug)
adb devices
# With only the intended test device connected
adb install -r Android/app/build/outputs/apk/debug/app-debug.apk
```

Open `Android` in Android Studio to work on the app. Gradle runs [build-native.sh](build-native.sh) to compile the locked Rust graph for ARM64, bundle verified rule data and collect license notices. Set `ANDROID_NDK_HOME` for a nonstandard NDK location. With dependencies and [rule files cached](../docs/guide.md#local-installer), use `CARGO_NET_OFFLINE=true FASTWAY_OFFLINE_BUILD=1 ./gradlew --offline :app:assembleDebug` inside `Android`. Use debug signing only for testing. The release build generates `Android/app/build/outputs/apk/release/app-release-unsigned.apk`. Keep production signing keys outside the repository.

### Check the package · 核对安装包

Gradle builds both variants with a release Rust library. Use `--jni` to compare the library in each APK with the current build. The native build remaps local paths in Rust diagnostics. Stripping symbols alone can leave source paths in the binary. Rebuild older local APKs before sharing. Keep signing keys and credentials outside the checkout.

调试和发布 APK 都使用发布版 Rust 库。`--jni` 会逐字节比对包内原生库和本次构建产物。构建脚本会改写编译路径，避免错误消息包含本机目录。请重新构建旧 APK。下面的检查还覆盖包内文件路径和常见签名文件，不验证发布者身份。正式发布还需单独保管签名密钥、签名并验证签名证书。

```sh
(cd Android && ./gradlew :app:assembleDebug :app:assembleRelease)
out=Android/app/build/outputs/apk
tools="$ANDROID_HOME/build-tools/36.0.0"
jni=Android/app/build/generated/fastway/jniLibs/arm64-v8a/libfastway_android.so
python3 -B Tests/Android/check_apk.py --jni "$jni" "$out/debug/app-debug.apk" "$out/release/app-release-unsigned.apk"
"$tools/zipalign" -c -P 16 4 "$out/release/app-release-unsigned.apk"
"$tools/apksigner" verify "$out/debug/app-debug.apk"
```

## Verify

### Verify the artifact · 核对产物

Set `apk` to the file you intend to install. For a signed test build, inspect the version, architecture and certificate fingerprint locally. Compare the fingerprint with a trusted build from the same signer. Keep local paths and certificate details out of public logs.

设置 `apk` 为准备安装的文件。以下示例检查已签名的调试包。请在本地核对版本、架构及签名指纹。校验和只能帮助确认文件内容，测试签名不能作为正式发布凭据。

```sh
apk=Android/app/build/outputs/apk/debug/app-debug.apk
tools="$ANDROID_HOME/build-tools/36.0.0"
"$tools/aapt2" dump badging "$apk" | grep -E '^(package:|native-code:)'
"$tools/apksigner" verify --print-certs "$apk"
python3 -B Tests/Android/check_apk.py "$apk"
```

### Verify forwarding · 核对实际转发

先在主机运行格式、静态检查与单元测试。模拟器脚本会更改 VPN 授权、操作系统对话框并卸载测试应用。请使用一次性空白模拟器，不要连接个人设备。本地构建和对齐检查不包含这些交互测试。

Run host tests on macOS. The packet tests use a simulated TUN and loopback peers.

```sh
for crate in Android/native Tunnel Core; do
    (cd "$crate" && cargo fmt --check &&
        cargo clippy --locked --all-targets -- -D warnings &&
        cargo test --locked) || exit 1
done
(cd Core && cargo test --locked --features mobile)
(cd Android && ./gradlew :app:lintDebug :app:assembleDebug :app:assembleRelease)
```

Run `bash Tests/Android/traffic_history.sh` with JDK 17 to verify that sample gaps clear the chart but retain cumulative bytes. It also checks a paused snapshot, counter resets and the five-minute window.

用 JDK 17 运行 `bash Tests/Android/traffic_history.sh`，验证采样中断后清空图表并保留累计字节数，同时检查暂停快照、计数器重置和五分钟窗口。

Use a disposable, unlocked English AOSP ARM64 phone emulator with an empty Downloads folder, no third-party apps and no VPN. Replace `emulator-5554` with its serial. These scripts approve system dialogs, route emulator traffic to synthetic loopback peers and remove the test app on exit. Never run them on a personal device. Use a Python build with TLS 1.3.

```sh
python3 -m venv .build/verify-python
source .build/verify-python/bin/activate
python3 -m pip install 'h2==4.3.0'
(cd Server && cargo build --release --locked)
apk=Android/app/build/outputs/apk/debug/app-debug.apk
python3 -B Tests/Android/app_routing.py --serial emulator-5554 --apk "$apk"
python3 -B Tests/Android/subscription.py --serial emulator-5554 --apk "$apk"
python3 -B Tests/Android/import_profile.py --serial emulator-5554 --apk "$apk" --check-assets
python3 -B Tests/Android/private.py --serial emulator-5554 --apk "$apk"
```

The app picker test checks focus, selection across searches, saving and cancelling. It uses the JDK and Android build tools to sign a temporary launcher with no permissions. Removing that launcher verifies that the picker keeps the missing selection, explains how to find it and blocks saving until it is removed. The subscription test checks the automatic direct routing notice and verifies that a lookalike WeChat domain still reaches the selected node. The simulated peer must see a cancelled connection close within three seconds. The test checks the saved node with the screen off and live notification rates after wake. It also covers quota, rejected refresh, SOCKS5 UDP, and interface cleanup.

应用分流测试会分段输入关键词，检查筛选、无结果、清除搜索和保存后的勾选状态，以及取消修改的行为。订阅测试核对自动直连提示，确认相似域名仍走已选节点。取消下载后，模拟对端应在三秒内观察到连接结束。测试还会确认熄屏时仍经过已记住的节点、亮屏后通知恢复实时速率。

On an AOSP emulator that supports `cmd statusbar click-tile`, add `--check-tile` to `subscription.py` to start and stop the VPN from Quick Settings after changing the selected apps. The test checks the selection in Overview and Settings and removes the temporary tile on exit.

在支持 `cmd statusbar click-tile` 的 AOSP 模拟器上，给 `subscription.py` 加上 `--check-tile`，即可在更改应用选择后从快捷设置连接和断开 VPN。测试会核对概览与设置中的应用范围，退出时移除临时添加的磁贴。

With the debug APK, `--check-assets` verifies that the empty welcome screen leaves the rule files uninstalled and that the first preview installs both files with their packaged hashes. Omit this flag for a locally signed release.

调试包可使用 `--check-assets` 验证首次打开欢迎页时不安装规则文件，首次预览时安装两个文件并核对包内哈希。使用本地签名的发布包时请去掉此选项。

With OpenSSL 3.5, add `--check-expiry` to the `private.py` command to let a temporary gateway certificate expire during a session. The test checks that the VPN interface stays up, a new request fails and the gateway receives no new connection. It then disconnects and checks that the interface is gone. Set `OPENSSL` to the executable path if needed.

使用 OpenSSL 3.5 时，可在 `private.py` 命令后加 `--check-expiry`，让临时网关证书在连接期间过期。测试会检查 VPN 接口仍在、新请求失败、网关未收到新连接，以及手动断开后接口已移除。可用 `OPENSSL` 指定可执行文件路径。

The import test covers offline preview, rejected edits, health probes and identically named nodes from two providers. The private checks issue a temporary certificate from the emulator's CSR and verify HTTP/2 and manual HTTP/1.1 payloads over mutual TLS. Discard the AVD after testing.

The icons, colors and chart layout follow [FastwayKit at 81ec879](https://github.com/fastproxy/fastway/tree/81ec87953ee2a22e4d64d9d35552ffe20bb16fe87/Client/Packages/FastwayKit/Sources).
