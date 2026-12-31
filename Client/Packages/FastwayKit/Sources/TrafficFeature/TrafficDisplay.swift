import Domain
import Foundation
public import Observation
public import Session

@Observable
public final class TrafficDisplay {
    var range = TrafficRange.minute
    private(set) var frozen: TrafficReadings?

    public init() {}

    public var isPaused: Bool { frozen != nil }

    public func togglePause(session: SessionStore) {
        frozen = !isPaused && session.phase.isOnline ? TrafficReadings(session) : nil
    }

    public func resume() { frozen = nil }

    func readings(for session: SessionStore) -> TrafficReadings {
        frozen ?? TrafficReadings(session)
    }
}

struct TrafficReadings {
    let samples: [TrafficSample]
    let counters: TrafficCounters
    let latency: Int?
    let date: Date

    init(_ session: SessionStore) {
        samples = session.traffic.samples
        counters = session.traffic.counters
        latency = session.currentNode?.milliseconds
        date = samples.last?.date ?? .now
    }
}
