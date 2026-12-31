public import Foundation

public nonisolated struct ScaledQuantity: Equatable, Sendable {
    public let value: String
    public let unit: String

    public init(value: String, unit: String) {
        self.value = value
        self.unit = unit
    }

    public var text: String { "\(value) \(unit)" }

    public static func rate(_ bytesPerSecond: Double) -> ScaledQuantity {
        let scaled = scale(max(0, bytesPerSecond), minimumUnit: 1)
        return ScaledQuantity(value: scaled.value, unit: scaled.unit + "/s")
    }

    public static func axis(_ bytesPerSecond: Double) -> String {
        var value = bytesPerSecond
        var index = 0
        while index < units.count - 1, value >= 1000 || index < 1 {
            value /= 1000
            index += 1
        }
        return "\(value.formatted(.number.precision(.fractionLength(0...2)))) \(units[index])/s"
    }

    public static func bytes(_ count: UInt64) -> ScaledQuantity { scale(Double(count), minimumUnit: 0) }

    private static let units = ["B", "KB", "MB", "GB", "TB", "PB"]

    private static func scale(_ amount: Double, minimumUnit: Int) -> ScaledQuantity {
        var value = amount
        var index = 0
        while index < units.count - 1, value >= 999.5 || index < minimumUnit {
            value /= 1000
            index += 1
        }
        let digits = index <= 1 || value >= 100 ? 0 : value >= 10 ? 1 : 2
        return ScaledQuantity(value: value.formatted(.number.precision(.fractionLength(digits))), unit: units[index])
    }
}

public enum DurationText {
    public static nonisolated func since(_ start: Date, now: Date) -> String {
        let seconds = max(0, now.timeIntervalSince(start))
        let units: Set<Duration.UnitsFormatStyle.Unit> = seconds < 60 ? [.seconds] : seconds < 86_400 ? [.hours, .minutes] : [.days, .hours]
        return Duration.seconds(seconds.rounded(.down))
            .formatted(.units(allowed: units, width: .wide, zeroValueUnits: .hide))
    }
}
