public import SwiftUI

public enum StatusTone: Sendable {
    case success, processing, warning, error, inactive

    public var color: Color {
        switch self {
        case .success: Theme.Status.success
        case .processing: Theme.Status.processing
        case .warning: Theme.Status.warning
        case .error: Theme.Status.error
        case .inactive: Theme.Status.inactive
        }
    }

    public var symbol: String {
        switch self {
        case .success: "checkmark.circle.fill"
        case .processing: "arrow.triangle.2.circlepath"
        case .warning: "exclamationmark.triangle.fill"
        case .error: "xmark.octagon.fill"
        case .inactive: "minus.circle"
        }
    }
}

public struct DisplayNumber: View {
    private let value: String
    private let size: CGFloat

    public init(_ value: String, size: CGFloat) {
        self.value = value
        self.size = size
    }

    public var body: some View {
        Text(value)
            .font(.display(size))
            .monospacedDigit()
            .tracking(-size / 30)
            .lineLimit(1)
            .fixedSize()
            .padding(.leading, -size * (value.hasPrefix("1") ? 0.15 : 0.02))
    }
}

public struct StatusLabel: View {
    private let tone: StatusTone
    private let text: String
    @Environment(\.backgroundProminence) private var prominence

    public init(_ text: String, tone: StatusTone) {
        self.text = text
        self.tone = tone
    }

    public var body: some View {
        Label(text, systemImage: tone.symbol)
            .labelStyle(.titleAndIcon)
            .foregroundStyle(prominence == .increased ? Theme.Text.onAccent : tone.color)
    }
}

public struct Meter: View {
    private let value: Double
    private let height: CGFloat

    public init(value: Double, height: CGFloat = 8) {
        self.value = min(1, max(0, value))
        self.height = height
    }

    public var body: some View {
        GeometryReader { geometry in
            ZStack(alignment: .leading) {
                Slash().fill(Theme.separator)
                if value > 0 {
                    Slash().fill(Theme.data).frame(width: max(height * 2, geometry.size.width * value))
                }
            }
        }
        .frame(height: height)
        .accessibilityElement()
        .accessibilityValue(value.formatted(.percent.precision(.fractionLength(0))))
    }
}

public struct LatencyScale: Sendable {
    public static let steps = 5

    public static nonisolated func level(for milliseconds: Int?) -> Int {
        guard let milliseconds else { return 0 }
        return switch milliseconds {
        case ..<60: 5
        case ..<120: 4
        case ..<180: 3
        case ..<260: 2
        default: 1
        }
    }
}

public struct LatencyGauge: View {
    private let level: Int
    private let scale: CGFloat
    @Environment(\.backgroundProminence) private var prominence

    public init(milliseconds: Int?, scale: CGFloat = 1) {
        level = LatencyScale.level(for: milliseconds)
        self.scale = scale
    }

    public var body: some View {
        HStack(spacing: scale) {
            ForEach(0..<LatencyScale.steps, id: \.self) { step in
                Slash().fill(color(filled: step < level)).frame(width: 9 * scale, height: 10 * scale)
            }
        }
        .accessibilityHidden(true)
    }

    private func color(filled: Bool) -> Color {
        if prominence == .increased { return Theme.Text.onAccent.opacity(filled ? 1 : 0.35) }
        return filled ? Theme.Text.primary : Theme.separator
    }
}

public struct SlashKey: View {
    private let color: Color
    private let text: String
    private let height: CGFloat

    public init(_ text: String, color: Color, height: CGFloat = 8) {
        self.text = text
        self.color = color
        self.height = height
    }

    public var body: some View {
        HStack(spacing: 6) {
            Slash()
                .fill(color)
                .frame(width: 14, height: height)
                .accessibilityHidden(true)
            Text(text).lineLimit(1)
        }
    }
}

public struct CellText: View {
    private let text: String
    private let isMuted: Bool
    @Environment(\.backgroundProminence) private var prominence

    public init(_ text: String, isMuted: Bool = false) {
        self.text = text
        self.isMuted = isMuted
    }

    public var body: some View {
        Text(text)
            .monospacedDigit()
            .lineLimit(1)
            .foregroundStyle(prominence == .increased ? Theme.Text.onAccent : isMuted ? Theme.Text.secondary : Theme.Text.primary)
    }
}

public struct CellSymbol: View {
    private let name: String
    private let color: Color
    @Environment(\.backgroundProminence) private var prominence

    public init(_ name: String, color: Color = Theme.accent) {
        self.name = name
        self.color = color
    }

    public var body: some View {
        Image(systemName: name)
            .fontWeight(.medium)
            .foregroundStyle(prominence == .increased ? Theme.Text.onAccent : color)
    }
}
