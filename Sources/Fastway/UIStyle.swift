import AppKit

@MainActor
enum UIStyle {
    static let green = color(0x007965, 0x5EDCC0)
    static let blue = color(0x4F62CF, 0xA7B4FF)
    static let ink = color(0x172330, 0xEFF4F8)
    static let muted = color(0x5F6C7B, 0xA7B5C1)
    static let faint = color(0x687789, 0x95A5B6)
    static let background = color(0xF4F6F9, 0x12171F)
    static let sidebar = color(0xF3F6F8, 0x131A22)
    static let surface = color(0xFFFFFF, 0x19212C)
    static let divider = color(0xE3E8EE, 0x303B49)
    static let soft = color(0xF0F4F7, 0x283340)
    static let selection = color(0xD9F1EB, 0x193F3C)
    static let warning = color(0xA75C0A, 0xFFC16A)
    static let danger = color(0xBD4145, 0xFF9897)
    static let inset: CGFloat = 28

    static func rgb(_ hex: Int) -> NSColor {
        NSColor(srgbRed: CGFloat((hex >> 16) & 255) / 255,
                green: CGFloat((hex >> 8) & 255) / 255, blue: CGFloat(hex & 255) / 255, alpha: 1)
    }

    private static func color(_ light: Int, _ dark: Int) -> NSColor {
        let a = rgb(light), b = rgb(dark)
        return NSColor(name: nil) { appearance in
            appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua ? b : a
        }
    }

    static func label(_ title: String = "", size: CGFloat = 13, weight: NSFont.Weight = .regular,
                      color: NSColor = UIStyle.ink, monospaced: Bool = false) -> NSTextField {
        let field = NSTextField(labelWithString: title)
        field.font = monospaced ? .monospacedDigitSystemFont(ofSize: size, weight: weight)
                                 : .systemFont(ofSize: size, weight: weight)
        field.textColor = color
        field.lineBreakMode = .byTruncatingTail
        field.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        return field
    }

    static func caption(_ title: String = "", size: CGFloat = 12) -> NSTextField {
        label(title, size: size, color: muted)
    }

    static func symbol(_ name: String, size: CGFloat = 14, description: String? = nil) -> NSImage? {
        NSImage(systemSymbolName: name, accessibilityDescription: description)?
            .withSymbolConfiguration(.init(pointSize: size, weight: .medium))
    }

    static func icon(_ name: String, size: CGFloat = 15, color: NSColor = green) -> NSImageView {
        let view = NSImageView()
        view.image = symbol(name, size: size)
        view.contentTintColor = color
        view.imageScaling = .scaleProportionallyDown
        view.setContentCompressionResistancePriority(.required, for: .horizontal)
        view.setContentHuggingPriority(.required, for: .horizontal)
        view.setAccessibilityElement(false)
        return view
    }

    static func header(_ title: String, detail: NSTextField? = nil, actions: [NSView] = []) -> NSStackView {
        let heading = label(title, size: 25, weight: .bold)
        heading.setContentCompressionResistancePriority(.required, for: .horizontal)
        var items: [NSView] = [heading]
        if let detail { items.append(detail) }
        let bar = row(items + [NSView()] + actions, spacing: 12)
        bar.heightAnchor.constraint(equalToConstant: 36).isActive = true
        return bar
    }

    static func section(_ title: String, actions: [NSView] = []) -> NSStackView {
        row([label(title, size: 16, weight: .semibold), NSView()] + actions, spacing: 8)
    }

    static func stack(_ views: [NSView] = [], axis: NSUserInterfaceLayoutOrientation = .vertical,
                      spacing: CGFloat = 0, alignment: NSLayoutConstraint.Attribute = .leading) -> NSStackView {
        let stack = NSStackView(views: views)
        stack.orientation = axis
        if axis == .horizontal { stack.distribution = .fill }
        stack.alignment = alignment
        stack.spacing = spacing
        stack.translatesAutoresizingMaskIntoConstraints = false
        return stack
    }

    static func column(_ views: [NSView], spacing: CGFloat = 12) -> NSStackView {
        let body = stack(views, spacing: spacing)
        for child in views { stretch(child, in: body) }
        return body
    }

    static func row(_ views: [NSView], spacing: CGFloat = 10) -> NSStackView {
        stack(views, axis: .horizontal, spacing: spacing, alignment: .centerY)
    }

    static func stretch(_ view: NSView, in stack: NSStackView) {
        view.widthAnchor.constraint(equalTo: stack.widthAnchor).isActive = true
    }

    static func pin(_ child: NSView, in parent: NSView, horizontal: CGFloat = 0, vertical: CGFloat = 0) {
        child.translatesAutoresizingMaskIntoConstraints = false
        parent.addSubview(child)
        NSLayoutConstraint.activate([
            child.leadingAnchor.constraint(equalTo: parent.leadingAnchor, constant: horizontal),
            child.trailingAnchor.constraint(equalTo: parent.trailingAnchor, constant: -horizontal),
            child.topAnchor.constraint(equalTo: parent.topAnchor, constant: vertical),
            child.bottomAnchor.constraint(equalTo: parent.bottomAnchor, constant: -vertical)
        ])
    }

    static func padded(_ view: NSView, x: CGFloat, y: CGFloat) -> NSView {
        let box = NSView()
        pin(view, in: box, horizontal: x, vertical: y)
        return box
    }

    static func line() -> NSView {
        let line = Surface(divider)
        line.heightAnchor.constraint(equalToConstant: 1).isActive = true
        return line
    }

    static func data(_ bytes: UInt64) -> String {
        if bytes == 0 { return "0 KB" }
        return ByteCountFormatter.string(fromByteCount: Int64(clamping: bytes), countStyle: .binary)
    }

    static func rate(_ bytes: Double, brief: Bool = false) -> String {
        if bytes >= 1_073_741_824 { return String(format: "%.2f GB/s", bytes / 1_073_741_824) }
        if bytes >= 1_048_576 { return String(format: brief ? "%.1f MB/s" : "%.2f MB/s", bytes / 1_048_576) }
        return String(format: brief ? "%.0f KB/s" : "%.1f KB/s", bytes / 1024)
    }

    static func duration(since start: Date?, now: Date = Date()) -> String {
        guard let start else { return "—" }
        let seconds = max(0, Int(now.timeIntervalSince(start)))
        return String(format: "%02d:%02d:%02d", seconds / 3600, seconds / 60 % 60, seconds % 60)
    }

    static func copy(_ value: String) {
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(value, forType: .string)
    }
}

@MainActor
class Surface: NSView {
    var fill: NSColor { didSet { needsDisplay = true } }
    var stroke: NSColor? { didSet { needsDisplay = true } }

    init(_ fill: NSColor, radius: CGFloat = 0, stroke: NSColor? = nil) {
        self.fill = fill
        self.stroke = stroke
        super.init(frame: .zero)
        wantsLayer = true
        layer?.cornerCurve = .continuous
        layer?.cornerRadius = radius
        layer?.masksToBounds = radius > 0
    }

    required init?(coder: NSCoder) { nil }
    override var wantsUpdateLayer: Bool { true }
    override func updateLayer() {
        layer?.backgroundColor = fill.cgColor
        layer?.borderWidth = stroke == nil ? 0 : 1
        layer?.borderColor = stroke?.cgColor
    }

    override func viewDidChangeEffectiveAppearance() {
        super.viewDidChangeEffectiveAppearance()
        needsDisplay = true
    }
}

@MainActor
final class PageCanvas: NSView {
    private let stack = UIStyle.stack(spacing: 20)

    init(edgeToEdge: Bool = false) {
        super.init(frame: .zero)
        let scroll = NSScrollView()
        scroll.automaticallyAdjustsContentInsets = false
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        scroll.drawsBackground = false
        let document = FlippedCanvas()
        document.translatesAutoresizingMaskIntoConstraints = false
        scroll.documentView = document
        UIStyle.pin(scroll, in: self)
        document.addSubview(stack)
        let width = stack.widthAnchor.constraint(equalTo: document.widthAnchor, constant: edgeToEdge ? 0 : -2 * UIStyle.inset)
        width.priority = .defaultHigh
        NSLayoutConstraint.activate([
            document.widthAnchor.constraint(equalTo: scroll.contentView.widthAnchor),
            stack.centerXAnchor.constraint(equalTo: document.centerXAnchor),
            stack.widthAnchor.constraint(lessThanOrEqualToConstant: edgeToEdge ? 10_000 : 1160),
            width,
            stack.topAnchor.constraint(equalTo: document.topAnchor, constant: edgeToEdge ? 0 : 30),
            stack.bottomAnchor.constraint(equalTo: document.bottomAnchor, constant: -26)
        ])
    }

    required init?(coder: NSCoder) { nil }

    func add(_ view: NSView) {
        stack.addArrangedSubview(view)
        UIStyle.stretch(view, in: stack)
    }
}

private final class FlippedCanvas: NSView {
    override var isFlipped: Bool { true }
}
