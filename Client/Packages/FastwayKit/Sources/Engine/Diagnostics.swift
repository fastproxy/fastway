import Domain
import FastwayCore
import Foundation

extension ClientError {
    nonisolated static func rejection(_ reason: String) -> ClientError {
        reason == "配置文件超过 20 MB。" ? .profileTooLarge : .profileRejected(ProfileIssue(reason: reason))
    }
}

extension ProfileIssue {
    nonisolated init(reason: String) {
        if let known = Self.known[reason] {
            self = known
        } else if let match = reason.wholeMatch(of: /第 ([0-9]+) 行格式或字段值无效。.*/), let line = Int(match.1) {
            self = .invalidLine(line)
        } else if let match = reason.wholeMatch(of: /请在第 ([0-9]+) 条 IP 规则末尾添加 no-resolve.*/), let rule = Int(match.1) {
            self = .missingNoResolve(rule: rule)
        } else if let match = reason.wholeMatch(of: /第 ([0-9]+) 条规则(.*)/), let rule = Int(match.1) {
            self = if match.2.hasPrefix("无效") {
                .invalidRule(rule)
            } else if match.2.hasPrefix("找不到 RULE-SET") {
                .missingRuleSet(rule: rule)
            } else if match.2.hasPrefix("使规则集索引") {
                .ruleSetTooLarge(rule: rule)
            } else {
                .unreadableRuleData(rule: rule)
            }
        } else {
            self = .other(reason)
        }
    }

    nonisolated static let known: [String: ProfileIssue] = [
        "请选择可读取的本地文件。": .unreadableFile,
        "无法读取或保存配置，请检查文件权限和可用磁盘空间。": .storage,
        "缺少脚本组件，请重新安装应用。": .component,
        "无法验证配置，请检查文件格式和内核版本。": .verification,
        "配置验证超时。": .timedOut,
        "无法转换配置。请检查 YAML 或 JSON 格式。私人身份和备用配置不支持脚本。": .conversion,
        "请选择本地 YAML 或 JSON 配置和 .js 脚本。": .scriptFileType,
        "脚本超过 1 MB。": .scriptTooLarge,
        "请选择不超过 1 MB 的 UTF-8 脚本。": .scriptEncoding,
        "无法隔离脚本，已中止。": .scriptIsolation,
        "脚本加载失败，请检查语法和顶层代码。": .scriptSyntax,
        "脚本需要定义 main(config, profileName) 函数。": .scriptMissingMain,
        "脚本执行出错，请检查 main 函数。": .scriptFailed,
        "main 必须返回可序列化的配置对象。": .scriptResult,
        "脚本超出内存限制或生成的配置超过 20 MB。": .scriptMemory,
        "脚本超时或意外退出。": .scriptTimedOut,
        "脚本仅可调整分流规则和策略组。请保留节点、数据源、探测地址、运行模式和私人身份设置。": .scriptScope,
        "跳过不可用的首选节点会改为 DIRECT 直连。请修正节点，或把要使用的策略明确放在首位。": .unavailableFirstChoice,
        "规则或策略组引用了未知目标，请核对节点和组名。": .unknownTarget,
        "策略组仅支持 select、url-test、fallback 和 adaptive。": .groupType,
        "节点或策略组重名，请先改成不同的名称。": .duplicateName,
        "策略组循环引用或嵌套过深。": .cyclicGroups,
        "缺少可用节点。请检查 proxies、proxy-providers 以及节点协议和参数。": .missingNodes,
        "私人节点地址或本机设备身份无效。": .privateIdentity,
        "隐私模式只支持手动 select 组，请关闭预连接和自动复用设置。": .privacyNode,
        "该私人传输方式只支持单个本地节点，请移除订阅和备用线路。": .singlePrivateNode,
        "自适应策略组不能嵌套，也不能用作其他组的备用策略。": .nestedAdaptive,
        "自适应组只能包含节点和订阅源。空组回退仅支持 REJECT。": .adaptiveMembers,
        "请把私人网关与普通节点或订阅分到不同的自适应组，再用规则分流。": .mixedAdaptive,
        "自适应组与单网关专用策略不兼容。请检查隐私模式、私人 Hysteria 2、备用线路和监听端口。": .adaptiveConflict,
        "辅助传输需要已配对的私人网关。请将 x-fastway-transport-port 设为与主端口不同的监听端口。": .auxiliaryTransport,
        "规则集来源超过 64 个，请合并列表。": .tooManyRuleSets,
        "远程规则集需要 HTTPS 地址，仅本机回环地址允许 HTTP。": .ruleSetAddress,
        "规则集合无效。请检查类型、格式和相对路径。": .invalidRuleSet,
        "规则引用了不存在的 rule-providers 名称。": .unknownRuleSet,
        "无法读取规则数据。请检查配置目录中的 GEOIP、GEOSITE 和规则集合文件。": .ruleData,
        "配置无法加载。请检查本地文件、规则、策略组和节点参数。": .unloadable
    ]
}

extension TunnelFault {
    nonisolated init(_ issue: TunnelIssue) {
        self = switch issue {
        case .coreExited: .coreExited
        case .controllerFailed: .controllerFailed
        case .recoveryHelperExited: .recoveryHelperExited
        case .helperExited: .helperExited
        case .helperSignalled: .helperSignalled
        case .serviceUnavailable: .serviceUnavailable
        case .routeInstall: .routeInstall
        case .routeRead: .routeRead
        case .routeMissing: .routeMissing
        case .routeConflict: .routeConflict
        case .registrationClosed: .registrationClosed
        case .deviceRead: .deviceRead
        case .deviceWrite: .deviceWrite
        case .packetLoop: .packetLoop
        case .leaseEnded: .leaseEnded
        case .workerSignalled: .workerSignalled
        case .workerExited: .workerExited
        case .interfaceChanged: .interfaceChanged
        case .serviceChanged: .serviceChanged
        case .gatewayChanged: .gatewayChanged
        case .dnsMissing: .dnsMissing
        case .networkUnavailable: .networkUnavailable
        case .withdrawalTimeout: .withdrawalTimeout
        case .startupTimeout: .startupTimeout
        case .probeFailed: .probeFailed
        }
    }

    nonisolated init(detail: String) {
        self = if let known = Self.known[detail] {
            known
        } else if let match = detail.wholeMatch(of: /虚拟网卡已建立，HTTPS 检查失败（(.*)）。/) {
            .connectivity(String(match.1).replacing("，", with: ", "))
        } else if detail.hasPrefix("无法安装 TUN 服务。") {
            .installation(String(detail.dropFirst("无法安装 TUN 服务。".count)))
        } else {
            .other(detail)
        }
    }

    nonisolated static let known: [String: TunnelFault] = [
        "当前连接无法切换。": .switchUnavailable,
        "等待首次安装授权超时。": .authorizationTimeout,
        "无法确定物理网络接口。": .interfaceUnknown,
        "无法读取物理网络的 DNS 服务器。": .dnsUnreadable,
        "无法读取物理接口的默认网关。": .gatewayUnreadable
    ]
}

extension TunnelLogEntry {
    init(id: Int, _ record: TunnelRecord) {
        let event: Event = switch record.event {
        case .lost(let reason): .lost(TunnelFault(reason))
        case .retry(let attempt): .retry(attempt)
        case .failed(let attempt, let reason): .failed(attempt, TunnelFault(reason))
        case .recovered(let attempt): .recovered(attempt)
        case .stopped(let reason): .stopped(TunnelFault(reason))
        case .exhausted: .exhausted
        case .disabled: .disabled
        case .cancelled: .cancelled
        case .disconnected: .disconnected
        case .switchedToProxy: .switchedToProxy
        case .quit: .quit
        case .cleanupFailed: .cleanupFailed
        }
        self.init(id: id, date: record.time, event: event)
    }
}
