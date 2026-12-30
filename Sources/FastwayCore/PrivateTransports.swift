import Foundation

public struct PrivateTransports: Decodable, Equatable, Sendable {
    public enum Mode: String, Codable, CaseIterable, Sendable {
        case `default`, manual, traffic, smart, fastest, latency, stable
    }

    public struct Policy: Encodable, Equatable, Sendable {
        public let mode: Mode
        public let `protocol`: String?

        public init(mode: Mode, transport: String) {
            self.mode = mode
            self.protocol = mode == .manual ? transport : nil
        }
    }

    public enum Request: Equatable, Sendable {
        case status
        case select(Policy)
        case compare([String]?)
        case cancel
        case resetHistory
    }

    public struct Row: Decodable, Equatable, Sendable {
        public let id: String
        public let label: String
        public let multiplexed: Bool
        public let udpPort: UInt16?
        public let attempts: Int
        public let successes: Int
        public let reused: Int
        public let lastFailure: String?
        public let history: [Sample]
    }

    public struct Sample: Decodable, Equatable, Sendable {
        public let at: TimeInterval
        public let attempts: Int
        public let successes: Int
        public let ttfbMs: Double?
        public let jitterMs: Double?
        public let downloadMbps: Double?
        public let uploadMbps: Double?
        public let reused: Int
        public let failure: String?
    }

    public let configured: String
    public let selected: String
    public let negotiated: String?
    public let trafficClass: String?
    public let mode: Mode
    public let running: Bool
    public let completed: Int
    public let total: Int
    public let rows: [Row]

    public var policy: Policy { Policy(mode: mode, transport: selected) }
    public var selectedRow: Row? { rows.first { $0.id == selected } }
    public var selectedName: String { selectedRow?.label ?? selected }
    public var negotiatedName: String? {
        negotiated.map { id in rows.first { $0.id == id }?.label ?? id }
    }
}
