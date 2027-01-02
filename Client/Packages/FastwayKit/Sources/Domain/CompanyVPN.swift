import Foundation

public struct CompanyVPNSettings: Equatable, Sendable {
    public let gateway: String
    public let username: String
    public let group: String
    public let ca: String
    public let certificate: String
    public let routes: [String]

    public init(gateway: String, username: String, group: String, ca: String, certificate: String, routes: [String]) {
        self.gateway = gateway
        self.username = username
        self.group = group
        self.ca = ca
        self.certificate = certificate
        self.routes = routes
    }
}

public enum CompanyVPNState: Equatable, Sendable {
    case disconnected, connecting, connected, connectedNoDNS, stopping, failed, missing, invalid, timeout, networkChanged

    public var active: Bool {
        switch self {
        case .connecting, .connected, .connectedNoDNS, .stopping: true
        case .disconnected, .failed, .missing, .invalid, .timeout, .networkChanged: false
        }
    }
}

public enum CompanyVPNIssue: Error, Equatable, Sendable {
    case targets, targetsTooLong, invalidCharacters, gateway, certificates, passwords, loginTooLong
    case unreadable, writing, busy, command, unavailable
}
