import DesignSystem
import Domain
import FastwayRules
import SwiftUI

struct RuleStrip: View {
    let results: RuleResults
    let selection: RuleSelection
    let caption: String

    var body: some View {
        let hint = tr("Rules are matched in order.")
        TableSummary(results.rows.count.formatted(), caption: caption) {
            GeometryReader { geometry in
                let available = max(1, geometry.size.width - 32 * Lean.ratio)
                let columns = min(results.rows.count, max(1, Int(available / 8)))
                let base = geometry.size.height - 10
                let step = min(40, max(1, geometry.size.width - base * Lean.ratio) / CGFloat(max(1, columns)))
                Canvas { context, _ in
                    draw(columns: columns, step: step, base: base, in: context)
                }
                .overlay {
                    RulePointer(results: results, selection: selection, columns: columns, step: step, base: base)
                }
                .help(columns < results.rows.count
                    ? tr("Each bar covers a range of rules and shows its share of each policy.") : hint)
                .accessibilityHidden(true)
            }
        } legend: {
            legend(hint: hint)
        }
    }

    private func legend(hint: String) -> some View {
        let total = results.distribution.total
        return HStack(spacing: 12) {
            if total.proxy > 0 {
                SlashKey(tr("Proxy \(total.proxy)"), color: RoutingRule.Outcome.proxy.color)
            }
            if total.direct > 0 {
                SlashKey("DIRECT \(total.direct.formatted())", color: RoutingRule.Outcome.direct.color)
            }
            if total.reject > 0 {
                SlashKey("REJECT \(total.reject.formatted())", color: RoutingRule.Outcome.reject.color)
            }
            Spacer(minLength: 0)
            SelectedRuleLabel(results: results, selection: selection)
        }
        .accessibilityHint(hint)
    }

    private func draw(columns: Int, step: CGFloat, base: CGFloat, in context: GraphicsContext) {
        guard columns > 0 else { return }
        for slot in 0..<columns {
            let frame = CGRect(x: CGFloat(slot) * step, y: 0, width: step * 0.62 + base * Lean.ratio, height: base)
            let path = Slash().path(in: frame)
            var bottom = base
            for part in results.distribution.column(slot, of: columns).stack(height: base, minimum: 4) {
                bottom -= part.height
                fill(path, from: bottom, height: part.height, with: part.outcome.color, in: context)
            }
        }
    }

    private func fill(_ path: Path, from top: CGFloat, height: CGFloat, with color: Color, in context: GraphicsContext) {
        var layer = context
        layer.clip(to: Path(CGRect(x: path.boundingRect.minX, y: top, width: path.boundingRect.width, height: height)))
        layer.fill(path, with: .color(color))
    }
}

private struct RulePointer: View {
    let results: RuleResults
    let selection: RuleSelection
    let columns: Int
    let step: CGFloat
    let base: CGFloat

    var body: some View {
        if let selected = selection.position(in: results) {
            let slot = results.distribution.columnIndex(forRow: selected, columns: columns)
            let x = max(4, (CGFloat(slot) + 0.31) * step)
            Path { path in
                path.move(to: CGPoint(x: x, y: base + 2))
                path.addLine(to: CGPoint(x: x + 4, y: base + 9))
                path.addLine(to: CGPoint(x: x - 4, y: base + 9))
                path.closeSubpath()
            }
            .fill(Theme.data)
        }
    }
}

private struct SelectedRuleLabel: View {
    let results: RuleResults
    let selection: RuleSelection

    var body: some View {
        if let position = selection.position(in: results) {
            let selected = results.rows[position]
            Label {
                Text(verbatim: "#\(selected.number) → \(selected.target)").lineLimit(1)
            } icon: {
                Image(systemName: "arrowtriangle.up.fill").foregroundStyle(Theme.data)
            }
            .labelStyle(.titleAndIcon)
            .help(selected.raw)
            .accessibilityLabel(tr("Rule \(selected.number), uses \(selected.target)"))
        }
    }
}
