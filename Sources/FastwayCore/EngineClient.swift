import Foundation

public enum RoutingMode: String, Codable, CaseIterable, Sendable {
    case rule, global, direct

    public var title: String {
        switch self {
        case .rule: "规则"
        case .global: "全局"
        case .direct: "直连"
        }
    }
}

public struct SubscriptionCatalog: Decodable, Sendable {
    public let groups: [EngineSnapshot.Group]
    public let providers: [EngineSnapshot.Provider]
    public let standbyUntil: UInt64?

    public var defaultGroup: EngineSnapshot.Group? { groups.first { $0.name == "AUTO" } ?? groups.first }
}

public struct EngineSnapshot: Decodable, Sendable {
    public struct Quality: Decodable, Sendable {
        public let successes: Int
        public let failures: Int
        public let standbyRecoveries: Int
        public let preconnectHits: Int
        public let medianDialMs: UInt64?
        public let tcpFailures: Int?
        public let tlsFailures: Int?
        public let quicFailures: Int?
        public let connectFailures: Int?
        public let backoffWaits: Int?
    }

    public struct Standby: Decodable, Sendable {
        public enum State: String, Decodable, Sendable {
            case ready, active, expired, unavailable
        }

        public let state: State
        public let until: UInt64
        public let activeCount: Int
    }

    public struct Group: Decodable, Sendable {
        public let name: String
        public let kind: String
        public let current: String?
        public let bulkCurrent: String?
        public let fixed: String?
        public let fixedIdentity: String?
        public let website: String?
        public let multiplexed: Bool?
        public let nodes: [Node]

        public var allowsAutomatic: Bool { kind != "select" || fixed != nil }
        public var usesSeparateWebsite: Bool { fixed == nil && website != nil && website != current }
    }

    public struct Node: Decodable, Sendable, Equatable {
        public let nodeId: UInt64?
        public let protocolVersion: Int?
        public let udp: Bool?
        public let network: String?
        public let name: String
        public let kind: String
        public let delay: UInt64?
        public let tested: Bool
        public let available: Bool
        public let excluded: Bool?
    }

    public struct Provider: Decodable, Sendable {
        public struct Usage: Decodable, Sendable {
            public let upload: UInt64
            public let download: UInt64
            public let total: UInt64
            public let expire: UInt64

            public var used: UInt64 {
                let (bytes, overflow) = upload.addingReportingOverflow(download)
                return overflow ? .max : bytes
            }

            private enum CodingKeys: String, CodingKey {
                case upload = "Upload", download = "Download", total = "Total", expire = "Expire"
            }
        }

        public let name: String
        public let nodes: Int
        public let skipped: Int?
        public let usage: Usage?
        public let refreshSeconds: UInt64
    }

    public let mode: RoutingMode
    public let proxyPort: UInt16
    public let uploadTotal: UInt64
    public let downloadTotal: UInt64
    public let activeCount: Int
    public let groups: [Group]
    public let providers: [Provider]
    public let unsupportedCount: Int
    public let rules: [String]
    public let catalogRevision: UInt64
    public let rulesRevision: UInt64
    public let warning: String?
    public let standby: Standby?
    public let quality: Quality?
    public let companyVPN: CompanyVPNStatus?
    public let companyVPNRevision: UInt64?

    private enum Keys: String, CodingKey {
        case mode, proxyPort, uploadTotal, downloadTotal, activeCount, groups, providers
        case unsupportedCount, rules, catalogRevision, rulesRevision, warning, standby, quality
        case companyVPN, companyVPNRevision
    }

    private static let previous = CodingUserInfoKey(rawValue: "Fastway.previousSnapshot")!

    public init(from decoder: Decoder) throws {
        let data = try decoder.container(keyedBy: Keys.self)
        mode = try data.decode(RoutingMode.self, forKey: .mode)
        proxyPort = try data.decode(UInt16.self, forKey: .proxyPort)
        uploadTotal = try data.decode(UInt64.self, forKey: .uploadTotal)
        downloadTotal = try data.decode(UInt64.self, forKey: .downloadTotal)
        activeCount = try data.decode(Int.self, forKey: .activeCount)
        catalogRevision = try data.decode(UInt64.self, forKey: .catalogRevision)
        rulesRevision = try data.decode(UInt64.self, forKey: .rulesRevision)
        warning = try data.decodeIfPresent(String.self, forKey: .warning)
        standby = try data.decodeIfPresent(Standby.self, forKey: .standby)
        quality = try data.decodeIfPresent(Quality.self, forKey: .quality)
        companyVPN = try data.decodeIfPresent(CompanyVPNStatus.self, forKey: .companyVPN)
        companyVPNRevision = try data.decodeIfPresent(UInt64.self, forKey: .companyVPNRevision)

        let previous = decoder.userInfo[Self.previous] as? Self
        if let previous, previous.catalogRevision == catalogRevision {
            groups = previous.groups
            providers = previous.providers
            unsupportedCount = previous.unsupportedCount
        } else {
            groups = try data.decode([Group].self, forKey: .groups)
            providers = try data.decode([Provider].self, forKey: .providers)
            unsupportedCount = try data.decode(Int.self, forKey: .unsupportedCount)
        }
        if let previous, previous.rulesRevision == rulesRevision {
            rules = previous.rules
        } else {
            rules = try data.decode([String].self, forKey: .rules)
        }
    }

    static func decode(_ data: Data, since snapshot: Self?) throws -> Self {
        let decoder = JSONDecoder()
        decoder.userInfo[previous] = snapshot
        return try decoder.decode(Self.self, from: data)
    }

    public var catalog: SubscriptionCatalog {
        SubscriptionCatalog(groups: groups, providers: providers, standbyUntil: standby?.until)
    }
    public var defaultGroup: Group? { catalog.defaultGroup }
}

public struct EngineClient: Sendable {
    private struct Choice: Encodable { let name: String }
    private struct ModeChange: Encodable { let mode: RoutingMode }
    private struct Probe: Decodable { let delay: UInt64? }

    private let session: URLSession
    private let port: UInt16
    private let secret: String

    init(port: UInt16, secret: String) {
        self.port = port
        self.secret = secret
        let configuration = URLSessionConfiguration.ephemeral
        configuration.connectionProxyDictionary = [
            "HTTPEnable": false, "HTTPSEnable": false, "SOCKSEnable": false,
            "ProxyAutoConfigEnable": false, "ProxyAutoDiscoveryEnable": false
        ]
        configuration.timeoutIntervalForRequest = 5
        configuration.timeoutIntervalForResource = 120
        session = URLSession(configuration: configuration, delegate: LocalOnlyDelegate(), delegateQueue: nil)
    }

    func close() { session.invalidateAndCancel() }

    public func snapshot(since previous: EngineSnapshot? = nil) async throws -> EngineSnapshot {
        let query = previous.map {
            [URLQueryItem(name: "catalog", value: String($0.catalogRevision)),
             URLQueryItem(name: "rules", value: String($0.rulesRevision))]
        }
        let data = try await request([previous == nil ? "status" : "updates"], query: query)
        return try EngineSnapshot.decode(data, since: previous)
    }

    public func choose(_ node: String?, group: String) async throws {
        let path = ["groups", group, "selection"]
        if let node {
            _ = try await request(path, method: "PUT", data: JSONEncoder().encode(Choice(name: node)))
        } else {
            _ = try await request(path, method: "DELETE")
        }
    }

    func restore(_ selections: [String: SavedSelection]) async throws {
        _ = try await request(["selections", "restore"], method: "PUT", data: JSONEncoder().encode(selections))
    }

    func bindSelection(in group: String, identity: String, remember: Bool) async throws {
        struct Binding: Encodable { let identity: String; let remember: Bool }
        let body = try JSONEncoder().encode(Binding(identity: identity, remember: remember))
        _ = try await request(["groups", group, "selection"], method: "PATCH", data: body)
    }

    func setEgress(_ tunnel: TunnelNetwork?) async throws {
        if let tunnel {
            struct Network: Encodable { let interface: String; let servers: [String] }
            let body = try JSONEncoder().encode(Network(interface: tunnel.interface, servers: tunnel.servers))
            _ = try await request(["egress"], method: "PUT", data: body)
        } else {
            _ = try await request(["egress"], method: "DELETE")
        }
    }

    public func setMode(_ mode: RoutingMode) async throws {
        _ = try await request(["mode"], method: "PATCH", data: JSONEncoder().encode(ModeChange(mode: mode)))
    }

    public func privateTransports(_ action: PrivateTransports.Request) async throws -> PrivateTransports {
        let path = ["private", "transports"]
        let data: Data
        switch action {
        case .status:
            data = try await request(path)
        case .select(let policy):
            data = try await request(path, method: "PUT", data: JSONEncoder().encode(policy))
        case .compare(let protocols):
            struct Comparison: Encodable { let protocols: [String]? }
            let body = try JSONEncoder().encode(Comparison(protocols: protocols))
            data = try await request(path + ["compare"], method: "POST", data: body)
        case .cancel:
            data = try await request(path + ["compare"], method: "DELETE")
        case .resetHistory:
            data = try await request(path + ["history"], method: "DELETE")
        }
        return try JSONDecoder().decode(PrivateTransports.self, from: data)
    }

    public func probe(node: String, group: String) async throws -> UInt64? {
        let response = try await request(["groups", group, "nodes", node, "probe"], method: "PUT", timeout: 25)
        return try JSONDecoder().decode(Probe.self, from: response).delay
    }

    public func measureDownload(node: String, group: String, id: UInt64) async throws -> Double {
        struct Measurement: Decodable { let mbps: Double }
        let path = ["groups", group, "nodes", node, "download"]
        let response = try await request(path, method: "POST", data: JSONEncoder().encode(["nodeId": id]), timeout: 18)
        return try JSONDecoder().decode(Measurement.self, from: response).mbps / 8
    }

    private struct Job: Decodable {
        let id: UInt64
        let completed: Int
        let total: Int
        let done: Bool
        let cancelled: Bool
    }

    public func probe(group: String, progress: @MainActor @Sendable (Int, Int) -> Void = { _, _ in }) async throws {
        let response = try await request(["groups", group, "probe"], method: "POST")
        var job = try JSONDecoder().decode(Job.self, from: response)
        let path = ["probes", String(job.id)]
        do {
            while !job.done && !job.cancelled {
                await progress(job.completed, job.total)
                try await Task.sleep(for: .milliseconds(400))
                let update = try await request(path)
                job = try JSONDecoder().decode(Job.self, from: update)
            }
            if job.cancelled { throw CancellationError() }
        } catch {
            // The caller's task may already be cancelled. Use a separate task
            // to stop the server-side job, leaving shared automatic probes intact.
            _ = try? await Task.detached { try await self.request(path, method: "DELETE") }.value
            throw error
        }
    }

    public func refresh(provider: String) async throws {
        _ = try await request(["subscriptions", provider], method: "PUT", timeout: 30)
    }

    private func request(
        _ path: [String], method: String = "GET", data: Data? = nil, timeout: TimeInterval = 5, query: [URLQueryItem]? = nil
    ) async throws -> Data {
        let safe = CharacterSet(charactersIn: "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-_~")
        var parts = URLComponents()
        parts.scheme = "http"
        parts.host = "127.0.0.1"
        parts.port = Int(port)
        parts.queryItems = query
        parts.percentEncodedPath = "/" + path.map { $0.addingPercentEncoding(withAllowedCharacters: safe) ?? "" }.joined(separator: "/")
        guard let url = parts.url else { throw URLError(.badURL) }
        var request = URLRequest(url: url, timeoutInterval: timeout)
        request.httpMethod = method
        request.setValue("Bearer \(secret)", forHTTPHeaderField: "Authorization")
        if let data {
            request.httpBody = data
            request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        }
        let (responseData, response) = try await session.data(for: request)
        let status = (response as? HTTPURLResponse)?.statusCode ?? 0
        guard (200..<300).contains(status) else { throw FastwayError.controller(status) }
        return responseData
    }
}

private final class LocalOnlyDelegate: NSObject, URLSessionTaskDelegate {
    func urlSession(
        _ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
        newRequest request: URLRequest, completionHandler: @escaping @Sendable (URLRequest?) -> Void
    ) {
        completionHandler(nil)
    }
}
