import AppIntents
import Domain

enum RoutingModeOption: String, AppEnum {
    case rule, global, direct

    static let typeDisplayRepresentation: TypeDisplayRepresentation = "Routing Mode"
    static let caseDisplayRepresentations: [Self: DisplayRepresentation] = [
        .rule: DisplayRepresentation(title: "Rules", subtitle: "Routes by rule"),
        .global: DisplayRepresentation(title: "Global", subtitle: "Proxies everything"),
        .direct: DisplayRepresentation(title: "Direct", subtitle: "Bypasses the proxy")
    ]

    init(_ mode: RoutingMode) {
        self = switch mode {
        case .rule: .rule
        case .global: .global
        case .direct: .direct
        }
    }

    var mode: RoutingMode {
        switch self {
        case .rule: .rule
        case .global: .global
        case .direct: .direct
        }
    }
}

enum ConnectionMethodOption: String, AppEnum {
    case systemProxy, tunnel

    static let typeDisplayRepresentation: TypeDisplayRepresentation = "Connection Method"
    static let caseDisplayRepresentations: [Self: DisplayRepresentation] = [
        .systemProxy: "System Proxy", .tunnel: "TUN"
    ]

    init(_ transport: Transport) { self = transport == .tunnel ? .tunnel : .systemProxy }

    var transport: Transport { self == .tunnel ? .tunnel : .systemProxy }
}

enum PageOption: String, AppEnum {
    case overview, traffic, nodes, rules, privateServer, companyVPN

    static let typeDisplayRepresentation: TypeDisplayRepresentation = "Page"
    static let caseDisplayRepresentations: [Self: DisplayRepresentation] = [
        .overview: "Overview", .traffic: "Traffic", .nodes: "Nodes", .rules: "Rules", .privateServer: "Private Server",
        .companyVPN: "Company VPN"
    ]
}
