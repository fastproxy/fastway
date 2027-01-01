# 运行模式与速率显示

菜单栏和窗口显示速率时，先区分应用运行模式、隧道状态和单条连接的活动。速率降为零并不代表连接已经释放。例如，应用完成上传后仍可等待对端回复，详见 [TCP 半关闭](guide.zh-CN.md#tcp-传输何时结束)。手机的前台 VPN 服务、图块和历史图表见 [Android 使用说明](../Android/README.md#从订阅开始)。

跨平台核对用量时，先确定统计范围。Mac 菜单栏显示当前会话的速率。手机上被排除的应用绕过 VPN，已接管的连接也可能匹配直连。请按[实际路径](guide.zh-CN.md#核对手机上的实际线路)拆分数据，再核对熄屏前后的累计字节数。

## 1. 运行模式

设置位于“设置 → 通用 → 运行模式”，保存在用户默认值 `runMode` 中。

| 选项 | 值 | 行为 |
| --- | --- | --- |
| 菜单栏和 Dock（默认） | `dock` | 始终显示 Dock 图标，按 ⌘Q 退出应用 |
| 退出后留在菜单栏 | `menuBar` | 关闭全部窗口、按 ⌘Q 或在 Dock 菜单中选择退出后，隐藏 Dock 图标，应用和连接继续运行 |

选择“退出后留在菜单栏”时适用以下规则：

- 菜单栏图标始终显示，“显示图标”开关不可用。切换回默认模式后恢复用户原先的选择。
- 打开主窗口或设置窗口时，Dock 图标重新出现。
- 退出到菜单栏时关闭已打开的弹窗，并取消等待中的 TUN 授权。
- 完全退出使用菜单栏图标菜单中的“退出 Fastway”，或应用菜单中的“完全退出 Fastway”（⌥⌘Q）。
- 注销、关机和其他应用发出的退出请求按完全退出处理。
- 存在最小化的窗口时保留 Dock 图标；退出到菜单栏时一并关闭该窗口。
- 弹窗打开时仍可完全退出，弹窗中未保存的内容不保留。确认导入等模态提示框打开时，须先处理提示框。

`AppPresence` 根据设置和窗口状态切换应用的激活策略。Dock 菜单的退出请求通过退出事件的发送进程识别。

## 2. 速率显示

原实现的数字位数、小数点和单位宽度随速率变化，导致菜单栏图标和页面内容移动。现按最宽的内容预留宽度，单位仍自动切换。

| 位置 | 格式 | 布局 |
| --- | --- | --- |
| 菜单栏 | 1000 KB/s 以下显示整数，其余显示三位有效数字 | 图标与速率绘制为一张固定宽度的模板图像，数字靠右对齐 |
| 概览页、流量页 | 固定三位数字，例如 `0.00`、`12.3`、`111` | `RateNumber` 分别为数字和单位预留固定宽度，首位数字不影响其余数字的位置 |

菜单栏图像高度为偶数，避免在非 Retina 显示器上因半像素对齐而模糊。启用“显示下载速率”时，辅助功能标签包含当前速率。

单位依次为 KB/s、MB/s 和 GB/s，速率达到 999.5 时切换至下一单位。

## 3. 验证

自动测试覆盖速率的位数和单位切换。以下场景在隔离的测试副本中通过：关闭窗口、退出到菜单栏、重新打开、完全退出、切换模式，以及窗口隐藏、最小化和弹窗打开时退出。

以下场景未实测：从 Dock 菜单选择退出，以及在真实连接中退出到菜单栏。

## 4. 相关文件

- `Client/App/AppPresence.swift`
- `Client/App/AppDelegate.swift`
- `Client/App/AppModel.swift`
- `Client/App/AppCommands.swift`
- `Client/Packages/FastwayKit/Sources/Session/Preferences.swift`
- `Client/Packages/FastwayKit/Sources/MenuBarFeature/StatusItemController.swift`
- `Client/Packages/FastwayKit/Sources/SettingsFeature/RunModePicker.swift`
- `Client/Packages/FastwayKit/Sources/DesignSystem/Formatting.swift`
- `Client/Packages/FastwayKit/Sources/DesignSystem/Indicators.swift`
- `Client/Packages/FastwayKit/Sources/DesignSystem/Brand.swift`
