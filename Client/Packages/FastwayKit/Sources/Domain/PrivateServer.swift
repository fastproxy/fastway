import Foundation

public enum PrivateSelectionMode: String, CaseIterable, Sendable {
    case standard, manual, traffic, smart, fastest, latency, stable

    public var title: String {
        switch self {
        case .standard: tr("Default (H2)")
        case .manual: tr("Specific Protocol")
        case .traffic: tr("By Traffic Type")
        case .smart: tr("Smart")
        case .fastest: tr("Fastest")
        case .latency: tr("Lowest Latency")
        case .stable: tr("Most Stable")
        }
    }

    public var explanation: String {
        switch self {
        case .standard: tr("H2 first · Standby as configured")
        case .manual: tr("Selected protocol only · Standby off")
        case .traffic: tr("H2 for browsing and AI · WireGuard for video and downloads · Standby off")
        case .smart: tr("Throughput, latency and stability · Standby off")
        case .fastest: tr("Highest measured throughput · Standby off")
        case .latency: tr("Shortest time to first byte · Standby off")
        case .stable: tr("High success rate and low jitter · Standby off")
        }
    }
}

public struct PrivatePolicy: Equatable, Sendable {
    public let mode: PrivateSelectionMode
    public let protocolID: String?

    public init(mode: PrivateSelectionMode, protocolID: String?) {
        self.mode = mode
        self.protocolID = mode == .manual ? protocolID : nil
    }
}

public enum PrivateFailure: String, Sendable {
    case tcp, tls, quic, connect, unavailable, timeout, dns, https, response, transfer, cancelled, other

    public init(code: String) { self = Self(rawValue: code) ?? .other }

    public var title: String {
        switch self {
        case .tcp: tr("TCP Failed")
        case .tls: tr("TLS Failed")
        case .quic: tr("QUIC Failed")
        case .connect: tr("Target Failed")
        case .unavailable: tr("Unavailable")
        case .timeout: tr("Timed Out")
        case .dns: tr("DNS Failed")
        case .https: tr("HTTPS Failed")
        case .response: tr("Bad Response")
        case .transfer: tr("Transfer Failed")
        case .cancelled: tr("Canceled")
        case .other: tr("Failed")
        }
    }
}

public struct PrivateMeasurement: Equatable, Sendable, Identifiable {
    public let date: Date
    public let attempts: Int
    public let successes: Int
    public let reused: Int
    public let firstByteMilliseconds: Double?
    public let jitterMilliseconds: Double?
    public let downloadMbps: Double?
    public let uploadMbps: Double?
    public let failure: PrivateFailure?

    public init(
        date: Date, attempts: Int, successes: Int, reused: Int, firstByteMilliseconds: Double?,
        jitterMilliseconds: Double?, downloadMbps: Double?, uploadMbps: Double?, failure: PrivateFailure?
    ) {
        self.date = date
        self.attempts = attempts
        self.successes = successes
        self.reused = reused
        self.firstByteMilliseconds = firstByteMilliseconds
        self.jitterMilliseconds = jitterMilliseconds
        self.downloadMbps = downloadMbps
        self.uploadMbps = uploadMbps
        self.failure = failure
    }

    public var id: Date { date }
    public var isComplete: Bool { failure == nil && attempts > 0 && successes == attempts }
    public var successRate: Double? { attempts > 0 ? Double(successes) / Double(attempts) : nil }
    public var reuseRate: Double? { successes > 0 ? Double(reused) / Double(successes) : nil }
}

public struct PrivateProtocol: Identifiable, Equatable, Sendable {
    public let id: String
    public let name: String
    public let isMultiplexed: Bool
    public let udpPort: UInt16?
    public let attempts: Int
    public let successes: Int
    public let reused: Int
    public let lastFailure: PrivateFailure?
    public let history: [PrivateMeasurement]

    public init(
        id: String, name: String, isMultiplexed: Bool, attempts: Int, successes: Int, reused: Int,
        lastFailure: PrivateFailure?, history: [PrivateMeasurement], udpPort: UInt16? = nil
    ) {
        self.id = id
        self.name = name
        self.isMultiplexed = isMultiplexed
        self.udpPort = udpPort
        self.attempts = attempts
        self.successes = successes
        self.reused = reused
        self.lastFailure = lastFailure
        self.history = history
    }

    public var latest: PrivateMeasurement? { history.last }
}

public struct PrivateServerStatus: Equatable, Sendable {
    public let configuredID: String
    public let selectedID: String
    public let negotiatedID: String?
    public let trafficClass: String?
    public let mode: PrivateSelectionMode
    public let isRunning: Bool
    public let completed: Int
    public let total: Int
    public let protocols: [PrivateProtocol]

    public init(
        configuredID: String, selectedID: String, negotiatedID: String?, mode: PrivateSelectionMode, isRunning: Bool,
        completed: Int, total: Int, protocols: [PrivateProtocol], trafficClass: String? = nil
    ) {
        self.configuredID = configuredID
        self.selectedID = selectedID
        self.negotiatedID = negotiatedID
        self.trafficClass = trafficClass
        self.mode = mode
        self.isRunning = isRunning
        self.completed = completed
        self.total = total
        self.protocols = protocols
    }

    private static let pair = ["h2", "wireguard"]

    public var availableModes: [PrivateSelectionMode] {
        let paired = Self.pair.allSatisfy { id in protocols.contains { $0.id == id } }
        return PrivateSelectionMode.allCases.filter { $0 != .traffic || paired }
    }

    public func usesProtocol(_ id: String) -> Bool {
        mode == .traffic ? Self.pair.contains(id) : selectedID == id
    }

    public var routeName: String {
        mode == .traffic ? "H2 + WireGuard" : name(of: selectedID)
    }

    public var routeSummary: String {
        if mode == .traffic { return routeName }
        if selectedID != "wireguard" { return routeName + " · mTLS" }
        return selected?.udpPort.map { routeName + " · UDP \($0)" } ?? routeName
    }

    public var lastTrafficLabel: String? {
        guard mode == .traffic, negotiatedID != nil else { return nil }
        return switch trafficClass {
        case "general": tr("General")
        case "ai": "AI"
        case "video": tr("Video")
        case "download": tr("Download")
        case "learned": tr("Recent Large Transfer")
        default: nil
        }
    }

    public var policy: PrivatePolicy { PrivatePolicy(mode: mode, protocolID: selectedID) }
    public var selected: PrivateProtocol? { protocols.first { $0.id == selectedID } }
    public func name(of id: String) -> String { protocols.first { $0.id == id }?.name ?? id }
}

public enum PrivateServerRequest: Equatable, Sendable {
    case status, select(PrivatePolicy), compare([String]?), cancel, resetHistory
}
