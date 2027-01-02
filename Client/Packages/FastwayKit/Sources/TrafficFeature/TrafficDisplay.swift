import Domain
import Foundation
public import Observation
public import Session

@Observable
public final class TrafficDisplay {
    var range = TrafficRange.minute
    private(set) var frozen: TrafficReadings?

    public init() {}

    public func isPaused(for session: SessionStore) -> Bool {
        frozen != nil && frozen?.connectedSince == session.connectedSince
    }

    public func togglePause(session: SessionStore) {
        frozen = !isPaused(for: session) && session.phase.isOnline ? TrafficReadings(session) : nil
    }

    public func resume() { frozen = nil }

    func readings(for session: SessionStore) -> TrafficReadings {
        if let frozen, isPaused(for: session) { return frozen }
        return TrafficReadings(session)
    }
}

struct TrafficReadings {
    let connectedSince: Date?
    let samples: [TrafficSample]
    let counters: TrafficCounters
    let route: ProxyNode?
    var latency: Int? { route?.milliseconds }
    let date: Date

    init(_ session: SessionStore) {
        connectedSince = session.connectedSince
        samples = session.traffic.samples
        counters = session.traffic.counters
        route = session.currentNode
        date = samples.last?.date ?? .now
    }
}
