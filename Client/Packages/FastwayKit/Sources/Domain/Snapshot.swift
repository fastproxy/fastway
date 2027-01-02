import Foundation

public struct StandbyStatus: Equatable, Sendable {
    public enum State: Sendable { case ready, active, expired, unavailable }

    public let state: State
    public let until: Date
    public let activeCount: Int

    public init(state: State, until: Date, activeCount: Int) {
        self.state = state
        self.until = until
        self.activeCount = activeCount
    }
}

public struct ConnectionQuality: Equatable, Sendable {
    public let successes: Int
    public let failures: Int
    public let standbyRecoveries: Int
    public let medianMilliseconds: Int?
    public let preconnectHits: Int
    public let tcpFailures: Int?
    public let tlsFailures: Int?
    public let quicFailures: Int?
    public let connectFailures: Int?
    public let backoffWaits: Int?

    public init(
        successes: Int, failures: Int, standbyRecoveries: Int, medianMilliseconds: Int?, preconnectHits: Int = 0,
        tcpFailures: Int? = nil, tlsFailures: Int? = nil, quicFailures: Int? = nil, connectFailures: Int? = nil,
        backoffWaits: Int? = nil
    ) {
        self.successes = successes
        self.failures = failures
        self.standbyRecoveries = standbyRecoveries
        self.medianMilliseconds = medianMilliseconds
        self.preconnectHits = preconnectHits
        self.tcpFailures = tcpFailures
        self.tlsFailures = tlsFailures
        self.quicFailures = quicFailures
        self.connectFailures = connectFailures
        self.backoffWaits = backoffWaits
    }

    public var attempts: Int { successes + failures + standbyRecoveries }
}

public struct TrafficCounters: Equatable, Sendable {
    public let uploaded: UInt64
    public let downloaded: UInt64
    public let activeConnections: Int

    public init(uploaded: UInt64, downloaded: UInt64, activeConnections: Int) {
        self.uploaded = uploaded
        self.downloaded = downloaded
        self.activeConnections = activeConnections
    }

    public static let zero = TrafficCounters(uploaded: 0, downloaded: 0, activeConnections: 0)
}

public struct EngineSnapshot: Sendable {
    public let mode: RoutingMode
    public let proxyPort: Int
    public let counters: TrafficCounters
    public let catalog: Catalog
    public let catalogRevision: UInt64
    public let rules: [String]
    public let rulesRevision: UInt64
    public let warning: EngineWarning?
    public let standby: StandbyStatus?
    public let quality: ConnectionQuality?

    public init(
        mode: RoutingMode, proxyPort: Int, counters: TrafficCounters, catalog: Catalog, catalogRevision: UInt64,
        rules: [String], rulesRevision: UInt64, warning: EngineWarning? = nil, standby: StandbyStatus? = nil,
        quality: ConnectionQuality? = nil
    ) {
        self.mode = mode
        self.proxyPort = proxyPort
        self.counters = counters
        self.catalog = catalog
        self.catalogRevision = catalogRevision
        self.rules = rules
        self.rulesRevision = rulesRevision
        self.warning = warning
        self.standby = standby
        self.quality = quality
    }

    public var supportsPrivateServer: Bool {
        guard quality != nil, catalog.providers.isEmpty, !catalog.groups.contains(where: { $0.kind == "adaptive" }) else { return false }
        return catalog.groups.contains { group in
            group.nodes.contains { $0.kind == "fastway-mtls" && $0.network == "h2" }
        }
    }
}

public enum EngineWarning: Equatable, Sendable {
    case globalGroupRemoved, pinnedNodeWouldDisappear, subscriptionRefreshFailed, ruleSetRefreshFailed, other(String)

    public var message: String {
        switch self {
        case .globalGroupRemoved: tr("Global group removed · Using default group")
        case .pinnedNodeWouldDisappear:
            tr("Refresh blocked · Pinned node missing from subscription")
        case .subscriptionRefreshFailed: tr("Refresh failed · Existing nodes kept")
        case .ruleSetRefreshFailed: tr("Rule set update failed · Existing rules kept")
        case .other(let text): text
        }
    }
}
