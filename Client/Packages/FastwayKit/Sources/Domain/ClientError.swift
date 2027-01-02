import Foundation

public enum ClientError: Error, Equatable, Sendable {
    case invalidProfile, profileTooLarge, missingProfile, missingEngine, subscriptionUnreadable, subscriptionRefreshFailed
    case invalidSubscription, engineStartFailed, tunnelAuthorizationRequired, tunnelAuthorizationCancelled, tunnelFailed(TunnelFault), requestFailed(Int)
    case noNetworkService, networkPermissionDenied, networkConfigurationFailed(Int), anotherInstanceRunning
    case savedSelectionUnavailable, savedSelectionLimit, profileRejected(ProfileIssue), subscriptionExists
    case subscriptionEditFailed
    case companyVPNConfiguration, proxyUnreachable, proxyOverridden, tunnelWithdrawalTimeout, unknown(String)

    public var message: String {
        switch self {
        case .invalidProfile: tr("No usable nodes or unsupported configuration fields")
        case .companyVPNConfiguration: tr("Review your settings on the Company VPN page.")
        case .profileRejected(let issue): issue.message
        case .subscriptionExists: tr("This subscription address is already in use.")
        case .subscriptionEditFailed: tr("Couldn’t change the subscription. Edit custom groups in YAML.")
        case .profileTooLarge: tr("Configuration exceeds 20 MB")
        case .missingProfile: tr("No configuration")
        case .missingEngine: tr("Fastway engine missing. Reinstall Fastway.")
        case .subscriptionUnreadable: tr("Couldn’t read the saved subscription")
        case .subscriptionRefreshFailed:
            tr("Refresh failed · Existing nodes kept")
        case .invalidSubscription: tr("Invalid subscription address or refresh interval")
        case .engineStartFailed: tr("Couldn’t start the Fastway engine")
        case .tunnelAuthorizationRequired: tr("Authorize TUN in Fastway to continue")
        case .tunnelAuthorizationCancelled: tr("TUN authorization canceled")
        case .tunnelFailed: tr("Couldn’t start TUN")
        case .tunnelWithdrawalTimeout: tr("Timed out waiting for TUN routes and DNS to be removed")
        case .requestFailed: tr("Request rejected by the Fastway engine")
        case .noNetworkService: tr("No active Wi-Fi or Ethernet service")
        case .networkPermissionDenied: tr("macOS denied permission to change the system proxy")
        case .networkConfigurationFailed: tr("Couldn’t update the system proxy")
        case .anotherInstanceRunning: tr("Configuration in use by another Fastway instance")
        case .savedSelectionUnavailable: tr("Saved node unavailable. Clear saved selections to reconnect.")
        case .savedSelectionLimit: tr("Too many saved nodes")
        case .proxyUnreachable:
            tr("Proxy can’t reach the internet · System proxy not enabled")
        case .proxyOverridden:
            tr("System proxy didn’t switch to Fastway")
        case .unknown: tr("Operation failed")
        }
    }

    public var technicalDetail: String? {
        switch self {
        case .tunnelFailed(let fault): fault.description
        case .profileRejected(let issue): issue.technicalDetail
        case .unknown(let detail): detail.isEmpty ? nil : detail
        case .requestFailed(let status): "HTTP \(status)"
        case .networkConfigurationFailed(let code): "SCError \(code)"
        default: nil
        }
    }
}
