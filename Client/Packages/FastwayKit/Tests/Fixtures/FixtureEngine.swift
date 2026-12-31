public import Domain
public import Foundation

public enum FixtureScenario: String, Sendable {
    case connected, idle, connecting, failed, recovery, firstUse, privateServer, standby, lost, longNames
}

public final class FixtureEngine: EngineService {
    public var supportsTransportChanges = true
    public var automaticallyRecoverTunnel = true
    public var transportFailure: ClientError?
    public var tunnelNeedsAuthorization = false
    public var authorizationFailure: ClientError?
    public var authorizationDelay: Duration = .milliseconds(1)

    public func authorizeTunnel() async throws {
        try await Task.sleep(for: authorizationDelay)
        if let authorizationFailure { throw authorizationFailure }
        tunnelNeedsAuthorization = false
    }

    public var tunnelRecoveryFailures: [TunnelRecoveryFailure] = []
    public private(set) var tunnelRecoveryAttempts = 0
    public var recoveryDelay: Duration = .milliseconds(1)
    public private(set) var tunnelEvents: [TunnelEvent] = []

    public func recordTunnelEvent(_ event: TunnelEvent) { tunnelEvents.append(event) }
    public var tunnelFault: TunnelFault? { health == .tunnelLost ? .routeMissing : nil }
    public var tunnelLog: [TunnelLogEntry] = []
    public func confirmTunnelLoss() async -> TunnelFault? { tunnelFault }

    public func recoverTunnel(after delay: Duration, attempt: Int) async throws {
        tunnelRecoveryAttempts += 1
        try await Task.sleep(for: recoveryDelay)
        if !tunnelRecoveryFailures.isEmpty { throw tunnelRecoveryFailures.removeFirst() }
        if health == .tunnelLost { health = .healthy }
    }
    public private(set) var rememberedGroups: Set<String> = []
    public var hasRememberedSelections: Bool { !rememberedGroups.isEmpty }

    public func remember(node: String, in group: String, enabled: Bool) async throws {
        if enabled { rememberedGroups.insert(group) } else { rememberedGroups.remove(group) }
    }

    public func clearRememberedSelections() throws { rememberedGroups.removeAll() }

    public private(set) var profileName: String?
    public private(set) var requiresCleanup = false
    public private(set) var isRunning = false
    public private(set) var activeTransport: Transport = .systemProxy
    public var preferredTransport: Transport = .systemProxy
    public var health: EngineHealth = .healthy
    public var snapshotFailure: ClientError?
    public var connectFailure: ClientError?
    public var disconnectFailure: ClientError?
    public var connectDelay: Duration
    public var identity: [String]? = ["en0", "service", "192.0.2.1", "192.0.2.10"]
    public private(set) var privateRequests: [PrivateServerRequest] = []

    public let scenario: FixtureScenario
    public let dataDirectory = FileManager.default.temporaryDirectory
    public let defaultRefreshMinutes = 60
    private var mode: RoutingMode = .rule
    private var pins: [String: String]
    private var mediaGroup: String { scenario == .longNames ? "Streaming and International Media" : "OpenAI" }
    private var downloaded: UInt64 = 8_420_000_000
    private var uploaded: UInt64 = 612_000_000
    private var tick = 0.0
    private var revision: UInt64 = 1
    private var untested: Set<String> = []
    private var policy = PrivatePolicy(mode: .smart, protocolID: nil)
    private var isComparing = false
    private var completed = 0

    public init(_ scenario: FixtureScenario = .connected) {
        self.scenario = scenario
        pins = [:]
        connectDelay = scenario == .connecting ? .seconds(3600) : .milliseconds(20)
        profileName = scenario == .firstUse ? nil : "example.yaml"
        connectFailure = scenario == .failed ? .proxyUnreachable : nil
        requiresCleanup = scenario == .recovery
        pins[mediaGroup] = "🇸🇬 新加坡 01"
    }

    public func recover() throws {
        if scenario == .recovery { throw ClientError.networkPermissionDenied }
    }

    public func connect() async throws -> EngineSnapshot {
        try await Task.sleep(for: connectDelay)
        if let connectFailure { throw connectFailure }
        isRunning = true
        requiresCleanup = true
        activeTransport = preferredTransport
        return makeSnapshot()
    }

    public func disconnect() throws {
        if let disconnectFailure { throw disconnectFailure }
        isRunning = false
        requiresCleanup = false
        health = .healthy
    }

    public func setTransport(_ transport: Transport) async throws {
        try await Task.sleep(for: connectDelay)
        if let transportFailure { throw transportFailure }
        activeTransport = transport
    }

    public func snapshot() async throws -> EngineSnapshot {
        if let snapshotFailure { throw snapshotFailure }
        tick += 1
        if scenario == .lost, tick > 4 { health = .engineExited }
        let down = 11 + 3.2 * cos(tick / 7) + 0.7 * sin(tick * 1.3) - 5 * exp(-pow((tick.truncatingRemainder(dividingBy: 60) - 24) / 6, 2))
        let up = 1.8 + 0.5 * sin(tick / 3.4) + 0.25 * sin(tick * 1.1)
        downloaded += UInt64(down * 1_000_000)
        uploaded += UInt64(up * 1_000_000)
        return makeSnapshot()
    }

    public func setMode(_ mode: RoutingMode) async throws { self.mode = mode }

    public func select(node: String?, in group: String) async throws {
        pins[group] = node
        revision += 1
    }

    public func measure(node: String, in group: String) async throws { try await Task.sleep(for: .milliseconds(800)) }

    public func measure(group: String, progress: @escaping @MainActor @Sendable (Int, Int) -> Void) async throws {
        let names = Self.nodes.map(\.name)
        untested = Set(names)
        revision += 1
        for (index, name) in names.enumerated() {
            untested.remove(name)
            revision += 1
            progress(index + 1, names.count)
            try await Task.sleep(for: .milliseconds(600))
        }
    }

    public var importDelay = Duration.zero
    public var downloadFailure: ClientError?
    public var downloadRate = 6_250_000.0
    public func measureDownload(node: ProxyNode, in group: String) async throws -> Double {
        try await Task.sleep(for: .milliseconds(20))
        if let downloadFailure { throw downloadFailure }
        return downloadRate
    }

    public func importProfile(
        _ url: URL, script: URL?, confirm: @MainActor (ProfileImportPreview) -> Bool
    ) async throws {
        let preview = ProfileImportPreview(
            replacing: profileName, nodes: Self.nodes.count, groups: makeCatalog().groups.count,
            rules: Self.rules.count, warnings: []
        )
        try await Task.sleep(for: importDelay)
        guard confirm(preview) else { throw CancellationError() }
        profileName = url.lastPathComponent
    }

    public var savedProviders = ["example"]
    public var savedRefreshFailures: [String: ClientError] = [:]
    public private(set) var savedRefreshRequests: [String] = []

    public func subscriptions() async throws -> [Subscription] {
        guard profileName != nil, scenario != .privateServer, scenario != .standby else { return [] }
        return savedProviders.map { Subscription(name: $0, address: "https://provider.example/nodes.yaml", refreshMinutes: 60) }
    }

    public func savedCatalog() async throws -> Catalog { makeCatalog() }
    public func refreshSavedCatalog(provider: String) async throws -> Catalog {
        savedRefreshRequests.append(provider)
        if let failure = savedRefreshFailures[provider] { throw failure }
        return makeCatalog()
    }

    public func refresh(provider: String) async throws {
        try await Task.sleep(for: .seconds(1))
        if scenario == .longNames { throw ClientError.proxyUnreachable }
    }

    public func saveSubscription(address: String?, minutes: Int, provider: String?) async throws {
        profileName = "example.yaml"
    }

    public func networkIdentity() -> [String]? { identity }

    public func privateServer(_ request: PrivateServerRequest) async throws -> PrivateServerStatus {
        if request != .status { privateRequests.append(request) }
        switch request {
        case .select(let next): policy = next
        case .compare:
            isComparing = true
            completed = 0
        case .cancel: isComparing = false
        case .status where isComparing:
            completed += 1
            isComparing = completed < Self.protocols.count
        case .status, .resetHistory: break
        }
        return PrivateServerStatus(
            configuredID: "h2", selectedID: policy.protocolID ?? "hysteria2", negotiatedID: "hysteria2", mode: policy.mode,
            isRunning: isComparing, completed: completed, total: Self.protocols.count, protocols: Self.protocols
        )
    }

    private func makeSnapshot() -> EngineSnapshot {
        EngineSnapshot(
            mode: mode, proxyPort: 7890,
            counters: TrafficCounters(uploaded: uploaded, downloaded: downloaded, activeConnections: 18),
            catalog: makeCatalog(), catalogRevision: revision, rules: Self.rules, rulesRevision: 1,
            standby: scenario == .standby
                ? StandbyStatus(state: .active, until: .now + 86_400 * 3, activeCount: 4) : nil,
            quality: ConnectionQuality(successes: 62, failures: 2, standbyRecoveries: 0, medianMilliseconds: 38)
        )
    }

    private func makeCatalog() -> Catalog {
        if scenario == .privateServer {
            let node = ProxyNode(name: "203.0.113.10:443", kind: "fastway-mtls", network: "h2", latency: .measured(74), engineID: 1)
            return Catalog(groups: [ProxyGroup(name: "AUTO", kind: "select", current: node.name, nodes: [node])], providers: [])
        }
        let nodes = (scenario == .longNames ? Self.longNodes : Self.nodes).map { node in
            untested.contains(node.name)
                ? ProxyNode(name: node.name, kind: node.kind, network: node.network, latency: .untested, engineID: node.engineID) : node
        }
        let auto = ProxyGroup(name: "AUTO", kind: "url-test", current: pins["AUTO"] ?? nodes[0].name, pinned: pins["AUTO"], nodes: nodes)
        let openAI = ProxyGroup(
            name: mediaGroup, kind: "url-test", current: pins[mediaGroup] ?? nodes[4].name, pinned: pins[mediaGroup], nodes: nodes
        )
        let usage = SubscriptionUsage(used: 184_000_000_000, total: 500_000_000_000, expires: Date(timeIntervalSince1970: 1_805_300_000))
        return Catalog(
            groups: [auto, openAI],
            providers: [ProviderStatus(name: "example", nodeCount: nodes.count, usage: usage, refreshMinutes: 60)],
            standbyUntil: scenario == .standby ? .now + 86_400 * 3 : nil
        )
    }
}
