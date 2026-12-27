import AppKit

@MainActor
final class TrafficChart: NSView {
    private var points: [AppModel.Traffic] = []
    private var span: TimeInterval = 60
    private var tracking: NSTrackingArea?
    private var cursor: CGFloat?

    override init(frame: NSRect) {
        super.init(frame: frame)
        setAccessibilityElement(true)
        setAccessibilityRole(.image)
        toolTip = "将指针移到曲线上查看当时的速率"
    }
    required init?(coder: NSCoder) { nil }

    func present(_ data: [AppModel.Traffic], span: TimeInterval) {
        guard points != data || self.span != span else { return }
        points = data
        self.span = span
        setAccessibilityLabel("最近 \(Int(span)) 秒，峰值下载 \(UIStyle.rate(data.map(\.down).max() ?? 0))，峰值上传 \(UIStyle.rate(data.map(\.up).max() ?? 0))")
        needsDisplay = true
    }

    override func updateTrackingAreas() {
        if let tracking { removeTrackingArea(tracking) }
        super.updateTrackingAreas()
        let area = NSTrackingArea(rect: .zero, options: [.activeInKeyWindow, .inVisibleRect, .mouseMoved, .mouseEnteredAndExited],
                                  owner: self, userInfo: nil)
        addTrackingArea(area)
        tracking = area
    }

    override func mouseMoved(with event: NSEvent) {
        cursor = convert(event.locationInWindow, from: nil).x
        needsDisplay = true
    }

    override func mouseExited(with event: NSEvent) {
        cursor = nil
        needsDisplay = true
    }

    private func tick(_ value: Double) -> String {
        if value == 0 { return "0" }
        let units = value >= 1_048_576 ? (1_048_576.0, "MB/s") : (1024.0, "KB/s")
        let number = (value / units.0).formatted(.number.precision(.fractionLength(0...2)))
        return "\(number) \(units.1)"
    }

    private func ceiling(_ peak: Double) -> Double {
        let unit = peak >= 1_048_576 ? 1_048_576.0 : 1024.0
        let height = max(peak / unit, 1)
        let power = pow(10, floor(log10(height)))
        let factor = [1.2, 1.5, 2.0, 2.5, 3, 4, 5, 6, 8, 10, 12].first { $0 * power >= height * 1.04 } ?? 12
        return factor * power * unit
    }

    override func draw(_ dirtyRect: NSRect) {
        let plot = NSRect(x: 88, y: 31, width: bounds.width - 96, height: bounds.height - 46)
        guard plot.width > 0, plot.height > 0 else { return }
        let peak = ceiling(points.reduce(0) { max($0, $1.down, $1.up) })
        let attributes: [NSAttributedString.Key: Any] = [
            .foregroundColor: UIStyle.muted, .font: NSFont.monospacedDigitSystemFont(ofSize: 11, weight: .regular)
        ]
        for index in 0...4 {
            let y = plot.minY + CGFloat(index) * plot.height / 4
            let line = NSBezierPath()
            line.move(to: NSPoint(x: plot.minX, y: y))
            line.line(to: NSPoint(x: plot.maxX, y: y))
            if index > 0 { line.setLineDash([4, 4], count: 2, phase: 0) }
            UIStyle.divider.setStroke()
            line.lineWidth = 1
            line.stroke()
            let value = tick(peak * Double(index) / 4) as NSString
            let size = value.size(withAttributes: attributes)
            value.draw(at: NSPoint(x: plot.minX - size.width - 14, y: y - size.height / 2), withAttributes: attributes)
        }
        for index in 0...6 {
            let offset = Int(span) * (6 - index) / 6
            let time = offset == 0 ? "最新" : offset >= 60 && offset.isMultiple(of: 60) ? "\(offset / 60) 分钟前" : "\(offset) 秒前"
            let label = time as NSString
            let width = label.size(withAttributes: attributes).width
            let mid = plot.minX + plot.width * CGFloat(index) / 6
            let x = max(plot.minX, min(mid - width / 2, plot.maxX - width))
            label.draw(at: NSPoint(x: x, y: 3), withAttributes: attributes)
        }
        guard let latest = points.last, points.count >= 2 else {
            let label = "正在等待流量采样…" as NSString
            let size = label.size(withAttributes: attributes)
            label.draw(at: NSPoint(x: plot.midX - size.width / 2, y: plot.midY + 14), withAttributes: attributes)
            return
        }
        let xs = points.map { plot.maxX - latest.sampledAt.timeIntervalSince($0.sampledAt) / span * plot.width }
        let hovered = cursor.flatMap { x in
            guard x >= (xs.first ?? plot.minX) - 5 && x <= plot.maxX + 8 else { return nil as Int? }
            return xs.indices.min { abs(xs[$0] - x) < abs(xs[$1] - x) }
        }
        if let hovered {
            let marker = NSBezierPath()
            marker.move(to: NSPoint(x: xs[hovered], y: plot.minY))
            marker.line(to: NSPoint(x: xs[hovered], y: plot.maxY))
            marker.setLineDash([3, 3], count: 2, phase: 0)
            UIStyle.faint.setStroke()
            marker.stroke()
        }
        for (key, color) in [(\AppModel.Traffic.down, UIStyle.green), (\AppModel.Traffic.up, UIStyle.blue)] {
            let positions = zip(xs, points).map { x, sample in
                NSPoint(x: x, y: plot.minY + sample[keyPath: key] / peak * plot.height)
            }
            curve(positions, color: color, baseline: plot.minY, highlight: hovered)
        }
        if let hovered { tooltip(points[hovered], x: xs[hovered], in: plot) }
    }

    private func curve(_ positions: [NSPoint], color: NSColor, baseline: CGFloat, highlight: Int?) {
        let line = NSBezierPath()
        line.move(to: positions[0])
        for (a, b) in zip(positions, positions.dropFirst()) {
            let dx = (b.x - a.x) * 0.36
            line.curve(to: b, controlPoint1: NSPoint(x: a.x + dx, y: a.y), controlPoint2: NSPoint(x: b.x - dx, y: b.y))
        }
        if let area = line.copy() as? NSBezierPath, let last = positions.last {
            area.line(to: NSPoint(x: last.x, y: baseline))
            area.line(to: NSPoint(x: positions[0].x, y: baseline))
            area.close()
            if area.bounds.height > 1 {
                NSGradient(starting: color.withAlphaComponent(0.015), ending: color.withAlphaComponent(0.20))?
                    .draw(in: area, angle: 90)
            }
        }
        color.setStroke()
        line.lineWidth = 2.1
        line.lineJoinStyle = .round
        line.stroke()
        let p = positions[highlight ?? (positions.count - 1)]
        let dot = NSBezierPath(ovalIn: NSRect(x: p.x - 4, y: p.y - 4, width: 8, height: 8))
        color.setFill()
        dot.fill()
        UIStyle.surface.setStroke()
        dot.lineWidth = 1.5
        dot.stroke()
    }

    private func tooltip(_ value: AppModel.Traffic, x: CGFloat, in plot: NSRect) {
        let width: CGFloat = 172
        let origin = x + width + 16 < plot.maxX ? x + 14 : x - width - 14
        let box = NSRect(x: origin, y: plot.maxY - 85, width: width, height: 85)
        let bg = NSBezierPath(roundedRect: box, xRadius: 10, yRadius: 10)
        UIStyle.ink.setFill()
        bg.fill()
        let time = value.sampledAt.formatted(.dateTime.hour().minute().second())
        for (i, caption) in [time, "↓  下载   " + UIStyle.rate(value.down), "↑  上传   " + UIStyle.rate(value.up)].enumerated() {
            (caption as NSString).draw(at: NSPoint(x: origin + 13, y: box.maxY - 25 - 22 * CGFloat(i)), withAttributes: [
                .foregroundColor: UIStyle.surface, .font: NSFont.monospacedDigitSystemFont(ofSize: 12, weight: .medium)
            ])
        }
    }
}
