# 客户端发布与更新检测

## 1. 概述

普通分支推送和拉取请求不会运行 GitHub Actions。提交前请按[本地检查清单](../AGENTS.md#verify-the-change)验证改动。只有推送 `macos-*` 标签才会启动 macOS 构建、测试和发布，消耗 Actions 运行额度。

发布流程为 SwiftUI 客户端生成 GitHub Release 和 `latest.json`。Android APK 在本地构建与签名，不会随代码推送或 macOS 标签上传。

| 产物 | 版本来源 | 发布前检查 |
| --- | --- | --- |
| macOS SwiftUI 磁盘映像 | `macos-*` 标签 | 退出旧版后再安装，核对清单和校验文件 |
| Android ARM64 APK | [Gradle 配置](../Android/app/build.gradle) 中的 `versionName` 和 `versionCode` | [核对 APK 内容和对齐](../Android/README.md#build)，再使用独立保管的发布密钥签名 |

调试包使用调试签名，发布构建默认生成未签名 APK。两者均不应作为已签名的正式更新上传。私钥、口令、设备标识和本地 SDK 配置不进入仓库。后续若接入 Android 自动发布，还需按第 7 节接入发布清单。

### Android 0.2.5 核对清单

升级说明应提前告知用户，旧版关闭直连的选择不会阻止新规则生效。用旧字段缺失、关闭、开启三份合成配置分别升级。核对已记住节点、缓存和原始 YAML，再检查直连目标是否绕过该节点。请勿在发布记录里附上应用列表或真实连接截图。

同一份 APK 在签名前后摘要会变化。用 `--jni` 对比包内的原生库与本次 Cargo 输出，再单独校验发布证书。两次独立构建的二进制可能不同，避免拿另一轮构建的库做比对。

1. 对照 [Gradle](../Android/app/build.gradle) 与 [JNI 清单](../Android/native/Cargo.toml)。两处版本均为 `0.2.5`，Android 构建号为 `7`。
2. [检查最终 APK](../Android/README.md#verify)。包名应为 `org.fastway.android`，原生库架构为 `arm64-v8a`。签名完成后重新核验文件摘要和签名，区分调试证书与正式证书。
3. 在测试设备分别检查默认、圆形与主题图标。确认新包能用同一签名升级，再检查已有订阅、已记住节点和私人配对。
4. 用一次性模拟器核对[下载取消与连接释放](benchmarks.zh-CN.md#tun-数据包转发)。确认熄屏期间已选节点仍能转发，亮屏后通知恢复速率，累计用量包含熄屏流量。单独列出未执行的设备步骤。
5. 从 0.2.4 升级，检查[标准订阅的自动直连](../Android/README.md#构建-7-的变化)。用本地接收端确认规则模式下国内 IP 和相应微信域名直连，其他目标仍走已记住的节点。切换全局模式后复核接收端。
6. 核对应用分流中的应用图标、名称和包名。连续输入、清空和旋转屏幕后检查搜索焦点、勾选状态及保存结果。

## 2. 组成

| 文件 | 作用 |
| --- | --- |
| `.github/workflows/macos-client.yml` | 仅在收到 `macos-*` 标签时构建、测试、打包并调用发布流程 |
| `.github/workflows/publish-release.yml` | 各平台共用的发布流程 |
| `scripts/release-manifest.py` | 校验 tag，更新 `latest.json` |
| `Client/scripts/package-client.sh` | 生成 macOS 安装包、校验文件和 `release.json` |
| `Client/Packages/FastwayKit/Sources/Updates/` | 从 GitHub 获取 `latest.json` |

## 3. 版本号

- 格式为 `<年月日>-<构建号>`，如 `20261231-2`。构建号从 1 开始，同一天再次发布时递增。
- 先比较日期，再按数值比较构建号，`20261231-20` 新于 `20261231-9`。
- tag 由平台前缀和版本号组成，如 `macos-20261231-2`。
- 版本号由 tag 在构建时写入应用，仓库中不保存。macOS 的 `CFBundleShortVersionString` 为 `20261231-2`，`CFBundleVersion` 为 `20261231.2`。
- 未指定版本的构建显示为“开发版本”，不自动检查更新。本地构建可用 `FASTWAY_VERSION=20261231-2` 指定版本。

## 4. 发布步骤

1. 确认待发布的提交已合并到 `main`，且检查全部通过。
2. 在该提交上创建并推送轻量 tag：

   ```sh
   git tag macos-20261231-2
   git push upstream macos-20261231-2
   ```

3. 在 Actions 中等待“Release macOS client”完成，核对 Release 页面的文件。

须使用轻量 tag。附注 tag 会记录创建者的姓名和邮箱。Release 由 `github-actions` 创建，说明由提交标题生成，不使用 GitHub 的自动说明，该功能会列出 PR 作者的账号。

Actions 的运行记录会公开推送 tag 的 GitHub 账号，无法隐藏。

## 5. 发布规则

- tag 指向的提交不在 `main` 中时，发布终止。
- 版本不高于该平台已发布的版本时，发布终止。
- 安装包内的版本与 tag 不一致时，发布终止。
- 已发布的 `latest.json` 无法识别时，发布终止，不覆盖原文件。
- 无法读取已发布的清单时，发布终止，避免丢失其他平台的条目。
- 更新说明列出该平台上一个已发布版本之后的提交，未发布成功的 tag 不计入。
- 发布流程逐个执行，避免多个平台同时修改 `latest.json`。

## 6. `latest.json`

固定地址为 `https://github.com/fastproxy/fastway/releases/latest/download/latest.json`。

```json
{
  "schema": 1,
  "platforms": {
    "macos": {
      "version": "20261231-2",
      "publishedAt": "2026-12-31T08:00:00Z",
      "minimumSystemVersion": "26.0",
      "notes": "https://github.com/fastproxy/fastway/releases/tag/macos-20261231-2",
      "assets": [
        {
          "architecture": "arm64",
          "kind": "dmg",
          "name": "Fastway-macos-20261231-2-arm64.dmg",
          "url": "https://github.com/fastproxy/fastway/releases/download/macos-20261231-2/Fastway-macos-20261231-2-arm64.dmg",
          "size": 26139006,
          "sha256": "…"
        }
      ]
    }
  }
}
```

- `platforms` 按平台划分。发布某个平台时仅替换该平台的条目，其他平台沿用上一份清单，下载地址仍指向各自的 Release。
- `assets` 为列表，可包含多个架构和安装包类型。`architecture` 为 `universal` 时适用于全部架构。
- 客户端仅读取所属平台的条目，忽略未知字段。新增平台和字段不影响已安装的版本。
- 仅在旧客户端无法继续读取时提高 `schema`。旧客户端遇到更高的 `schema` 会提示从 GitHub 下载。
- 手动创建的 Release 不得标记为 latest，否则固定地址失效。

## 7. 新增平台

1. 新建该平台的构建流程，在 `<平台>-*` tag 上触发。
2. 用 `scripts/release-manifest.py version` 从 tag 读取版本，写入应用。
3. 上传一个构建产物，包含安装包和 `release.json`：

   ```json
   {
     "platform": "windows",
     "version": "20270105-1",
     "minimumSystemVersion": "10.0.22631",
     "requirements": "Requires Windows 11 23H2 or later.",
     "assets": [
       { "file": "Fastway-windows-20270105-1-x64.msi", "architecture": "x64", "kind": "msi" }
     ]
   }
   ```

4. 以 `platform`、`title` 和 `artifact` 三个参数调用 `publish-release.yml`，并授予 `contents: write` 权限。

`platform` 仅可使用小写字母和数字。

## 8. 应用内更新检测

- 距上次成功检查满 24 小时后自动检查，应用未运行时推迟到下次启动。失败时每小时重试，不显示提示；清单的 `schema` 高于客户端支持的版本时，在“设置 → 高级”中提示从 GitHub 下载。
- 检查失败不影响已发现的新版本。
- 手动检查位于“Fastway → 检查更新…”和“设置 → 高级 → 软件更新”。
- 发现新版本时，主窗口左下角浮出更新提示条，菜单栏同时显示更新项。
- 点按提示条开始下载。点按关闭或开始下载后，当日不再显示提示条，以本地日期为准；次日重新显示，安装新版本后不再显示。菜单栏和设置中的更新信息不受影响。
- 关闭“自动检查更新”后不显示提示条。
- 系统版本低于 `minimumSystemVersion` 时不显示提示条，也不提供下载。
- “下载”在浏览器中打开安装包地址。应用不自动下载或替换自身，原因是安装包没有开发者签名，无法验证发布者。
- 替换应用前须完全退出 Fastway。运行模式为“退出后留在菜单栏”时，⌘Q 不结束应用，须在菜单栏图标的菜单中选择“退出 Fastway”。
- 清单中的链接须位于 `https://github.com/fastproxy/fastway/releases/`，且不含百分号编码和 `..`，否则视为无效。

### 8.1 网络请求

检查更新会访问 `github.com`，并由 GitHub 重定向到其文件服务器。请求使用 macOS 的代理设置，不含 Cookie、设备标识和当前版本号；GitHub 可获知来源 IP 地址。在“设置 → 高级”关闭“自动检查更新”后，仅在手动检查时访问。

## 9. 故障处理

| 现象 | 处理 |
| --- | --- |
| 发布因提交不在 `main` 而终止 | 删除该 tag，合并后使用新的构建号重新创建 |
| 发布因版本号终止 | 使用更高的日期或构建号 |
| 发布流程被取消 | 多个平台同时发布时，等待中的流程可能被取消。在 Actions 中重新运行 |
| 发布出错的版本 | 修复后以新的构建号发布，不替换已发布的文件 |
| 应用提示尚未发布 macOS 版本 | 固定地址不存在，或清单中没有 `macos` 条目。检查标记为 latest 的 Release 是否包含 `latest.json` |

## 10. 相关资料

- [macOS 客户端](macos-client.zh-CN.md)
- [第三方声明](../THIRD_PARTY.md)
