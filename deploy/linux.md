# Linux ARM64 and network monitoring

[English README](../README.md) · [中文首页](../README.zh-CN.md) · [CI](../.github/workflows/verify.yml)

## Build the standalone core

For a new Linux installation, use the standalone core with a private profile. The Pi migration scripts below are specific to an existing deployment.

在新的 Linux 环境中，请直接使用内核和个人配置。下方的树莓派迁移脚本只适用于特定的旧部署。

```sh
(cd Core && cargo build --release --locked)
Core/target/release/fastway-core --config examples/subscription.example.yaml --check
```

To cross-compile, use Zig 0.15.2 and cargo-zigbuild 0.24.1 as in CI. The GNU target uses glibc. The musl target produces a static executable.

交叉编译使用 CI 固定的 Zig 0.15.2 和 cargo-zigbuild 0.24.1。GNU 版本使用 glibc，musl 版本静态链接。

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
