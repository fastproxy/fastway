# TUN 授权与全局通知

先确认故障发生在哪一步。首次连接前未获得权限，请检查下文的授权流程。已经连上 TUN 而单次下载中止，请先核对[该 TCP 流的结束方式](guide.zh-CN.md#tcp-传输何时结束)。Android 的 VPN 授权由手机系统管理，不使用这里的 macOS 特权服务。

已授权但传输停顿时，先区分所有应用断网与单条 TCP 流等待窗口恢复。后者先检查[接收窗口与流状态](guide.zh-CN.md#tcp-传输何时结束)，反复授权不会扩大接收窗口。

## 1. 首次连接失败

### 1.1 原因

授权成功后，`launchctl bootstrap` 返回不表示 TUN 服务可用。macOS 对新复制的服务程序执行首次安全扫描，约 0.5 秒后服务才能接受连接。原流程在安装脚本返回约 40 毫秒后执行 `fastway-tunnel --connect`，该命令只连接一次，失败后会话随即终止。再次连接时服务已就绪，因此成功。

2026 年 12 月 31 日的系统日志和套接字时间戳确认了上述先后顺序。首个 `--connect` 进程的退出码和错误输出未被记录，具体错误码未确认。

### 1.2 修复

- 安装完成后轮询 `fastway-tunnel --check-service`，收到服务应答后才继续，上限为 20 秒。
- 新客户端在启动内核和读取网络信息之前完成安装与就绪检查。
- 已安装的服务在连接前同样执行就绪检查：手动连接上限为 20 秒，自动恢复上限为 5 秒。自动恢复超时按可重试故障处理，不请求授权。
- 未修改 `fastway-tunnel`，已安装的服务无需因本次修复重新授权。

## 2. 授权流程

`SessionStore.authorization` 表示授权状态，主窗口据此显示 `TunnelAuthorizationSheet`。

| 状态 | 界面 | 可用操作 |
| --- | --- | --- |
| `explaining` | 说明安装位置、密码输入方式和后续行为 | 授权并连接、改用系统代理、取消 |
| `waiting` | 提示在 macOS 密码窗口中确认 | 取消 |
| `failed` | 显示取消或失败的原因 | 重新授权、改用系统代理、关闭 |

- 工具栏、菜单栏、Dock、快捷指令和控制中心发起的连接使用同一流程。需要授权时应用打开主窗口；快捷指令返回“请在 Fastway 中完成 TUN 授权”。
- 已通过系统代理连接时，授权期间保持原连接，授权成功后再切换。此时按钮为“授权并切换”，不显示“改用系统代理”。
- 选择系统代理、断开连接、退出应用或会话意外结束时，取消等待中的授权。
- 安装前检查配置锁。另一个 Fastway 实例正在使用配置时不安装服务，避免中断其 TUN 会话。
- 服务文件完整但没有响应时，授权窗口显示“TUN 服务没有响应”。选择“重试”后先等待 5 秒，仍无响应则重新安装。
- 用户输入密码后取消，安装脚本可能仍会执行完毕，但不会建立连接。

## 3. 全局通知

`SessionFeedback` 决定通知内容，`NoticeCapsule` 负责显示。

| 类型 | 停留时间 | 关闭按钮 |
| --- | --- | --- |
| 成功 | 3 秒 | 无 |
| 进行中 | 至操作结束 | 无 |
| 警告、错误 | 至处理或关闭 | 有 |
| 系统代理被更改、网络设置尚未还原 | 至状态解除 | 无 |

- 主窗口中的通知悬浮于内容之上，不改变页面布局。设置窗口空间较小，通知显示时内容下移。
- 连接通知和操作通知可同时出现，纵向排列，间距为 8。
- 文字超出宽度时截断，并提供“详情”查看全文。
- 通知自上方滑入；启用“减弱动态效果”时仅改变不透明度。
- 新通知由当前活动窗口向 VoiceOver 播报。

## 4. 验证

自动测试覆盖就绪等待、授权取消与重试、连接中切换、改用系统代理、服务无响应和自动化关闭。真实安装需要更改系统服务，须在隔离的 Mac 上验证：移除 TUN 服务后首次启用 TUN，应在一次授权后直接连接成功。

## 5. 相关文件

- `Sources/FastwayCore/TunnelService.swift`
- `Sources/FastwayCore/EngineSession.swift`
- `Client/Packages/FastwayKit/Sources/Session/SessionStore.swift`
- `Client/Packages/FastwayKit/Sources/SettingsFeature/TunnelAuthorizationSheet.swift`
- `Client/Packages/FastwayKit/Sources/SettingsFeature/SessionFeedback.swift`
- `Client/Packages/FastwayKit/Sources/DesignSystem/NoticeCapsule.swift`
