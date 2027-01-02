# Run Fastway on Linux · Linux 部署

[English README](../README.md) · [中文首页](../README.zh-CN.md) · [Local tests · 本地验证](../AGENTS.md#verify-the-change)

| Binary | Run it where | 用途 |
| --- | --- | --- |
| `fastway-core` | On the client, with a private profile and a loopback listener | 在客户端处理订阅、选路和本地代理 |
| `fastway-server` | On a Linux gateway after [device pairing](private-proxy.en.md#first-deployment) | 在 VPS 上[配对设备并管理服务](private-proxy.md#首次部署) |

Both use Rust. Build from the repository root and enter each crate for Cargo commands. The Pi migration procedure applies only to an existing monitor deployment. 新安装无需运行迁移脚本。

## Use Linux with an Android device · 配合 Android 手机

[Dual-stack deployment](private-proxy.en.md#dual-stack) separates the listener from the gateway’s outbound routes. Check both public exit addresses before changing an allowlist.

[双栈配置](private-proxy.md#双栈配置)将入口监听和出口选路分开。启用 IPv6 出口前，请核对依赖固定出口地址的服务。

If a request never reaches Linux, check [Android app selection and routing](../docs/guide.md#check-a-phone-connection) before changing server settings. A standard subscription can select DIRECT even with a saved node. A paired phone uses its own gateway policy.

Linux 端没有收到请求时，先检查[手机接管范围和匹配规则](../docs/guide.zh-CN.md#核对手机上的实际线路)。标准订阅即使已固定节点也可能命中直连。私人配对使用独立的网关策略。

For a subscription on Android, the phone runs its own core. No Linux client or desktop proxy is required. To operate a gateway, [pair the Android device](private-proxy.en.md#pair-an-android-phone) using its CSR. To build an APK on Linux, follow the [Gradle and NDK steps](../Android/README.md#build). Linux GNU and musl binaries cannot replace the Android JNI library.

手机使用订阅时，内核随 APK 运行。自建网关请用手机导出的证书请求[配对设备](private-proxy.md#配对-android-手机)。在 Linux 上构建 APK 要用 Android NDK，不能把 Linux 的 ARM64 可执行文件直接装入手机。

## Build the standalone core

```sh
(cd Core && cargo build --release --locked)
Core/target/release/fastway-core --config examples/subscription.example.yaml --check
```

### Start a local proxy · 启动本地代理

Copy [manual selection](../examples/subscription.example.yaml) or [adaptive routing](../examples/adaptive.example.yaml) to `~/.config/fastway/config.yaml`. Replace every placeholder URL in the private copy. The check reads local configuration only. Starting the core can contact providers and probe targets.

把手动或自适应示例复制到个人配置目录，替换全部示例链接。`--check` 只在本机校验。启动后，内核会按配置访问订阅源和探测目标。

```sh
profile="$HOME/.config/fastway/config.yaml"
chmod 600 "$profile" &&
  Core/target/release/fastway-core --config "$profile" --check &&
  Core/target/release/fastway-core --config "$profile"
```

Point one test application at `127.0.0.1:7890` for these examples. Stop the core with Ctrl+C and clear that application's proxy settings. 使用示例时，先只为一个应用设置代理。退出后清除该应用的代理设置。

### Cross-compile · 交叉编译

To cross-compile, use Zig 0.15.2 and cargo-zigbuild 0.24.1. The GNU target uses glibc. The musl target produces a static executable.

本地交叉编译使用 Zig 0.15.2 和 cargo-zigbuild 0.24.1。GNU 版本使用 glibc，musl 版本静态链接。

```sh
(
    cd Core || exit 1
    rustup target add aarch64-unknown-linux-gnu aarch64-unknown-linux-musl
    cargo zigbuild --release --locked --target aarch64-unknown-linux-gnu
    cargo zigbuild --release --locked --target aarch64-unknown-linux-musl
)
```

Each binary is at `Core/target/<target>/release/fastway-core`. For an offline build, keep the pinned xray-rust repository's `tests/fixtures` in the relative location its sources expect. A plain `cargo vendor` copy can omit files used at compile time.

产物位于 `Core/target/<target>/release/fastway-core`。离线构建时，除了 `cargo vendor` 的输出，还要保留锁定版本的 xray-rust 仓库中编译所需的 `tests/fixtures` 及其相对路径。

## Package the core and private gateway

For each target, build both crates from the same checkout with the locked dependencies. The [packager](../scripts/package-linux.py) reads the release executables, checks the ELF architecture and C library, generates both sets of notices and verifies every archived file. It takes the version from the checkout and cannot confirm that an old executable came from the current source. Use a clean target directory when in doubt.

请在同一份源码中按锁定依赖构建两个程序。[打包脚本](../scripts/package-linux.py)会检查发布程序的 ELF 架构和 C 库类型，为两个程序各自生成许可说明，并逐一核对压缩包内文件。版本号取自当前源码。若无法确认旧程序的来源，请在干净的构建目录中重新编译。

```sh
target=aarch64-unknown-linux-musl
for crate in Core Server; do
    (cd "$crate" && rustup target add "$target" && cargo zigbuild --release --locked --target "$target") || exit 1
done
python3 -B scripts/package-linux.py --target "$target"
```

Use `aarch64` or `x86_64` with `unknown-linux-gnu` or `unknown-linux-musl`. Repeat `--target` in the same invocation to package several targets. If using a shared Cargo output directory, specify its absolute path via `CARGO_TARGET_DIR` or `--target-dir`. Output goes to a new versioned directory in `dist/`. Use `--output` to select another unused directory. Run `sha256sum -c SHA256SUMS` in the output directory and again inside each extracted directory. Compare the hashes against a trusted source before deploying. Each archive excludes identities, profiles and geographic data. For the optional private service, follow the [gateway instructions](private-proxy.en.md).

支持 `aarch64` 和 `x86_64` 与 `unknown-linux-gnu` 或 `unknown-linux-musl` 的四种组合。可在同一条命令中多次指定 `--target`。共用 Cargo 输出目录时，用 `CARGO_TARGET_DIR` 或 `--target-dir` 指定绝对路径。默认在 `dist/` 下新建版本目录，已有目录不会被覆盖。可用 `--output` 指定其他未使用的目录。在输出目录和每个解压后的目录中分别运行 `sha256sum -c SHA256SUMS`。部署前请从可信渠道核对哈希。包内不含设备身份、配置或地理数据。可选的私人服务见[网关部署说明](private-proxy.md)。

## Which settings reach the standalone core? · 独立内核的配置范围

The macOS app keeps company settings beside the proxy profile. Copying a YAML file to Linux does not transfer this protection or start a company login. Keep `company-vpn.json` and identity files off the VPS. Use the [macOS procedure](../docs/guide.md#company-vpn) for an approved company VPN.

macOS 客户端单独保存公司目标。只把 YAML 复制到 Linux 不会启用公司目标保护，也不会发起登录。请勿将 `company-vpn.json` 或客户端身份文件传到 VPS。接入公司网络请按 [Mac 端步骤](../docs/guide.zh-CN.md#公司-vpn)操作。

## Check which process owns the connection · 判断连接归属

The standalone Linux proxy accepts local HTTP and SOCKS requests. The 60-second half-close rule belongs to the [Android VPN and Mac TUN worker](../docs/guide.md#when-a-tcp-transfer-ends). When a phone uses a Linux gateway, check the phone's flow and the gateway's session separately. A shared gateway session can continue carrying other streams.

独立 Linux 代理接收本地 HTTP 与 SOCKS 请求。[半关闭后的 60 秒计时](../docs/guide.zh-CN.md#tcp-传输何时结束)由 Android VPN 和 Mac TUN 的转发器执行。手机通过 Linux 网关访问时，分别检查手机上的流和网关会话。其他请求仍可复用网关会话。

## Local control

The proxy listens on loopback. Use `--control-socket` in a directory accessible only to your account. The core sets the socket permissions to `0600`. The example network monitor uses `$XDG_RUNTIME_DIR/fastway/control.sock`. The [control API](../Core/src/control.rs) exposes additional compatibility routes on this socket.

本地代理监听回环地址。`--control-socket` 应放在仅本账户可访问的目录，内核会把套接字权限设为 `0600`。示例网络监控服务使用 `$XDG_RUNTIME_DIR/fastway/control.sock`。此套接字还提供兼容接口。

| Request | Effect | 用途 |
| --- | --- | --- |
| `GET /status` | Fetch a full snapshot on each new session. | 每次连接新内核时获取完整快照 |
| `GET /updates?catalog=…&rules=…` | Send the last `catalogRevision` and `rulesRevision`. Reuse omitted sections. | 传入上次收到的两个版本号，复用未返回的目录和规则 |
| `PUT /groups/{group}/probe` | Wait for a group test. | 同步测速 |
| `POST /groups/{group}/probe` | Start a group test and get a job ID. | 启动异步测速并取得任务 ID |
| `GET /probes/{id}` or `DELETE /probes/{id}` | Inspect or cancel a job. | 查询进度或取消任务 |

## Migrate an existing network monitor deployment

**The migration replaces a running proxy.** It expects a user systemd instance, an active `legacy-proxy.service` and `network-monitor.service`, a Mihomo binary at `~/.local/lib/legacy-proxy/mihomo`, and `~/.config/legacy-proxy/config.yaml` on port 7890. The service names, `NETWORK_MONITOR_MIHOMO_*` variables, monitor endpoint, profile path, and provider name are examples. Before running either script, adapt the [service](fastway.service), [drop-in](network-monitor-fastway.conf), and both scripts to your host.

**迁移会替换正在运行的代理。** 脚本要求 systemd 用户服务 `legacy-proxy.service` 和 `network-monitor.service` 已启动。原程序路径为 `~/.local/lib/legacy-proxy/mihomo`，配置路径为 `~/.config/legacy-proxy/config.yaml`，端口为 7890。服务名、`NETWORK_MONITOR_MIHOMO_*` 环境变量、监控接口、配置文件路径和订阅源名称均为示例。运行任一脚本前，请按实际部署修改服务文件、附加配置和两个脚本。

1. Prepare a private staging directory with `target/release/fastway-core`, `verify-core.py`, `fastway.service`, and `network-monitor-fastway.conf`. The core must be a Linux binary for that machine.
2. [verify-pi.sh](../scripts/verify-pi.sh) takes the staging directory as its argument. It starts a candidate on 17890, refreshes the `legacy-proxy` provider, expects six OpenAI / Codex rules, and makes live HTTPS requests. Both scripts contact external services.
3. [install-pi.sh](../scripts/install-pi.sh) takes the same directory. Its monitor endpoint defaults to `http://127.0.0.1:8080/status/network`. If the local monitor uses a different address, set `FASTWAY_MONITOR_URL` to the full trusted endpoint before migration.
4. The installer saves the old program, units, and enabled state in `fastway-backup.*`. It removes the old program and unit after verification and keeps the profile. If rollback fails, retain the reported backup for recovery.

准备私有暂存目录，放入目标机器的 Linux 版 `target/release/fastway-core`、`verify-core.py`、`fastway.service` 和 `network-monitor-fastway.conf`。两个脚本都以此目录为参数，都会发起真实外网请求。

先用 `scripts/verify-pi.sh` 在 17890 端口验证候选内核。脚本会刷新名为 `legacy-proxy` 的订阅源，并检查六条 OpenAI / Codex 规则。确认部署符合上述条件后才可使用 `scripts/install-pi.sh`。默认监控接口为 `http://127.0.0.1:8080/status/network`。地址不同需事先将 `FASTWAY_MONITOR_URL` 设为完整的可信接口地址。

安装脚本将旧程序、服务文件及启用状态保存到 `fastway-backup.*` 目录。验证完成后移除旧程序和旧服务文件，保留原配置。若回滚失败，请保留脚本报告的备份以便恢复。
