import AppKit
import FastwayCore

extension EngineSnapshot {
    var displayedNode: Node? {
        guard mode != .direct, let group = defaultGroup else { return nil }
        return group.nodes.first { $0.name == group.current }
    }
}

@MainActor
final class Metrics: NSView {
    private let down = Metric("下载速率", icon: "arrow.down", tint: UIStyle.green, trend: true)
    private let up = Metric("上传速率", icon: "arrow.up", tint: UIStyle.blue, trend: true)
    private let active = Metric("活动连接", icon: "point.3.connected.trianglepath.dotted", tint: UIStyle.muted)
    private let latency = Metric("线路延迟", icon: "waveform.path.ecg", tint: UIStyle.muted)
    private let row = UIStyle.row([], spacing: 12)

    override init(frame: NSRect) {
        super.init(frame: frame)
        row.distribution = .fillEqually
        for metric in [down, up, active, latency] { row.addArrangedSubview(metric) }
        UIStyle.pin(row, in: self)
    }
    required init?(coder: NSCoder) { nil }

    func update(snapshot: EngineSnapshot?, speed: AppModel.Traffic, samples: [AppModel.Traffic]) {
        down.update(snapshot == nil ? nil : UIStyle.rate(speed.down), values: samples.suffix(24).map(\.down))
        up.update(snapshot == nil ? nil : UIStyle.rate(speed.up), values: samples.suffix(24).map(\.up))
        active.update(snapshot.map { "\($0.activeCount)" })
        let node = snapshot?.displayedNode
        latency.update(node?.delay.map { "\($0) ms" } ?? (node?.tested == true ? "超时" : nil))
        latency.toolTip = snapshot?.mode == .direct ? "直连模式不经过代理节点" : node?.name
    }
}

@MainActor
private final class Metric: NSView {
    private let value = UIStyle.label(weight: .semibold)
    private let spark: Sparkline?
    private var previous: String?

    init(_ title: String, icon: String, tint: NSColor, trend: Bool = false) {
        spark = trend ? Sparkline(tint: tint) : nil
        super.init(frame: .zero)
        let heading = UIStyle.row([UIStyle.icon(icon, size: 13, color: tint),
                                   UIStyle.label(title, size: 13, weight: .medium, color: UIStyle.muted)], spacing: 6)
        if let spark { heading.addArrangedSubview(spark); heading.setCustomSpacing(12, after: heading.arrangedSubviews[1]) }
        heading.addArrangedSubview(NSView())
        let body = UIStyle.column([heading, value], spacing: 8)
        value.heightAnchor.constraint(equalToConstant: 33).isActive = true
        heading.heightAnchor.constraint(equalToConstant: 22).isActive = true
        UIStyle.pin(body, in: self)
    }

    required init?(coder: NSCoder) { nil }

    func update(_ display: String?, values: [Double] = []) {
        spark?.values = values
        let text = display ?? "—"
        guard text != previous else { return }
        previous = text
        let parts = text.split(separator: " ", maxSplits: 1)
        let digits = NSMutableAttributedString(string: String(parts[0]), attributes: [
            .font: NSFont.monospacedDigitSystemFont(ofSize: 26, weight: .semibold),
            .foregroundColor: display == nil ? UIStyle.faint : UIStyle.ink
        ])
        if parts.count > 1 {
            digits.append(NSAttributedString(string: "  " + parts[1], attributes: [
                .font: NSFont.systemFont(ofSize: 13, weight: .medium), .foregroundColor: UIStyle.muted
            ]))
        }
        value.attributedStringValue = digits
        value.setAccessibilityLabel(text)
    }
}

@MainActor
private final class Sparkline: NSView {
    let tint: NSColor
    var values = [Double]() { didSet { if oldValue != values { needsDisplay = true } } }

    init(tint: NSColor) {
        self.tint = tint
        super.init(frame: .zero)
        widthAnchor.constraint(equalToConstant: 54).isActive = true
        heightAnchor.constraint(equalToConstant: 18).isActive = true
        setAccessibilityElement(false)
    }
    required init?(coder: NSCoder) { nil }

    override func draw(_ dirtyRect: NSRect) {
        guard values.count > 1 else { return }
        let h = (bounds.height - 3) / max(1024, values.max() ?? 0)
        let w = (bounds.width - 2) / 23
        let line = NSBezierPath()
        for (index, value) in values.reversed().enumerated() {
            let point = NSPoint(x: bounds.maxX - 1 - w * CGFloat(index), y: 1.5 + value * h)
            if index == 0 { line.move(to: point) } else { line.line(to: point) }
        }
        line.lineJoinStyle = .round
        line.lineWidth = 1.4
        tint.withAlphaComponent(0.85).setStroke()
        line.stroke()
    }
}

extension EngineSnapshot.Group {
    var adaptiveUnavailable: Bool {
        kind == "adaptive" && fixed == nil && (current == nil || current == "REJECT")
    }

    var selectionLabel: String {
        if fixed != nil { return "手动固定" }
        switch kind {
        case "select": return "手动选择"
        case "fallback": return "故障转移"
        case "adaptive": return adaptiveUnavailable ? "暂无可用线路" : "自适应"
        default: return "自动选择"
        }
    }

    func badge(for node: EngineSnapshot.Node) -> String? {
        if node.name == fixed { return "已固定" }
        if node.excluded == true { return "暂时排除" }
        if usesSeparateWebsite && node.name == website { return "官网" }
        let separateBulk = fixed == nil && bulkCurrent != nil && bulkCurrent != current
        if separateBulk && node.name == bulkCurrent { return "大流量" }
        if node.name == current { return usesSeparateWebsite || separateBulk ? "主线" : "当前" }
        return nil
    }
}

extension EngineSnapshot.Node {
    private var privacyLabel: String? {
        guard kind == "fastway-mtls" else { return nil }
        return switch network {
        case "fwp-wg": "fwp-wg · 高性能隐私 · WireGuard"
        case "fwp-h3": "fwp-h3 · HTTP/3 隐私 · MASQUE"
        default: nil
        }
    }

    var isPrivacyMode: Bool { privacyLabel != nil }

    var protocolName: String {
        if kind == "fastway-mtls" {
            if let privacyLabel { return privacyLabel }
            guard let network else { return "Fastway mTLS" }
            return "\(Self.label(for: network)) · mTLS"
        }
        let label = Self.label(for: kind)
        return protocolVersion.map { "\(label) v\($0)" } ?? label
    }

    private static func label(for kind: String) -> String {
        switch kind {
        case "ss": "Shadowsocks"
        case "ssr": "ShadowsocksR"
        case "trojan": "Trojan"
        case "vmess": "VMess"
        case "hysteria": "Hysteria"
        case "hysteria2": "Hysteria 2"
        case "anytls": "AnyTLS"
        case "socks4a": "SOCKS4a"
        case "snell": "Snell"
        case "naive": "NaiveProxy"
        case "mieru": "Mieru"
        case "trust-tunnel", "trusttunnel": "TrustTunnel"
        case "h2-connect": "H2 CONNECT"
        case "tuic4": "TUIC v4"
        default: kind.uppercased()
        }
    }

    var networkLabel: String? { network.map { "network: \($0)" } }

    var packetLabel: String? {
        guard udp == true else { return networkLabel }
        return network.map { "\($0) · UDP 转发" } ?? "UDP 转发"
    }

    var protocolSummary: String {
        kind == "fastway-mtls" && network == "h2" ? "H2 (HTTP/2) · mTLS" : protocolName
    }

    private var protocolFields: [String] {
        guard kind != "内置" else { return [protocolName] }
        return ["type: \(kind)", networkLabel].compactMap { $0 }
    }

    var configuredTransport: String? {
        network == nil ? nil : protocolFields.joined(separator: "  ·  ")
    }

    var protocolHelp: String { protocolFields.joined(separator: "\n") }

    func matchesProtocol(_ query: String) -> Bool {
        kind.localizedCaseInsensitiveContains(query)
            || protocolName.localizedCaseInsensitiveContains(query)
            || networkLabel?.localizedCaseInsensitiveContains(query) == true
            || (udp == true && "UDP 转发".localizedCaseInsensitiveContains(query))
            || (network == "h2" && query.lowercased() == "http/2")
            || ((kind == "hysteria2" || network == "hysteria2") && query.lowercased() == "hy2")
    }
}

/// Use a compact region code for a leading flag. A regional indicator pair can
/// render as a missing glyph depending on the system locale. Never send this
/// display string back to the engine as a node identifier.
struct NodeLabel {
    let region: String?
    let name: String

    init(_ raw: String) {
        guard let first = raw.first, first.unicodeScalars.count == 2,
              first.unicodeScalars.allSatisfy({ (0x1F1E6...0x1F1FF).contains($0.value) }) else {
            region = nil
            name = raw
            return
        }
        let code = first.unicodeScalars.map { UInt8($0.value - 0x1F1E6 + 65) }
        let rest = raw.dropFirst().trimmingCharacters(in: .whitespaces)
        let letters = String(decoding: code, as: UTF8.self)
        region = rest.isEmpty ? nil : letters
        name = rest.isEmpty ? letters : rest
    }

    var title: String { region.map { "\($0)  ·  \(name)" } ?? name }
}
