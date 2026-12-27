import AppKit

/// A standard AppKit button with a consistent footprint in headers and table rows.
@MainActor
final class ActionButton: NSButton {
    enum Style { case primary, secondary, link, quiet, transport }

    var pressed: (() -> Void)?
    var style: Style { didSet { invalidateIntrinsicContentSize(); needsDisplay = true } }
    var symbolName: String? { didSet { if oldValue != symbolName { invalidateIntrinsicContentSize(); needsDisplay = true } } }
    var selected = false { didSet { if selected != oldValue { needsDisplay = true } } }
    var compact = false { didSet { invalidateIntrinsicContentSize(); needsDisplay = true } }
    private var hovering = false { didSet { needsDisplay = true } }
    private var tracking: NSTrackingArea?

    init(_ title: String, symbol: String? = nil, style: Style = .secondary) {
        self.style = style
        self.symbolName = symbol
        super.init(frame: .zero)
        self.title = title
        setButtonType(.momentaryChange)
        isBordered = false
        focusRingType = .exterior
        target = self
        action = #selector(runAction)
        setContentHuggingPriority(.init(800), for: .horizontal)
        setContentCompressionResistancePriority(.init(760), for: .horizontal)
    }

    required init?(coder: NSCoder) { nil }
    @objc private func runAction() { pressed?() }

    override var title: String { didSet { if oldValue != title { invalidateIntrinsicContentSize(); needsDisplay = true } } }
    override var isEnabled: Bool { didSet { needsDisplay = true } }
    private var labelFont: NSFont {
        .systemFont(ofSize: compact ? 12 : 13, weight: style == .primary || style == .transport ? .semibold : .medium)
    }

    private var iconWidth: CGFloat { symbolName == nil ? 0 : (compact ? 15 : 17) }
    private var gap: CGFloat { title.isEmpty || symbolName == nil ? 0 : 6 }
    private var height: CGFloat { compact ? 28 : style == .transport ? 36 : 34 }

    override var intrinsicContentSize: NSSize {
        let text = (title as NSString).size(withAttributes: [.font: labelFont])
        let pad: CGFloat = style == .link ? 3 : compact ? 10 : 14
        return NSSize(width: title.isEmpty ? height : ceil(text.width) + gap + iconWidth + 2 * pad,
                      height: height)
    }

    override func updateTrackingAreas() {
        if let tracking { removeTrackingArea(tracking) }
        super.updateTrackingAreas()
        let area = NSTrackingArea(rect: .zero, options: [.activeInKeyWindow, .inVisibleRect, .mouseEnteredAndExited],
                                  owner: self, userInfo: nil)
        addTrackingArea(area)
        tracking = area
    }
    override func mouseEntered(with event: NSEvent) { hovering = true }
    override func mouseExited(with event: NSEvent) { hovering = false }
    override func viewDidChangeEffectiveAppearance() {
        super.viewDidChangeEffectiveAppearance()
        needsDisplay = true
    }

    override func drawFocusRingMask() {
        NSBezierPath(roundedRect: bounds, xRadius: 9, yRadius: 9).fill()
    }

    override func draw(_ dirtyRect: NSRect) {
        let path = NSBezierPath(roundedRect: bounds.insetBy(dx: 0.5, dy: 0.5), xRadius: 9, yRadius: 9)
        let foreground: NSColor
        let fill: NSColor
        switch style {
        case .primary:
            foreground = .white
            fill = isEnabled ? UIStyle.rgb(0x007F70) : UIStyle.muted.withAlphaComponent(0.32)
        case .secondary:
            foreground = UIStyle.ink
            fill = UIStyle.surface
        case .link:
            foreground = UIStyle.green
            fill = .clear
        case .quiet:
            foreground = UIStyle.muted
            fill = .clear
        case .transport:
            foreground = selected ? UIStyle.rgb(0x063E39) : .white
            fill = selected ? UIStyle.rgb(0x9AF4D8) : NSColor.white.withAlphaComponent(0.12)
        }
        fill.setFill()
        path.fill()
        if style == .secondary || (style == .transport && !selected) {
            (style == .transport ? NSColor.white.withAlphaComponent(0.24) : UIStyle.divider).setStroke()
            path.stroke()
        }
        if isEnabled && (isHighlighted || hovering) {
            (style == .primary || style == .transport ? NSColor.white : UIStyle.green)
                .withAlphaComponent(isHighlighted ? 0.19 : 0.09).setFill()
            path.fill()
        }
        let color = isEnabled ? foreground : foreground.withAlphaComponent(0.50)
        let paragraph = NSMutableParagraphStyle()
        paragraph.lineBreakMode = .byTruncatingTail
        let attrs: [NSAttributedString.Key: Any] = [
            .font: labelFont, .foregroundColor: color, .paragraphStyle: paragraph
        ]
        let text = title as NSString
        let size = text.size(withAttributes: attrs)
        let minMargin: CGFloat = style == .link ? 2 : 8
        let width = min(ceil(size.width), max(0, bounds.width - minMargin * 2 - iconWidth - gap))
        let start = ((bounds.width - width - gap - iconWidth) / 2).rounded()
        if let symbolName {
            let image = UIStyle.symbol(symbolName, size: compact ? 12 : 14)?
                .withSymbolConfiguration(.init(paletteColors: [color]))
            let box = NSRect(x: start, y: (bounds.height - iconWidth) / 2, width: iconWidth, height: iconWidth)
            if let image, image.size.width > 0 && image.size.height > 0 {
                let scale = min(box.width / image.size.width, box.height / image.size.height, 1)
                let rect = box.insetBy(dx: (box.width - image.size.width * scale) / 2,
                                       dy: (box.height - image.size.height * scale) / 2)
                image.draw(in: rect, from: .zero, operation: .sourceOver, fraction: 1, respectFlipped: true, hints: nil)
            }
        }
        if width > 0 {
            text.draw(in: NSRect(x: start + iconWidth + gap, y: ((bounds.height - size.height) / 2).rounded(),
                                 width: width + 1, height: ceil(size.height)), withAttributes: attrs)
        }
    }
}

extension ActionButton {
    func confirmCopy() {
        guard symbolName != "checkmark" else { return }
        let original = symbolName
        symbolName = "checkmark"
        Task { [weak self] in
            try? await Task.sleep(for: .seconds(1.2))
            if self?.symbolName == "checkmark" { self?.symbolName = original }
        }
    }
}

@MainActor
final class EmptyState: NSView {
    private let icon = UIStyle.icon("power", size: 33, color: UIStyle.muted)
    private let title = UIStyle.label(size: 18, weight: .semibold)
    private let detail = UIStyle.caption(size: 13)
    private let action = ActionButton("前往连接", style: .secondary)

    override init(frame: NSRect) {
        super.init(frame: frame)
        let center = UIStyle.stack([icon, title, detail, action], spacing: 10, alignment: .centerX)
        center.setCustomSpacing(18, after: icon)
        center.setCustomSpacing(18, after: detail)
        addSubview(center)
        NSLayoutConstraint.activate([
            center.centerXAnchor.constraint(equalTo: centerXAnchor),
            center.centerYAnchor.constraint(equalTo: centerYAnchor),
            center.widthAnchor.constraint(lessThanOrEqualTo: widthAnchor, constant: -20)
        ])
    }
    required init?(coder: NSCoder) { nil }

    func show(_ name: String, _ heading: String, _ text: String, button: String = "前往连接", pressed: (() -> Void)?) {
        icon.image = UIStyle.symbol(name, size: 33)
        title.stringValue = heading
        detail.stringValue = text
        action.title = button
        action.isHidden = pressed == nil
        action.pressed = pressed
    }
}

extension UIStyle {
    static func segmented(_ labels: [String], width: CGFloat, target: AnyObject, action: Selector) -> NSSegmentedControl {
        let control = NSSegmentedControl(labels: labels, trackingMode: .selectOne, target: target, action: action)
        control.controlSize = .regular
        for i in labels.indices { control.setWidth(width, forSegment: i) }
        control.selectedSegment = 0
        return control
    }

    static func page(_ sections: [NSView], in page: NSView) {
        let body = column(sections, spacing: 18)
        body.distribution = .fill
        page.addSubview(body)
        NSLayoutConstraint.activate([
            body.leadingAnchor.constraint(equalTo: page.leadingAnchor, constant: inset),
            body.trailingAnchor.constraint(equalTo: page.trailingAnchor, constant: -inset),
            body.topAnchor.constraint(equalTo: page.topAnchor, constant: 30),
            body.bottomAnchor.constraint(equalTo: page.bottomAnchor, constant: -18)
        ])
    }
}
