public import Domain
public import Foundation
public import Observation

public struct TrafficSample: Identifiable, Equatable, Sendable {
    public let id: Int
    public let date: Date
    public let download: Double
    public let upload: Double

    public init(id: Int, date: Date, download: Double, upload: Double) {
        self.id = id
        self.date = date
        self.download = download
        self.upload = upload
    }
}

@Observable
public final class TrafficMeter {
    public private(set) var samples: [TrafficSample] = []
    public private(set) var counters: TrafficCounters = .zero

    private static let capacity = 420
    @ObservationIgnored private var baseline: (counters: TrafficCounters, instant: ContinuousClock.Instant)?
    @ObservationIgnored private var nextID = 0

    public init() {}

    public var latest: TrafficSample? { samples.last }
    public var download: Double { latest?.download ?? 0 }
    public var upload: Double { latest?.upload ?? 0 }

    public func record(_ next: TrafficCounters, at instant: ContinuousClock.Instant = .now, date: Date = .now) {
        if counters != next { counters = next }
        guard let baseline else {
            baseline = (next, instant)
            return
        }
        let elapsed = baseline.instant.duration(to: instant)
        guard elapsed >= .milliseconds(100) else { return }
        self.baseline = (next, instant)
        guard next.downloaded >= baseline.counters.downloaded, next.uploaded >= baseline.counters.uploaded else { return }
        let seconds = elapsed / .seconds(1)
        append(
            download: Double(next.downloaded - baseline.counters.downloaded) / seconds,
            upload: Double(next.uploaded - baseline.counters.uploaded) / seconds, date: date
        )
    }

    func interruptSampling() {
        baseline = nil
        recordGap()
    }

    public func recordGap(date: Date = .now) { append(download: 0, upload: 0, date: date) }

    public func update(_ next: TrafficCounters) {
        if counters != next { counters = next }
    }

    public func reset() {
        samples.removeAll()
        counters = .zero
        baseline = nil
        nextID = 0
    }

    private func append(download: Double, upload: Double, date: Date) {
        samples.append(TrafficSample(id: nextID, date: date, download: download, upload: upload))
        nextID += 1
        if samples.count > Self.capacity { samples.removeFirst(samples.count - Self.capacity) }
    }
}
