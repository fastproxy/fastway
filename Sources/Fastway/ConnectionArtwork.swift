import AppKit

/// Static streamlines. The performance chart elsewhere draws measured data only.
@MainActor
final class ConnectionArtwork: NSView {
    var connected = false { didSet { if oldValue != connected { needsDisplay = true } } }

    override init(frame: NSRect) {
        super.init(frame: frame)
        wantsLayer = true
        clipsToBounds = true
        setAccessibilityElement(false)
    }

    required init?(coder: NSCoder) { nil }

    override func draw(_ dirtyRect: NSRect) {
        let w = bounds.width, h = bounds.height
        guard w > 0, h > 0 else { return }
        let base = UIStyle.rgb(connected ? 0x082C39 : 0x12253B)
        let far = UIStyle.rgb(connected ? 0x076D6A : 0x354E7C)
        NSGradient(starting: base, ending: far)?.draw(in: bounds, angle: 6)
        let light = UIStyle.rgb(connected ? 0x61F4D4 : 0x8EBAFF)
        let secondary = UIStyle.rgb(connected ? 0x56BDE3 : 0x7A83DF)
        NSGradient(starting: light.withAlphaComponent(0.23), ending: light.withAlphaComponent(0))?
            .draw(in: bounds, relativeCenterPosition: NSPoint(x: 0.70, y: 0.56))

        // Each family of curves has a distinct crossing and a soft leading edge.
        for index in 0...32 {
            let t = CGFloat(index) / 32
            let path = NSBezierPath()
            path.move(to: NSPoint(x: w * 0.15, y: h * (-0.22 + t * 0.12)))
            path.curve(to: NSPoint(x: w * 1.05, y: h * (0.24 + t * 0.96)),
                       controlPoint1: NSPoint(x: w * 0.54, y: h * (-0.14 + t * 1.60)),
                       controlPoint2: NSPoint(x: w * 0.65, y: h * (1.48 - t * 1.92)))
            path.lineWidth = index == 32 ? 1.4 : 0.7
            light.withAlphaComponent(0.07 + 0.25 * pow(t, 3)).setStroke()
            path.stroke()
        }
        for index in 0...23 {
            let t = CGFloat(index) / 23
            let path = NSBezierPath()
            path.move(to: NSPoint(x: w * 0.27, y: h * (1.14 + t * 0.20)))
            path.curve(to: NSPoint(x: w * 1.01, y: h * (0.10 - t * 0.46)),
                       controlPoint1: NSPoint(x: w * 0.47, y: h * (0.90 - t * 2.03)),
                       controlPoint2: NSPoint(x: w * 0.59, y: h * (-0.68 + t * 2.03)))
            path.lineWidth = 0.7
            secondary.withAlphaComponent(0.07 + 0.20 * t).setStroke()
            path.stroke()
        }
        NSGradient(starting: base, ending: base.withAlphaComponent(0))?
            .draw(in: bounds.divided(atDistance: w * 0.66, from: .minXEdge).slice, angle: 0)
    }
}

@MainActor
final class PowerButton: NSButton {
    var active = false { didSet { if oldValue != active { needsDisplay = true } } }
    private var hovered = false { didSet { needsDisplay = true } }
    private var tracking: NSTrackingArea?

    override init(frame: NSRect) {
        super.init(frame: frame)
        title = ""
        isBordered = false
        setButtonType(.momentaryChange)
        focusRingType = .exterior
        translatesAutoresizingMaskIntoConstraints = false
        NSLayoutConstraint.activate([
            widthAnchor.constraint(equalToConstant: 132),
            heightAnchor.constraint(equalTo: widthAnchor)
        ])
    }
    required init?(coder: NSCoder) { nil }

    override func updateTrackingAreas() {
        if let tracking { removeTrackingArea(tracking) }
        super.updateTrackingAreas()
        let area = NSTrackingArea(rect: .zero, options: [.activeInKeyWindow, .inVisibleRect, .mouseEnteredAndExited],
                                  owner: self, userInfo: nil)
        addTrackingArea(area)
        tracking = area
    }
    override func mouseEntered(with event: NSEvent) { hovered = true }
    override func mouseExited(with event: NSEvent) { hovered = false }
    override func drawFocusRingMask() { NSBezierPath(ovalIn: bounds.insetBy(dx: 9, dy: 9)).fill() }

    override func draw(_ dirtyRect: NSRect) {
        let color = UIStyle.rgb(active ? 0x99FFE5 : 0xD3E1FF)
        let center = NSPoint(x: bounds.midX, y: bounds.midY)
        for (inset, alpha) in [(1.0, 0.18), (10.0, 0.32)] {
            let halo = NSBezierPath(ovalIn: bounds.insetBy(dx: inset, dy: inset))
            color.withAlphaComponent(0.075).setFill()
            halo.fill()
            color.withAlphaComponent(alpha).setStroke()
            halo.lineWidth = 1
            halo.stroke()
        }
        let inset: CGFloat = isHighlighted ? 23 : hovered && isEnabled ? 17 : 20
        let plate = NSBezierPath(ovalIn: bounds.insetBy(dx: inset, dy: inset))
        NSGradient(starting: NSColor.white, ending: color)?.draw(in: plate, angle: 80)
        let glyph = NSBezierPath()
        let sign: CGFloat = isFlipped ? -1 : 1
        glyph.appendArc(withCenter: center, radius: 18, startAngle: 90 * sign + 37, endAngle: 90 * sign + 323)
        glyph.move(to: NSPoint(x: center.x, y: center.y + sign * 2))
        glyph.line(to: NSPoint(x: center.x, y: center.y + sign * 22))
        glyph.lineWidth = 4.25
        glyph.lineCapStyle = .round
        UIStyle.rgb(active ? 0x006858 : 0x325382).withAlphaComponent(isEnabled ? 1 : 0.45).setStroke()
        glyph.stroke()
    }
}
