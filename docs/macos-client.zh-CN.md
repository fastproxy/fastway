# macOS 客户端技术方案

`Client/` 是 Fastway 的 macOS 桌面端。SwiftUI 应用沿用原配置目录，真实系统代理、TUN、系统触发的快捷指令、控制中心和专注模式需在隔离 Mac 上验证。Android 使用独立的应用目录和设备身份。两端的隧道数据包处理共用 [Tunnel](../Tunnel/src/lib.rs)，可用[本地回归用例](benchmarks.zh-CN.md#tun-数据包转发)核对收发逻辑。界面和权限要按平台单独验证。

两端共用数据包转发器，配置编译入口各自独立。Android 标准订阅新增的域名和 GeoIP 规则由[移动端配置模块](../Core/src/mobile/profile.rs)传入。排查 Mac 选路时，以[桌面配置](../Core/src/config.rs)和会话中的实际规则为准。

## 1. 概述

根目录的构建脚本和发布流程都使用 `Client/project.yml` 中的 SwiftUI 应用。主窗口、设置、菜单栏和快捷指令共享一个会话。应用通过 `FastwayCore` 管理网络、配置和本地进程。

| 项目 | 决定 |
| --- | --- |
| 位置 | 顶层目录 `Client/`，与 `Core/`、`Tunnel/`、`Server/` 并列 |
| 最低系统 | macOS 26.0，仅 Apple 芯片 |
| 工具链 | Xcode 27、Swift 6.4，Swift 6 语言模式 |
| 界面 | SwiftUI；仅在 SwiftUI 无对应能力时使用 AppKit |
| 第三方 Swift 依赖 | 无 |
| 共享模块 | 根 `Package.swift` 提供 `FastwayCore`、`FastwayRules` 和本地辅助工具 |
| 升级 | 沿用 `com.aiomni.fastway`。原有设置优先，缺失的偏好可从 SwiftUI 预览版迁入 |

## 2. 可行性验证

以下结论在动工前于仓库的临时副本中验证，环境为 macOS 27.2.1、Xcode 27.3、Swift 6.4.4。

| 验证项 | 结果 |
| --- | --- |
| 新 package 通过相对路径依赖 `FastwayCore` | 通过，仅需在根 `Package.swift` 导出该 product |
| 默认 MainActor 隔离、警告视为错误 | 编译通过 |
| SwiftUI App 内嵌控制中心扩展 | 构建和临时签名校验通过 |
| package 内的 String Catalog | 简体中文资源已打入应用包 |

尚未验证：真实代理连接、TUN 服务、控制中心开关的实际运行、Developer ID 签名和公证。

## 3. 架构

### 3.1 目录

```text
Client/
├── project.yml                  XcodeGen 工程描述，生成的 .xcodeproj 不入库
├── App/                         入口、场景声明、依赖装配
│   └── Automation/              快捷指令、实体、专注模式过滤器
├── Shared/                      主应用与扩展共用的开关 intent
├── Extensions/Controls/         控制中心开关
├── Packages/FastwayKit/
│   ├── Package.swift
│   ├── Sources/
│   │   ├── Domain/              领域类型、协议、错误
│   │   ├── Engine/              FastwayCore 适配层
│   │   ├── Updates/             从 GitHub 获取更新信息
│   │   ├── Session/             连接状态机、轮询、流量采样、更新检测
│   │   ├── DesignSystem/        token、组件、格式化
│   │   ├── Automation/          供系统集成调用的会话操作、专注模式路由
│   │   ├── ControlState/        与控制中心扩展共享的连接状态
│   │   ├── OverviewFeature/
│   │   ├── TrafficFeature/
│   │   ├── NodesFeature/
│   │   ├── RulesFeature/
│   │   ├── PrivateServerFeature/
│   │   ├── CompanyVPNFeature/
│   │   ├── SettingsFeature/
│   │   └── MenuBarFeature/
│   └── Tests/
│       └── Fixtures/            仅供自动化测试使用
└── scripts/
    ├── build-core.sh            构建 Rust 组件
    ├── embed-core.sh            由 Xcode 调用，放入并签名 Rust 组件
    ├── build-client.sh          完整构建和签名校验
    └── package-client.sh        打包并核对 Release 应用
```

工程直接引用仓库根目录的 `Sources/FastwayRecovery/` 和 `Sources/FastwayScript/`。XcodeGen 将 `project.yml` 转换为 Xcode 工程。使用 Xcode 工程的原因是 SwiftPM 不能生成应用扩展。

### 3.2 依赖规则

```text
App ──> *Feature ──> Session ──> Domain
  │         └──────> DesignSystem
  ├──> Automation ──> Session
  ├──> ControlState <── FastwayControls（扩展）
  ├──> Updates ────> Domain
  └──> Engine ─────> Domain
          └────────> FastwayCore ──> fastway-core / fastway-tunnel / FastwayRecovery
```

- 仅 `Engine` 可以导入 `FastwayCore`。
- Feature 之间不得相互依赖，跨页面跳转由 `App` 处理。
- `DesignSystem` 不得依赖业务类型。
- 控制中心扩展仅可依赖 `ControlState`，不得链接 `Session` 和 `Engine`。
- App Intents 类型位于 `App` target，元数据和文案由主应用包直接提供；业务逻辑位于 `Automation`。
- 上述规则由 `Package.swift` 的 target 依赖声明和 `MemberImportVisibility` 约束。

### 3.3 状态与并发

- 状态使用 `@Observable`，模块默认隔离到 MainActor，不引入状态管理框架。
- 连接状态为单一枚举：`disconnected`、`connecting`、`connected`、`switchingTransport`、`recoveringTunnel`、`disconnecting`、`needsRecovery`。
- 内核快照沿用增量接口 `/updates`，按 `catalogRevision` 和 `rulesRevision` 复用未变化的数据。
- 规则解析、筛选和排序在后台执行，主线程只接收结果。
- `Engine` 读取物理网络标识。`Session` 在网络变化时通知内核取消私人协议测速并清空旧网络历史。

### 3.4 复用边界

配置写入与日志恢复、会话锁、系统代理修改与还原、TUN 租约和连通性检查均由 `FastwayCore` 提供，不重写。应用继续使用 `~/Library/Application Support/Fastway/` 和 `session.lock`，同一时刻只能有一个实例持有会话。

### 3.5 共享模块的实现约束

客户端和共享的 `Sources/FastwayCore` 不包含代码注释。修改 `FastwayCore` 时须遵守以下约束。

| 位置 | 约束 |
| --- | --- |
| `ProxyRecovery` | 恢复进程在应用崩溃后继续运行，仅还原所属会话的日志。会话授权仅通过继承的私有管道传递，不写入参数、环境变量或磁盘日志 |
| `ProxyConnectivity` | 在修改系统代理之前验证 HTTP CONNECT 数据通路 |
| `SystemProxy` | 提交成功后 `configd` 可能尚未收到更改，标记须在应用于提交和生效之间退出时保留 |
| `SystemProxy` | `configd` 异步发布动态存储。存储不可读或仍指向本机监听端口时，保留日志 |
| `SystemProxy` | 在长期持有的授权上获取权限，不在每次连接和断开时新建 `SCHelper` 会话 |
| `Profile` | 运行中的内核、编辑和崩溃恢复共用一把锁。日志存在表示两个新文件均未提交。同时创建的子进程在 `exec` 之前可能仍持有锁的副本 |
| `TunnelService` | 按属性比较 plist，不受 XML 序列化和键顺序影响。仅向 `launchd` 注册 root 所有的副本，替换安装文件之前须校验暂存的可执行文件 |
| `TunnelSession` | DNS 键发布后，解析器需要时间传播到客户端进程，须允许在此期间重新建立 HTTPS 连接 |
| `TunnelSession` | 辅助程序同时监视内核和绑定 EOF 的进程。关闭写入端会释放 utun，不会终止内核或其代理端口 |
| `EngineClient` | 调用方任务可能已取消，须使用独立任务停止服务端作业，且不影响共用的自动探测 |
| `EngineSession` | 新订阅没有延迟记录，须等待自动选择找到可用节点，期间保留原有网络 |
| `EngineSession` | 从系统代理会话切换时，代理设置已归该会话所有。切换出 TUN 时，在 macOS 确认新代理之前保留现有隧道 |
| `EngineSession` | 被动实例不得接管其他会话的日志。仅在系统设置还原成功后解除恢复 |
| `EngineSession` | 命令行仅在修改更新间隔时传入空地址 |

## 4. 界面

### 4.1 场景

| 场景 | 实现 | 内容 |
| --- | --- | --- |
| 主窗口 | `Window` + `NavigationSplitView` | 概览、流量、节点、规则、私人服务器、公司 VPN，依次对应 ⌘1 到 ⌘6 |
| 设置窗口 | `Settings` + `NavigationSplitView` | 按 ⌘, 打开通用、订阅、网络、高级。窗口为 720 × 410 点，已有配置的订阅页为 720 × 580 点 |
| 菜单栏 | `NSStatusItem` 与 `NSMenu` | 连接、连接方式、路由模式、策略组、导入与订阅管理、打开页面 |
| Dock 菜单 | `NSApplicationDelegateAdaptor` | 连接与断开 |

菜单栏未使用 `MenuBarExtra`，原因是节点菜单项需要单独设置图像可见性，并在打开时才生成。菜单栏使用标准菜单而非弹出面板，并可在设置中关闭。两项均为人机交互指南的要求。

运行模式为“退出后留在菜单栏”时，菜单栏图标始终显示，关闭窗口后隐藏 Dock 图标，详见[运行模式与速率显示](macos-client-run-mode.zh-CN.md)。

### 4.2 页面

| 页面 | 主要控件 | 说明 |
| --- | --- | --- |
| 概览 | 连接按钮、连接方式选择、当前线路 | 首次使用时提供添加订阅和导入配置 |
| 流量 | 实时流量斜柱（`Canvas`） | 30 秒、1 分钟、5 分钟；上传和下载分列基线两侧 |
| 节点 | `DataList`、检查器、策略组选择、工具栏搜索 | 排序、测试延迟和下载、固定；断开时可浏览缓存 |
| 规则 | `DataList`、检查器、类型与策略筛选 | 保留匹配顺序，支持复制；检查器显示所选规则的策略、当前节点和原文 |
| 私人服务器 | `DataList`，性能对比和测速历史 | 配置不支持时显示原因 |
| 公司 VPN | 网关与证书选择、公司目标、会话密码和连接状态 | 断开 Fastway 后编辑，连接后单独登录或断开公司 VPN |

### 4.3 设计系统

- 窗口、侧边栏、工具栏和按钮使用系统控件，由系统提供 Liquid Glass 外观。内容区不使用自定义玻璃效果。
- 颜色、间距、圆角和文字样式定义为语义 token。品牌色、取值和使用范围见[视觉规范](macos-client-design.zh-CN.md)。
- 状态色须同时配有符号或文字。
- 图标使用 SF Symbols。应用图标使用官方 Fastway Apex 资产，不得重新绘制。
- 默认跟随系统外观，可手动选择浅色或深色。浅色、深色和高对比度的取值分别定义在 Asset Catalog 中。
- 支持 VoiceOver、完整键盘操作、减弱动态效果和降低透明度。

### 4.4 菜单规则

macOS 26 采用标准菜单图像行为。macOS 27 及以上系统按需显示节点菜单中的延迟标尺。

## 5. 多语言

- 开发语言为英文，首批提供英文、简体中文和繁体中文。
- 所有文案存放于 String Catalog，各模块维护自己的目录。源码中不得出现未本地化的界面文案。
- 语言跟随系统，并支持在“系统设置”中为本应用单独指定，不自建语言切换。
- 数字、日期、时长和流量使用 `FormatStyle`。
- 按钮和菜单的英文文案采用人机交互指南规定的大小写。

现有下层包含中文文案，处理方式如下。

| 来源 | 处理 |
| --- | --- |
| `FastwayError`、`TunnelIssue` 和导入检查的失败原因 | 在 `Engine/Diagnostics.swift` 中按原文映射为本地化文案，未知内容放入“详细信息”。上游改动原文时，`DiagnosticsTests` 会失败 |
| 内核的 4 条警告和“内置”节点类型 | 在 `Engine` 中按原文映射，未知内容原样显示 |
| 默认名称“网络订阅”“网络订阅 N”和“自定义配置” | 仅在显示时转换。配置名由 `EngineAdapter.profileName` 转换；订阅名同时是标识符，请求和比较使用原值，界面通过 `Subscription.title(for:)` 取得显示名。其他名称原样显示 |
| TUN 服务安装时的授权提示 | 使用 `Domain` 中已本地化的 `TunnelAuthorization.systemPrompt` |

## 6. 系统集成

| 能力 | 技术 | 阶段 |
| --- | --- | --- |
| 登录时启动 | `SMAppService.mainApp` | 2 |
| 断线与恢复失败通知 | User Notifications | 2 |
| 快捷指令、Siri、聚焦 | App Intents，节点和策略组作为实体 | 3 |
| 控制中心开关 | WidgetKit `ControlWidget` | 3 |
| 专注模式切换路由 | `SetFocusFilterIntent` | 3 |
| 显示订阅地址前验证身份 | LocalAuthentication | 2 |
| 拖放导入配置 | `dropDestination` | 2 |
| 诊断 | `Logger` 已完成；signpost、MetricKit 待实施 | 1、4 |

### 6.1 快捷指令、Siri 和聚焦

| 操作 | 参数 | 返回 |
| --- | --- | --- |
| 连接、断开连接 | 无 | 无 |
| 获取连接状态 | 无 | 是否已连接、连接方式、路由模式、节点、延迟 |
| 设置连接方式 | 系统代理、TUN | 无 |
| 设置路由模式 | 规则、全局、直连 | 无 |
| 选择节点 | 策略组、节点 | 无 |
| 自动选择节点 | 策略组 | 无 |
| 测试延迟 | 策略组、节点 | 延迟（毫秒） |
| 刷新订阅 | 无 | 无 |
| 打开页面 | 页面 | 无 |

- 连接、断开连接、获取连接状态、设置路由模式、刷新订阅和打开页面提供 Siri 短语，并显示在聚焦中。
- 除“打开页面”外的操作在后台运行，并要求设备已解锁。
- 操作等待会话结束当前变更后执行。设置路由模式、选择节点和测试延迟须在连接后使用，未连接时返回错误，不自动建立连接。
- 策略组和节点以名称作为标识。配置更新后名称不存在的，操作返回错误，不改用其他节点。
- 节点不写入聚焦索引。

### 6.2 控制中心开关

- 主应用和扩展共同声明开关操作，扩展不持有内核会话。使用 [`foreground(.dynamic)`](https://developer.apple.com/documentation/appintents/appintent/supportedmodes) 在后台开始操作，需要授权时显示主窗口。macOS 27 及以上系统还用 `allowedExecutionTargets` 指定主应用执行。
- 扩展通过 Darwin 通知状态读取“是否已连接”，不读取节点名称、订阅地址或令牌。通知名称使用 `user.uid.<uid>` 前缀，仅限同一用户的进程访问。
- 该状态随主应用进程存在。主应用退出或崩溃后，扩展读取到的结果为未连接。
- 未采用 App Group，原因是 App Group 标识依赖签名团队，临时签名的本机构建没有团队标识。
- 扩展启用 App Sandbox，无网络权限。

### 6.3 专注模式

- 在“系统设置”>“专注模式”中添加 Fastway 过滤器，可指定该专注模式使用的路由模式；未指定时不作更改。
- 已连接时立即生效；未连接时在下次连接成功后生效，两者之间的短暂时间内使用配置中的路由模式。
- 专注模式结束后恢复原来的路由模式。期间手动更改过路由模式的，保留手动选择。
- 路由模式由专注模式设置时，概览页的连接状态旁显示“路由模式由专注模式设置”。

日志不得记录订阅地址、令牌和目标域名。

## 7. 构建与分发

- 完整构建须安装 Xcode 27、rustup、Python 3 和 XcodeGen，在仓库根目录运行 `./scripts/build-app.sh release`。产物为 `dist/Fastway.app`。运行 `./scripts/package-app.sh` 生成本机 PKG，脚本会展开安装包、核对签名并测试随包工具。
- 脚本依次构建 Rust 组件、生成工程、构建应用、放入 `fastway-core` 和 `fastway-tunnel`、签名并校验。`SIGNING_IDENTITY` 指定签名身份，默认使用临时签名。
- Rust 组件不在 Xcode 构建阶段内编译：Xcode 设置的环境变量会使依赖中的 C 代码找不到系统头文件。在 Xcode 中直接构建前，须先运行 `./Client/scripts/build-core.sh`。
- 应用的 Bundle ID 为 `com.aiomni.fastway`，控制中心扩展使用 `com.aiomni.fastway.controls`。构建脚本核对各可执行文件的 arm64 架构和 macOS 26.0 部署目标。
- 内核、TUN 辅助程序、恢复进程和本地脚本工具 `FastwayScript` 须位于 `Contents/MacOS/`，`FastwayCore` 按该位置查找。
- Release 构建会生成第三方许可清单，并调用上游的 `scripts/bundle-rules.py`，按固定版本下载、校验和打包 GeoIP 与 GeoSite 数据。Debug 构建可设置 `FASTWAY_BUNDLE_RULES=1`。已有完整缓存时可设置 `FASTWAY_OFFLINE_BUILD=1`，用 `FASTWAY_RULES_DIR` 指定缓存目录。
- 应用启用 Hardened Runtime，不启用 App Sandbox。现有架构需要启动子进程并修改系统网络设置。
- `./Client/scripts/package-client.sh` 将 Release 应用打包为 `Client/.build/dist/Fastway-macos-<版本>-arm64.dmg`，并生成 SHA-256 校验文件和发布流程使用的 `release.json`。磁盘映像包含应用和“应用程序”文件夹的快捷方式。窗口布局由 `Client/scripts/disk-image-window.swift` 生成，颜色取自设计系统，不依赖 Finder 自动化权限和第三方工具。脚本会挂载产物，核对签名、架构和版本。
- 普通推送和拉取请求不触发构建。按[本地清单](../AGENTS.md#verify-the-change)完成测试，再按[发布步骤](releases.zh-CN.md)推送版本标签。发布工作流在 `xcode-27` 环境生成磁盘映像和校验文件。
- 标签构建使用临时签名，未经 Apple 公证。安装前请核对来源和校验文件。
- 测试使用 Swift Testing。设置 `FASTWAY_CORE_EXECUTABLE` 后还会验证本地订阅刷新、配置导入与取消、固定节点恢复，以及回环请求的路由结果和流量计数。测试全程不接管系统网络。

```sh
cd Client/Packages/FastwayKit
FASTWAY_CORE_EXECUTABLE="$PWD/../../../dist/Fastway.app/Contents/MacOS/fastway-core" swift test
```

Release 产物不包含构建者的用户名和本地路径：

- `build-core.sh` 通过 `--remap-path-prefix` 将主目录、Cargo 目录和仓库目录替换为 `/build`、`/cargo` 和 `/fastway`。
- Release 配置启用 `DEPLOYMENT_POSTPROCESSING`，移除 Swift 可执行文件中的调试路径。调试信息保存在 `.dSYM` 中，该文件含本地路径，不得随应用分发。
- `build-client.sh release` 检查应用包，发现本地路径时终止构建。
- Debug 产物仍含本地路径，不得分发。

### 7.1 启动和本地验证

Debug 和 Release 均使用 `EngineAdapter` 连接真实内核。正常启动会读取现有 Fastway 配置。示例引擎只供测试使用，完全退出应用后可用 `--connect` 按上次保存的方式启动连接。只设置旧 `FASTWAY_FIXTURE` 会中止启动，防止旧命令误用真实配置。

回环验证时，为 Debug 指定独立的空目录。此模式禁止切换到 TUN，不修改系统代理，也不启动系统自动化监听。只导入本地测试配置，手动连接后可将测试请求发到概览中显示的本地端口。

```sh
# 在仓库根目录执行
./Client/scripts/build-client.sh debug
FASTWAY_FIXTURE=isolated FASTWAY_ISOLATED_DIRECTORY="$(mktemp -d)" \
  Client/.build/xcode/Build/Products/Debug/Fastway.app/Contents/MacOS/Fastway
```

### 7.2 从 0.3.5 升级

- 本地导入会在保存前显示节点、策略组、规则数量与警告。取消后保留现有配置。要运行本地 JavaScript，须在导入时显式选择可信脚本。订阅不会自动执行脚本。
- 未连接时刷新全部订阅会逐项更新缓存。若某项失败，继续处理其余订阅并报告首个错误。
- 固定节点后，内核能识别其稳定身份时，节点详情可选重连时继续使用。解除固定或切换节点会清除该组已保存的选择。断开后可在网络设置中清除全部记录。
- 可测试单个节点的下载速度。确认后，内核仅通过该节点向 `speed.cloudflare.com` 请求 1 MiB 数据，不切换节点，也不改变分流。同一时间只运行一项测试，断开后清除结果。私人协议须在私人服务器页对比。
- 导入检查期间可以取消，现有配置不变。
- “设置 → 订阅”按来源管理地址和刷新间隔。普通订阅配置可添加、编辑和移除来源，并在“测速优选”和“自适应”之间切换。自定义组及备用配置保留各自的编辑限制。
- `adaptive` 策略组显示为“自适应”。节点列表标记大流量线路和暂时排除的节点；延迟测试成功后，节点恢复使用。
- 固定隐私模式的节点按 `fwp-wg` 和 `fwp-h3` 显示协议名称，不参与下载测试。
- 概览中的“线路详情”汇总节点状态、协议和私人连接质量。规则页可切换原文、筛选并复制结果。
- 按 ⌘6 打开[公司 VPN](guide.zh-CN.md#公司-vpn)并配置网关、证书和公司目标。连接 Fastway 后再登录。配置损坏时连接会停止。公司 VPN 离线时，内核会阻止收到的公司域名和 IP 请求，其他流量仍按原规则处理。
- 导入文件面板附着在发起导入的窗口上。该窗口在 1 秒内未显示时，改用其他可见的主窗口；没有可用窗口时，显示为独立面板。
- 节点详情显示内核报告的 UDP 支持情况。私人服务器同时提供 H2 和 WireGuard 时，可按流量类型分流并查看最近协商的协议。

### 7.3 系统代理与 TUN

- 系统代理模式会先通过本地代理检查连通性，再启动 `FastwayRecovery` 并修改 macOS 代理设置。还原失败会进入待恢复状态，允许重试，保留会话锁和恢复记录。
- 直接以 TUN 连接会保留原系统代理设置。切换连接方式复用现有内核和本地端口。TUN 服务缺失或版本不一致时，先在应用内显示授权窗口，服务安装完成并通过就绪检查后才启动内核或切换连接方式，详见 [TUN 授权与全局通知](macos-client-tun-authorization.zh-CN.md)。若授权取消且原连接健康，继续使用原方式。路由和 DNS 撤销超时会结束会话。
- “设置 → 网络 → TUN 自动恢复”默认开启。隧道异常时依次等待 5、10 和 20 秒重试，连续健康 60 秒后重置次数。恢复期间可以取消并断开。自动恢复不会安装服务或切换为系统代理，关闭此开关可停用重试及附带的连通性检查。
- 连接和恢复沿用上游的 HTTPS 检查地址 `www.gstatic.com/generate_204` 和 `cp.cloudflare.com/generate_204`。恢复期间流量可能绕过隧道，界面会显示中断原因、恢复次数和该提示。“设置 → 网络 → TUN 记录”可查看最近 32 条中断、恢复和停止记录，记录仅保存在本机。TUN 会话因内核退出、恢复助手退出、内核无响应或切换失败而结束时，写入一条含原因的“TUN 已停止”。详见[上游说明](guide.zh-CN.md#tun-自动恢复)。

常规测试用真实内核与回环服务，在虚拟网卡和特权服务的边界使用测试替身。另有一个默认禁用的 `LiveNetworkTests`，只应在获准修改网络的隔离 Mac 上单独运行。它使用临时配置和单独的偏好域，测试规则为 `MATCH,DIRECT`。请先停用其他代理和 VPN，勿在有敏感流量的机器运行。TUN 测试可能要求管理员安装或更新常驻服务，断开后保留服务。

```sh
# 在仓库根目录，完成 Release 构建后单独运行一个场景
FASTWAY_CORE_EXECUTABLE="$PWD/Client/.build/xcode/Build/Products/Release/Fastway.app/Contents/MacOS/fastway-core" \
FASTWAY_ISOLATED_MAC_TEST=systemProxy \
swift test --package-path Client/Packages/FastwayKit --filter LiveNetworkTests
```

`preflight` 仅检查打包文件、代理和路由基线，不启动内核，不改动系统网络。`systemProxy` 检查 HTTP、HTTPS 和 SOCKS 的回环地址与端口。`tunnel` 验证 TUN 冷启动、四条捕获路由和临时 DNS。`switching` 从 TUN 切至系统代理再切回，检查运行端口与规则模式。三个场景均校验结束后的系统代理、默认路由、捕获路由和 DNS。若还原失败，保留临时恢复记录。

## 8. 风险与限制

| 风险 | 影响 | 处理 |
| --- | --- | --- |
| 第三方资源缺失或校验失败 | Release 打包中止 | 按 [第三方说明](../THIRD_PARTY.md) 核对规则数据、校验值和许可文件 |
| 更新 TUN 辅助程序 | `TunnelService` 核对已安装文件的哈希和服务状态 | 文件不一致时，按系统提示授权安装新服务 |
| 还原系统代理为同步操作 | 最多阻塞主线程约 750 毫秒，等待授权时更久 | 首版接受，测量随 signpost 在阶段 4 完成 |
| 连接明细不可用 | `/connections` 仅在 Unix 控制接口提供，且未启用时内核不记录连接 | 列入阶段 4 |

## 9. 实施阶段

| 阶段 | 内容 | 完成标准 |
| --- | --- | --- |
| 1 | 工程骨架、`Domain`、`Engine`、`Session`、设计系统、概览页、菜单栏 | 可导入配置，通过系统代理连接和断开；退出后代理设置已还原 |
| 2 | 流量、节点、规则、私人服务器、设置、TUN、通知 | 功能与现有客户端对齐；使用 200 个节点和 20,001 条规则验证滚动和筛选 |
| 3 | App Intents、控制中心、专注模式 | 快捷指令和控制中心可控制连接 |
| 4 | 辅助功能检查、signpost、MetricKit，以及须修改现有代码的能力 | 见下表，逐项确认 |

阶段 4 的候选项：

| 候选项 | 改动范围 | 收益 |
| --- | --- | --- |
| 实时连接列表 | `Core/`、`FastwayCore` | 查看目标、命中规则和线路，可关闭单条连接。涉及隐私，须默认关闭 |
| `SMAppService` 管理 TUN 服务 | `Tunnel/`、`FastwayCore` | 在“系统设置”中授权和管理，取代 `osascript` 安装脚本 |
| `NETransparentProxyProvider` | 新增系统扩展 | 取代 root 辅助程序。须申请 Network Extension 权限并使用 Developer ID 签名 |

Apple 的 TN3120 不建议用 packet tunnel provider 承载代理，并推荐在 macOS 上使用 `NETransparentProxyProvider`，因此不采用前者。

### 9.1 阶段 1 至阶段 3 的历史验证记录（上游 0.3.5 接入前）

| 项目 | 结果 |
| --- | --- |
| Debug 和 Release 构建、签名校验 | 通过 |
| `FastwayKit` 测试 | 13 项通过，包括真实内核的回环连接 |
| 英文、简体中文、繁体中文 | 全部文案已翻译，源码与 String Catalog 一致 |
| 200 个节点、20,001 条规则 | 使用真实内核加载并显示；未测量滚动帧率 |
| CPU 占用（Debug，示例数据） | 窗口在后台约 4%；在前台时概览约 14%、流量约 8% |
| 快捷指令、控制中心和专注模式的 intent | 使用示例数据在应用进程内逐项执行，结果正确 |
| 系统收录 | macOS 已索引全部操作和短语，并已注册控制中心扩展 |
| 沙盒进程读取连接状态 | 通过；发布进程退出后状态归零 |
| 由系统触发快捷指令、控制中心和专注模式 | 未验证。`AppIntentsTesting` 须由管理员开启自动化模式 |
| 应用未运行时由系统在后台启动 | 未验证，主窗口可能随启动显示 |
| 真实系统代理、TUN、授权提示、登录项、通知 | 未验证，须在允许修改系统设置的 Mac 上进行 |
| 界面走查 | 已完成，见[走查记录](macos-client-ui-review.zh-CN.md) |
| VoiceOver、完整键盘操作 | 未验证，列入阶段 4 |

## 10. 相关资料

- [视觉规范](macos-client-design.zh-CN.md)
- [界面走查记录](macos-client-ui-review.zh-CN.md)
- [使用指南](guide.zh-CN.md)
- [性能实测](benchmarks.zh-CN.md)
- [人机交互指南：菜单栏](https://developer.apple.com/design/human-interface-guidelines/the-menu-bar)
- [人机交互指南：设置](https://developer.apple.com/design/human-interface-guidelines/settings)
- [macOS 27 发行说明](https://developer.apple.com/documentation/macos-release-notes/macos-27-release-notes)
- [TN3120：packet tunnel provider 的适用范围](https://developer.apple.com/documentation/technotes/tn3120-expected-use-cases-for-network-extension-packet-tunnel-providers)
- [TN3134：Network Extension 的部署方式](https://developer.apple.com/documentation/technotes/tn3134-network-extension-provider-deployment)
- [GitHub：Xcode 27 运行镜像](https://github.blog/changelog/2026-10-15-xcode-27-runner-image-generally-available)
