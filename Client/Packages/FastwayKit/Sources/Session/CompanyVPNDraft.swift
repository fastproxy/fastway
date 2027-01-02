public import Domain
import Foundation

public struct CompanyVPNDraft: Equatable {
    public var gateway: String
    public var username: String
    public var group: String
    public var ca: String
    public var certificate: String
    public var targets: String

    public init(_ settings: CompanyVPNSettings?) {
        gateway = settings?.gateway ?? ""
        username = settings?.username ?? ""
        group = settings?.group ?? ""
        ca = settings?.ca ?? ""
        certificate = settings?.certificate ?? ""
        targets = settings?.routes.joined(separator: ", ") ?? ""
    }

    public var settings: CompanyVPNSettings {
        let routes = targets.components(separatedBy: CharacterSet(charactersIn: ",，"))
            .map { $0.trimmingCharacters(in: .whitespaces) }
        return CompanyVPNSettings(gateway: gateway, username: username, group: group,
                                  ca: ca, certificate: certificate, routes: routes)
    }
}
