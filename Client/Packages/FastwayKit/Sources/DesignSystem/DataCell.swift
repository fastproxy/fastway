public import AppKit

public enum DataTone: Hashable, Sendable {
    case primary, secondary, tertiary, accent, accentFill, onAccent, series, control, separator
    case success, warning, error, inactive

    private static let colors: [DataTone: NSColor] = [
        .primary: token("TextPrimary"), .secondary: token("TextSecondary"), .tertiary: token("TextTertiary"),
        .accent: token("Accent"), .accentFill: token("AccentFill"), .onAccent: token("TextOnAccent"),
        .series: token("DataSeries"), .control: token("Control"), .separator: token("Separator"),
        .success: token("StatusSuccess"), .warning: token("StatusWarning"), .error: token("StatusError"),
        .inactive: token("StatusInactive")
    ]

    static let muted = token("FillMuted")

    var color: NSColor { Self.colors[self] ?? .labelColor }

    static func token(_ name: String) -> NSColor { NSColor(named: name, bundle: .module) ?? .labelColor }
}

public enum DataFont: Hashable, Sendable {
    case body, strong, caption, code, badge

    private static let fonts: [DataFont: NSFont] = {
        let body = NSFont.preferredFont(forTextStyle: .body).pointSize
        let caption = NSFont.preferredFont(forTextStyle: .callout).pointSize
        return [
            .body: .monospacedDigitSystemFont(ofSize: body, weight: .regular),
            .strong: .monospacedDigitSystemFont(ofSize: body, weight: .medium),
            .caption: .monospacedDigitSystemFont(ofSize: caption, weight: .regular),
            .code: .monospacedSystemFont(ofSize: caption, weight: .regular),
            .badge: .systemFont(ofSize: 11, weight: .medium, width: .expanded)
        ]
    }()

    var font: NSFont { Self.fonts[self] ?? .systemFont(ofSize: NSFont.systemFontSize) }
}

public struct DataElement: Hashable {
    enum Kind: Hashable {
        case text(String, font: DataFont, tone: DataTone, minimum: CGFloat, truncatesMiddle: Bool)
        case symbol(String, tone: DataTone)
        case slash(tone: DataTone)
        case gauge(level: Int)
        case badge(String?, isActive: Bool)
        case bar(fraction: Double, tone: DataTone)
        case spinner
    }

    let kind: Kind
    private(set) var isOptional = false
    private(set) var isSearchable = false

    public static func text(
        _ text: String, _ font: DataFont = .body, _ tone: DataTone = .primary, minimum: CGFloat = 0, truncatesMiddle: Bool = false
    ) -> Self {
        Self(kind: .text(text, font: font, tone: tone, minimum: minimum, truncatesMiddle: truncatesMiddle))
    }

    public static func symbol(_ name: String, _ tone: DataTone) -> Self { Self(kind: .symbol(name, tone: tone)) }
    public static func slash(_ tone: DataTone) -> Self { Self(kind: .slash(tone: tone)) }
    public static func gauge(milliseconds: Int) -> Self { Self(kind: .gauge(level: LatencyScale.level(for: milliseconds))) }
    public static func badge(_ text: String?, isActive: Bool) -> Self { Self(kind: .badge(text, isActive: isActive)) }
    public static func bar(_ fraction: Double, _ tone: DataTone) -> Self {
        Self(kind: .bar(fraction: min(1, max(0, fraction)), tone: tone))
    }
    public static var spinner: Self { Self(kind: .spinner) }

    public var optional: Self {
        var copy = self
        copy.isOptional = true
        return copy
    }

    public var searchable: Self {
        var copy = self
        copy.isSearchable = true
        return copy
    }

    public static func status(_ text: String, _ tone: StatusTone) -> [Self] {
        let ink: DataTone = switch tone {
        case .success: .success
        case .processing: .accent
        case .warning: .warning
        case .error: .error
        case .inactive: .inactive
        }
        return [.symbol(tone.symbol, ink), .text(text, .body, ink)]
    }
}

public struct DataCell: Hashable {
    let elements: [DataElement]
    let spacing: CGFloat
    let help: String?
    let label: String?

    public init(_ elements: DataElement..., spacing: CGFloat = 6, help: String? = nil, label: String? = nil) {
        self.init(elements, spacing: spacing, help: help, label: label)
    }

    public init(_ elements: [DataElement], spacing: CGFloat = 6, help: String? = nil, label: String? = nil) {
        self.elements = elements
        self.spacing = spacing
        self.help = help
        self.label = label
    }

    var accessibilityText: String {
        label ?? elements.compactMap { if case .text(let text, _, _, _, _) = $0.kind { text } else { nil } }.joined(separator: " ")
    }
}

public struct DataFact: Hashable {
    let title: String
    let value: String
    public var text: String { "\(title)\t\(value)" }

    public init(_ title: String, _ value: String) {
        self.title = title
        self.value = value
    }
}
