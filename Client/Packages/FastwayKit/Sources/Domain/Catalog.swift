import Foundation

public struct ProxyNode: Identifiable, Hashable, Sendable {
    public enum Latency: Hashable, Sendable {
        case measured(Int), timedOut, untested, unsupported, notApplicable
    }

    public let name: String
    public let label: NodeLabel
    public let kind: String
    public let network: String?
    public let protocolVersion: Int?
    public let latency: Latency
    public let isAvailable: Bool
    public let isBuiltIn: Bool
    public let engineID: UInt64?
    public let supportsUDP: Bool?
    public let isExcluded: Bool
    public private(set) var download: DownloadTest?

    public init(
        name: String, kind: String, network: String? = nil, protocolVersion: Int? = nil, latency: Latency,
        isAvailable: Bool = true, isBuiltIn: Bool = false, engineID: UInt64? = nil, supportsUDP: Bool? = nil,
        isExcluded: Bool = false
    ) {
        self.name = name
        self.label = NodeLabel(name)
        self.kind = kind
        self.network = network
        self.protocolVersion = protocolVersion
        self.latency = latency
        self.isAvailable = isAvailable
        self.isBuiltIn = isBuiltIn
        self.engineID = engineID
        self.supportsUDP = supportsUDP
        self.isExcluded = isExcluded
    }

    public var id: String { name }

    public var milliseconds: Int? {
        if case .measured(let value) = latency { value } else { nil }
    }

    public var latencyOrder: Int {
        switch latency {
        case .measured(let value): value
        case .timedOut: .max - 3
        case .untested: .max - 2
        case .notApplicable: .max - 1
        case .unsupported: .max
        }
    }

    public var protocolName: String {
        if isBuiltIn { return tr("Built-in") }
        let base = Self.protocolNames[kind] ?? (kind == "fastway-mtls" ? privateName : kind.uppercased())
        return protocolVersion.map { "\(base) v\($0)" } ?? base
    }

    public var transportName: String {
        guard let network else { return "—" }
        return Self.networkNames[network] ?? network
    }

    public var downloadOrder: Double {
        if case .measured(let rate) = download { -rate } else { .infinity }
    }

    public func tested(_ results: [UInt64: DownloadTest]) -> ProxyNode {
        guard let engineID, let result = results[engineID] else { return self }
        var node = self
        node.download = result
        return node
    }

    public var canTestDownload: Bool { isAvailable && engineID != nil && kind != "fastway-mtls" }

    public func matches(_ query: String) -> Bool {
        if query.isEmpty { return true }
        let fields = [name, label.region ?? "", kind, protocolName, network ?? "", network == nil ? "" : transportName]
        if fields.contains(where: { $0.localizedCaseInsensitiveContains(query) }) { return true }
        let isHysteria = kind == "hysteria2" || network == "hysteria2"
        return isHysteria && query.lowercased() == "hy2"
    }

    private var privateName: String {
        switch network {
        case "h2": "H2 mTLS"
        case "hysteria2": "Hysteria 2 mTLS"
        case "fwp-wg": "WireGuard mTLS"
        case "fwp-h3": "MASQUE mTLS"
        default: "Fastway mTLS"
        }
    }

    private static let protocolNames = [
        "ss": "Shadowsocks", "ssr": "ShadowsocksR", "trojan": "Trojan", "vmess": "VMess", "hysteria": "Hysteria",
        "hysteria2": "Hysteria 2", "anytls": "AnyTLS", "socks4a": "SOCKS4a", "snell": "Snell", "naive": "NaiveProxy",
        "mieru": "Mieru", "trust-tunnel": "TrustTunnel", "trusttunnel": "TrustTunnel", "tuic4": "TUIC v4", "h2-connect": "H2 CONNECT", "vless": "VLESS", "tuic": "TUIC",
        "wireguard": "WireGuard", "http": "HTTP", "socks5": "SOCKS5", "ssh": "SSH"
    ]

    private static let networkNames = [
        "ws": "WebSocket", "grpc": "gRPC", "h2": "HTTP/2", "http": "HTTP", "tcp": "TCP", "udp": "UDP", "quic": "QUIC",
        "hysteria2": "Hysteria 2", "fwp-wg": "WireGuard", "fwp-h3": "HTTP/3", "xhttp": "XHTTP", "httpupgrade": "HTTPUpgrade"
    ]
}

public struct NodeLabel: Hashable, Sendable {
    public let region: String?
    public let name: String

    public init(_ raw: String) {
        let indicators: ClosedRange<UInt32> = 0x1F1E6...0x1F1FF
        guard let flag = raw.first, flag.unicodeScalars.count == 2,
              flag.unicodeScalars.allSatisfy({ indicators.contains($0.value) }) else {
            region = nil
            name = raw
            return
        }
        let letters = String(String.UnicodeScalarView(flag.unicodeScalars.compactMap {
            UnicodeScalar($0.value - indicators.lowerBound + 65)
        }))
        let rest = raw.dropFirst().trimmingCharacters(in: .whitespaces)
        region = rest.isEmpty ? nil : letters
        name = rest.isEmpty ? letters : rest
    }
}

public struct ProxyGroup: Identifiable, Equatable, Sendable {
    public enum Selection: Sendable {
        case automatic, adaptive, pinned, manual, fallback
    }

    public let name: String
    public let kind: String
    public let current: String?
    public let pinned: String?
    public let canRemember: Bool
    public let website: String?
    public let bulk: String?
    public let isMultiplexed: Bool
    public let nodes: [ProxyNode]

    public init(
        name: String, kind: String, current: String?, pinned: String? = nil, website: String? = nil,
        bulk: String? = nil, isMultiplexed: Bool = false, canRemember: Bool = false, nodes: [ProxyNode]
    ) {
        self.name = name
        self.kind = kind
        self.current = current
        self.pinned = pinned
        self.canRemember = canRemember
        self.website = website
        self.bulk = bulk
        self.isMultiplexed = isMultiplexed
        self.nodes = nodes
    }

    public var id: String { name }
    public var currentNode: ProxyNode? { nodes.first { $0.name == current } }
    public var missingPinNotice: String? {
        guard let pinned, !nodes.contains(where: { $0.name == pinned }) else { return nil }
        return tr("Pinned Node Missing")
    }

    public var hasNoAdaptiveRoute: Bool {
        kind == "adaptive" && pinned == nil && (current == nil || current == "REJECT")
    }

    public var allowsAutomatic: Bool { kind != "select" || pinned != nil }
    public var separateWebsite: String? { pinned == nil && website != current ? website : nil }
    public var separateBulk: String? { pinned == nil && bulk != current ? bulk : nil }

    public var selection: Selection {
        if pinned != nil { return .pinned }
        return switch kind {
        case "select": .manual
        case "fallback": .fallback
        case "adaptive": .adaptive
        default: .automatic
        }
    }

    public var selectionTitle: String {
        switch selection {
        case .automatic: tr("Automatic")
        case .adaptive: tr("Adaptive")
        case .pinned: tr("Pinned")
        case .manual: tr("Manual")
        case .fallback: tr("Fallback")
        }
    }
}

public struct SubscriptionUsage: Equatable, Sendable {
    public let used: UInt64
    public let total: UInt64
    public let expires: Date?

    public init(used: UInt64, total: UInt64, expires: Date?) {
        self.used = used
        self.total = total
        self.expires = expires
    }

    public var remaining: UInt64 { total > used ? total - used : 0 }
    public var remainingFraction: Double { total == 0 ? 0 : Double(remaining) / Double(total) }
    public var usedFraction: Double { total == 0 ? 0 : min(1, Double(used) / Double(total)) }
}

public struct ProviderStatus: Identifiable, Equatable, Sendable {
    public let name: String
    public let nodeCount: Int
    public let skippedCount: Int
    public let usage: SubscriptionUsage?
    public let refreshMinutes: Int

    public init(name: String, nodeCount: Int, skippedCount: Int = 0, usage: SubscriptionUsage?, refreshMinutes: Int) {
        self.name = name
        self.nodeCount = nodeCount
        self.skippedCount = skippedCount
        self.usage = usage
        self.refreshMinutes = refreshMinutes
    }

    public var id: String { name }
}

public struct Catalog: Equatable, Sendable {
    public let groups: [ProxyGroup]
    public let providers: [ProviderStatus]
    public let standbyUntil: Date?

    public init(groups: [ProxyGroup], providers: [ProviderStatus], standbyUntil: Date? = nil) {
        self.groups = groups
        self.providers = providers
        self.standbyUntil = standbyUntil
    }

    public static let empty = Catalog(groups: [], providers: [])

    public var defaultGroup: ProxyGroup? { group(named: "AUTO") ?? groups.first }
    public func group(named name: String?) -> ProxyGroup? { groups.first { $0.name == name } }

    public var nodeHealth: (count: Int, available: Int, tested: Int, passed: Int) {
        var unique = Set<UInt64>(), available = Set<UInt64>(), tested = Set<UInt64>(), passed = Set<UInt64>()
        for group in groups {
            for node in group.nodes {
                guard let id = node.engineID else { continue }
                unique.insert(id)
                if node.isAvailable { available.insert(id) }
                switch node.latency {
                case .measured:
                    tested.insert(id)
                    passed.insert(id)
                case .timedOut: tested.insert(id)
                default: break
                }
            }
        }
        return (unique.count, available.count, tested.count, passed.count)
    }

    public var featuredGroups: [ProxyGroup] {
        guard let first = defaultGroup else { return [] }
        let others = groups.filter { $0.name != first.name }
        let second = others.first { $0.name.localizedCaseInsensitiveContains("OpenAI") } ?? others.first
        return [first] + (second.map { [$0] } ?? [])
    }
}

public enum SubscriptionPolicy: Sendable {
    case urlTest, adaptive
}

public enum SubscriptionChange: Sendable {
    case add(address: String, minutes: Int)
    case update(Subscription, address: String?, minutes: Int)
    case remove(Subscription)
    case policy(SubscriptionPolicy)
}

public struct Subscription: Identifiable, Equatable, Sendable {
    public let name: String
    public let address: String
    public let refreshMinutes: Int

    public let addGroup: String?
    public let canRemove: Bool
    public let autoPolicy: SubscriptionPolicy?

    public init(
        name: String, address: String, refreshMinutes: Int,
        addGroup: String? = nil, canRemove: Bool = false, autoPolicy: SubscriptionPolicy? = nil
    ) {
        self.name = name
        self.address = address
        self.refreshMinutes = refreshMinutes
        self.addGroup = addGroup
        self.canRemove = canRemove
        self.autoPolicy = autoPolicy
    }

    public var id: String { name }

    public static let refreshRange = 1...1440

    public static func title(for name: String) -> String {
        if name == "网络订阅" { return tr("Online Subscription") }
        guard let match = name.wholeMatch(of: /网络订阅 ([2-9]|[1-9][0-9]+)/) else { return name }
        return tr("Online Subscription \(String(match.1))")
    }

    public static func isValid(address: String) -> Bool {
        guard let parts = URLComponents(string: address), let scheme = parts.scheme?.lowercased() else { return false }
        return ["http", "https"].contains(scheme) && parts.host?.isEmpty == false
    }
}
