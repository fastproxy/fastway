import DesignSystem
import Domain
import Session
import SwiftUI

struct LatencyStrip: View {
    let list: NodeRows
    private var nodes: [ProxyNode] { list.byLatency }
    let current: ProxyNode?
    let selectedID: ProxyNode.ID?
    let measurement: SessionStore.Measurement?
    let isLive: Bool

    var body: some View {
        let median = list.medianMilliseconds
        let overflow = list.overflow
        let missing = list.missing
        let hint = [
            tr("Lowest latency first"),
            missing > 0 ? tr("\(missing) without results") : nil,
            overflow > 0 ? tr("\(overflow) over \(LatencyPlot.limit) ms") : nil
        ].compactMap { $0 }.joined(separator: "\n")
        TableSummary(median.map(String.init) ?? "—", unit: median == nil ? nil : "ms", caption: tr("Median latency")) {
            Canvas { context, size in draw(nodes, in: context, size: size) }
                .help(hint)
                .accessibilityLabel(hint)
        } legend: {
            HStack(spacing: 14) {
                if let measurement {
                    Text(tr("Testing \(measurement.completed)/\(measurement.total)")).fixedSize()
                    Meter(value: measurement.fraction).frame(maxWidth: 180).accessibilityLabel(tr("Test progress"))
                } else {
                    if let current {
                        let name = current.label.name
                        key(current, title: isLive ? tr("Current: \(name)") : tr("Last used: \(name)"), color: Theme.Text.primary)
                    }
                    if selectedID != current?.id, let selected = nodes.first(where: { $0.id == selectedID }) {
                        key(selected, title: tr("Selected: \(selected.label.name)"), color: Theme.data)
                    } else if missing > 0 {
                        Spacer(minLength: 0)
                        Text(tr("\(missing) without results")).help(hint)
                    }
                }
            }
        }
    }

    private func key(_ node: ProxyNode, title: String, color: Color) -> some View {
        HStack(spacing: 6) {
            SlashKey(title, color: color).truncationMode(.middle)
            if let value = node.milliseconds {
                Text(verbatim: "\(value) ms").foregroundStyle(Theme.Text.primary).fixedSize()
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .help(node.name)
        .accessibilityElement(children: .combine)
        .accessibilityHint(tr("Lowest latency first"))
    }

    private func draw(_ ordered: [ProxyNode], in context: GraphicsContext, size: CGSize) {
        let lean = size.height * Lean.ratio
        let capacity = max(1, Int((size.width - lean) / 5))
        let shown = sample(ordered, capacity: capacity)
        let step = min(32, (size.width - lean) / CGFloat(shown.count))
        for (index, node) in shown.enumerated() {
            let height = LatencyPlot.height(for: node.milliseconds, plotHeight: size.height)
            let x = CGFloat(index) * step
            let width = step * 0.62
            let fill = GraphicsContext.Shading.color(color(node))
            context.fill(mark(x: x, width: width, height: height, base: size.height), with: fill)
            if LatencyPlot.isOverflow(node.milliseconds) {
                context.fill(mark(x: x, width: width, height: 4, base: size.height, y: 0), with: fill)
            }
        }
    }

    private func mark(x: CGFloat, width: CGFloat, height: CGFloat, base: CGFloat, y: CGFloat? = nil) -> Path {
        let top = y ?? base - height
        let left = x + (base - top - height) * Lean.ratio
        return Slash().path(in: CGRect(x: left, y: top, width: width + height * Lean.ratio, height: height))
    }

    private func sample(_ nodes: [ProxyNode], capacity: Int) -> [ProxyNode] {
        guard nodes.count > capacity else { return nodes }
        let stride = Double(nodes.count) / Double(capacity)
        var indices = Set((0..<capacity).map { Int(Double($0) * stride) })
        if let highest = nodes.lastIndex(where: { $0.milliseconds != nil }) { indices.insert(highest) }
        for (index, node) in nodes.enumerated() where node.id == current?.id || node.id == selectedID { indices.insert(index) }
        return indices.sorted().map { nodes[$0] }
    }

    private func color(_ node: ProxyNode) -> Color {
        if node.id == current?.id { return Theme.Text.primary }
        if node.id == selectedID { return Theme.data }
        return node.milliseconds == nil ? Theme.Stage.bar : Theme.control
    }
}

enum LatencyPlot {
    static let limit = 300

    static func isOverflow(_ value: Int?) -> Bool { (value ?? 0) > limit }

    static func height(for value: Int?, plotHeight: CGFloat) -> CGFloat {
        guard let value else { return 4 }
        return max(3, CGFloat(min(value, limit)) / CGFloat(limit) * (plotHeight - 7))
    }
}
