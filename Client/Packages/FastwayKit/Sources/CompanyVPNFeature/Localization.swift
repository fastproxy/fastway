import Domain
import Foundation

nonisolated func tr(_ key: String) -> String {
    Bundle.module.localizedString(forKey: key, value: nil, table: nil)
}

extension CompanyVPNState {
    public var displayTitle: String {
        switch self {
        case .disconnected: tr("Company VPN disconnected")
        case .connecting: tr("Connecting to Company VPN…")
        case .connected: tr("Company VPN connected")
        case .connectedNoDNS: tr("Company VPN connected without DNS")
        case .stopping: tr("Disconnecting Company VPN…")
        case .networkChanged: tr("Network changed. Sign in again.")
        case .missing, .invalid, .failed, .timeout: tr("Company VPN connection failed")
        }
    }

    var hint: String {
        switch self {
        case .disconnected: tr("Enter the passwords for this session. Fastway won’t save them.")
        case .connecting: tr("Waiting for the gateway to authenticate…")
        case .connected: tr("Disconnect Company VPN before switching methods. Fastway will stay connected.")
        case .connectedNoDNS: tr("The gateway supplied no IPv4 DNS. Only the listed IP ranges are available.")
        case .stopping: tr("Fastway will stay connected.")
        case .networkChanged: tr("The previous login ended. Enter your passwords and connect manually.")
        case .missing: tr("OpenConnect is missing. Run brew install openconnect in Terminal.")
        case .invalid: tr("Check your certificates, gateway address and login details.")
        case .timeout: tr("The connection timed out. Check the network and gateway, then try again.")
        case .failed: tr("Authentication failed or the gateway disconnected. Check your account and certificates.")
        }
    }
}

extension CompanyVPNIssue {
    var message: String {
        switch self {
        case .targets: tr("Enter 1 to 64 lowercase domain suffixes or IPv4 networks. Use network addresses with prefixes /1 to /32.")
        case .targetsTooLong: tr("The list of company destinations must fit in 4096 bytes.")
        case .invalidCharacters: tr("Remove line breaks and any spaces or tabs before the username or group.")
        case .gateway: tr("Use an HTTPS gateway with no credentials, query or fragment. A port and path are optional.")
        case .certificates: tr("Choose a PEM CA certificate and a P12 or PFX client certificate.")
        case .passwords: tr("Each password must fit in 512 bytes on one line. Remove leading spaces or tabs from the certificate password.")
        case .loginTooLong: tr("The login details are too long.")
        case .unreadable: tr("Fastway can’t read the Company VPN settings. Save them again or remove them.")
        case .writing: tr("Fastway couldn’t update the settings. Check file permissions.")
        case .busy: tr("The configuration is in use. Disconnect Fastway before editing.")
        case .command: tr("Fastway couldn’t send the command. Disconnect Fastway and reconnect.")
        case .unavailable: tr("Check your Fastway connection before signing in.")
        }
    }
}
