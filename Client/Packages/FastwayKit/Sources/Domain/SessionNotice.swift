import Foundation

public enum SessionNotice: Equatable, Sendable {
    case connectionFailed(ClientError)
    case operationFailed(ClientError)
    case refreshFailed(provider: String, error: ClientError)
    case recoveryFailed(ClientError)
    case engine(EngineWarning)
    case proxyOverridden
    case engineExited, recoveryLost, tunnelLost(TunnelFault?), engineUnresponsive
    case profileImported, subscriptionSaved(minutes: Int), subscriptionRefreshed
    case subscriptionRemoved, subscriptionPolicySaved

    public var isSuccess: Bool {
        switch self {
        case .profileImported, .subscriptionSaved, .subscriptionRefreshed, .subscriptionRemoved, .subscriptionPolicySaved: true
        default: false
        }
    }

    public var isConnectionFailure: Bool {
        if case .connectionFailed = self { true } else { false }
    }

    public var failedProxyCheck: Bool {
        self == .connectionFailed(.proxyUnreachable)
    }

    public var isUnexpectedDisconnect: Bool {
        switch self {
        case .engineExited, .recoveryLost, .tunnelLost, .engineUnresponsive: true
        default: false
        }
    }

    public var tunnelFault: TunnelFault? {
        switch self {
        case .engineExited: .coreExited
        case .recoveryLost: .recoveryHelperExited
        case .engineUnresponsive: .controllerFailed
        case .tunnelLost(let fault): fault
        default: nil
        }
    }

    public var message: String {
        switch self {
        case .connectionFailed(let error), .operationFailed(let error): error.message
        case .refreshFailed(let provider, _): tr("Refresh failed for \(Subscription.title(for: provider))")
        case .recoveryFailed(let error): tr("Couldn’t restore network settings · \(error.message)")
        case .engine(let warning): warning.message
        case .proxyOverridden: tr("Some traffic bypasses Fastway. System proxy changed by another app.")
        case .engineExited: tr("Fastway background process exited")
        case .recoveryLost: tr("Recovery helper exited · System proxy restored")
        case .tunnelLost(nil): tr("TUN stopped or the network changed")
        case .tunnelLost(let fault?): tr("TUN stopped: \(fault.message)")
        case .engineUnresponsive: tr("Engine unresponsive · System proxy restored")
        case .profileImported: tr("Configuration imported")
        case .subscriptionSaved: tr("Subscription saved")
        case .subscriptionRefreshed: tr("Subscription refreshed")
        case .subscriptionRemoved: tr("Subscription removed")
        case .subscriptionPolicySaved: tr("Routing policy saved")
        }
    }

    public var technicalDetail: String? {
        switch self {
        case .connectionFailed(let error), .operationFailed(let error), .recoveryFailed(let error): error.technicalDetail
        case .tunnelLost(let fault): fault?.technicalDetail
        case .refreshFailed(_, .proxyUnreachable): tr("Proxy can’t reach the internet")
        case .refreshFailed(_, let error): [error.message, error.technicalDetail].compactMap { $0 }.joined(separator: "\n")
        default: nil
        }
    }
}
