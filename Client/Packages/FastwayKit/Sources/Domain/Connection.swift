import Foundation

public enum ConnectionPhase: Equatable, Sendable {
    case disconnected, connecting, connected, switchingTransport, recoveringTunnel, disconnecting, needsRecovery

    public var isChanging: Bool {
        switch self {
        case .connecting, .switchingTransport, .recoveringTunnel, .disconnecting: true
        case .disconnected, .connected, .needsRecovery: false
        }
    }

    public static func recoveryProgress(_ attempt: Int, of limit: Int) -> String {
        tr("Recovery attempt \(attempt) of \(limit)")
    }

    public static var recoveryWarning: String {
        tr("Apps may connect directly until TUN recovers.")
    }

    public var isOnline: Bool { self == .connected || self == .switchingTransport }

    public var title: String {
        switch self {
        case .disconnected: tr("Not Connected")
        case .connecting: tr("Connecting…")
        case .connected: tr("Connected")
        case .switchingTransport: tr("Switching…")
        case .recoveringTunnel: tr("Recovering TUN…")
        case .disconnecting: tr("Disconnecting…")
        case .needsRecovery: tr("Needs Recovery")
        }
    }

    public func statusTitle(notice: SessionNotice?, standby: StandbyStatus?) -> String {
        switch self {
        case .disconnected where notice?.isConnectionFailure == true: return tr("Connection Failed")
        case .disconnected where notice?.isUnexpectedDisconnect == true: return tr("Connection Lost")
        case .needsRecovery: return tr("System Proxy Not Restored")
        case .connected:
            guard let standby, standby.state == .active else { return title }
            return standby.activeCount == 1
                ? tr("Connected · 1 connection on standby route")
                : tr("Connected · \(standby.activeCount) connections on standby route")
        default: return title
        }
    }

    public func actionTitle(notice: SessionNotice?) -> String {
        switch self {
        case .disconnected where notice?.isConnectionFailure == true: tr("Try Again")
        case .disconnected where notice?.isUnexpectedDisconnect == true: tr("Reconnect")
        case .disconnected: tr("Connect")
        case .connected: tr("Disconnect")
        case .recoveringTunnel: tr("Cancel Recovery")
        case .needsRecovery: tr("Restore System Proxy")
        case .connecting, .switchingTransport, .disconnecting: title
        }
    }
}

public enum Transport: String, CaseIterable, Sendable {
    case systemProxy, tunnel

    public static var methodHelp: String {
        tr("System Proxy works with proxy-aware apps. TUN routes TCP, UDP, and DNS and requires permission on first use.")
    }

    public var title: String {
        switch self {
        case .systemProxy: tr("System Proxy")
        case .tunnel: tr("TUN")
        }
    }
}

public enum RoutingMode: String, CaseIterable, Sendable {
    case rule, global, direct

    public var title: String {
        switch self {
        case .rule: tr("Rules")
        case .global: tr("Global")
        case .direct: tr("Direct")
        }
    }
}

public enum EngineHealth: Equatable, Sendable {
    case healthy, engineExited, recoveryLost, tunnelLost, proxyOverridden
}
