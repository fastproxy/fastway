import Foundation

public enum TunnelIssue: String, CaseIterable, Codable, Sendable, Error, LocalizedError {
    case coreExited, controllerFailed, recoveryHelperExited
    case helperExited, helperSignalled, serviceUnavailable
    case routeInstall, routeRead, routeMissing, routeConflict, registrationClosed
    case deviceRead, deviceWrite, packetLoop, leaseEnded, workerSignalled, workerExited
    case interfaceChanged, serviceChanged, gatewayChanged, dnsMissing, networkUnavailable
    case withdrawalTimeout, startupTimeout, probeFailed

    init(launcherStatus: Int32) {
        switch launcherStatus {
        case 18: self = .networkUnavailable
        case 19: self = .routeInstall
        case 20: self = .routeRead
        case 21: self = .routeMissing
        case 22: self = .routeConflict
        case 23: self = .registrationClosed
        case 24: self = .deviceRead
        case 25: self = .deviceWrite
        case 26: self = .packetLoop
        case 27: self = .coreExited
        case 28: self = .leaseEnded
        case 29: self = .workerSignalled
        case 30: self = .workerExited
        default: self = .helperExited
        }
    }

    public var errorDescription: String? { message }

    public var message: String {
        switch self {
        case .coreExited: "内核已退出"
        case .controllerFailed: "无法连接内核控制接口"
        case .recoveryHelperExited: "代理恢复助手已退出"
        case .helperExited: "TUN 连接助手已退出"
        case .helperSignalled: "TUN 连接助手被信号终止"
        case .serviceUnavailable: "TUN 服务不可用，请手动重新连接"
        case .routeInstall: "无法安装 TUN 路由"
        case .routeRead: "无法读取 TUN 路由"
        case .routeMissing: "TUN 路由已丢失"
        case .routeConflict: "TUN 路由冲突"
        case .registrationClosed: "TUN 与内核的注册连接已断开"
        case .deviceRead: "读取虚拟网卡失败"
        case .deviceWrite: "写入虚拟网卡失败"
        case .packetLoop: "TUN 数据包转发已停止"
        case .leaseEnded: "TUN 租约已结束"
        case .workerSignalled: "TUN 转发进程被信号终止"
        case .workerExited: "TUN 转发进程已退出"
        case .interfaceChanged: "物理网络接口已切换"
        case .serviceChanged: "物理网络服务已切换"
        case .gatewayChanged: "默认网关已变化"
        case .dnsMissing: "TUN 的 DNS 配置已丢失"
        case .networkUnavailable: "无法获取物理网络配置"
        case .withdrawalTimeout: "等待 TUN 释放路由和 DNS 超时"
        case .startupTimeout: "等待 TUN 创建虚拟网卡超时"
        case .probeFailed: "TUN 连通性检查失败"
        }
    }
}
