public import Foundation

public nonisolated struct SpeedBar: Equatable, Sendable {
    public let date: Date
    public let download: Double
    public let upload: Double

    public init(date: Date, download: Double, upload: Double) {
        self.date = date
        self.download = download
        self.upload = upload
    }
}

public nonisolated struct SpeedWindow: Sendable {
    let duration: Int
    let secondsPerBar: Int
    let bars: [SpeedBar]
    public let peakDownload: Double
    public let peakUpload: Double

    var span: Int { duration / secondsPerBar }
    var end: Date? { bars.last?.date }
    var head: Double { (end?.timeIntervalSinceReferenceDate ?? 0) / Double(secondsPerBar) }

    public init(_ samples: [SpeedBar], duration: Int = 60, secondsPerBar: Int = 1) {
        precondition(duration > 0 && secondsPerBar > 0 && duration.isMultiple(of: secondsPerBar))
        self.duration = duration
        self.secondsPerBar = secondsPerBar
        let end = samples.last?.date ?? .distantPast
        var buckets = Array(repeating: (count: 0, download: 0.0, upload: 0.0), count: duration / secondsPerBar)
        var down = 0.0
        var up = 0.0
        for sample in samples {
            let age = end.timeIntervalSince(sample.date)
            guard age >= 0, age < Double(duration) else { continue }
            let index = Int(age) / secondsPerBar
            buckets[index].count += 1
            buckets[index].download += sample.download
            buckets[index].upload += sample.upload
            down = max(down, sample.download)
            up = max(up, sample.upload)
        }
        peakDownload = down
        peakUpload = up
        bars = buckets.indices.reversed().compactMap { index in
            let bucket = buckets[index]
            guard bucket.count > 0 else { return nil }
            return SpeedBar(
                date: end.addingTimeInterval(-Double(index * secondsPerBar)),
                download: bucket.download / Double(bucket.count), upload: bucket.upload / Double(bucket.count)
            )
        }
    }

    func age(of bar: SpeedBar) -> TimeInterval { end?.timeIntervalSince(bar.date) ?? 0 }
}
