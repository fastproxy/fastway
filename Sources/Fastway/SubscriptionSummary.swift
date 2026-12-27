import AppKit
import FastwayCore

@MainActor
final class SubscriptionSummary: NSView {
    private let heading = UIStyle.label("订阅流量", size: 16, weight: .semibold)
    private let sources = NSPopUpButton()
    private let sourceName = UIStyle.caption()
    private let refresh = ActionButton("", symbol: "arrow.clockwise", style: .quiet)
    private let ring = QuotaRing()
    private let standbyIcon = UIStyle.icon("arrow.triangle.swap", size: 34)
    private let remaining = UIStyle.label(size: 23, weight: .semibold, monospaced: true)
    private let usage = UIStyle.caption()
    private let expiry = UIStyle.label(monospaced: true)
    private let interval = UIStyle.label(monospaced: true)
    private let settings = ActionButton("管理订阅", symbol: "slider.horizontal.3", style: .link)
    private weak var model: AppModel?
    var onRefresh: ((String) -> Void)?
    var onSettings: (() -> Void)?

    override init(frame: NSRect) {
        super.init(frame: frame)
        refresh.compact = true
        refresh.toolTip = "刷新当前订阅"
        refresh.setAccessibilityLabel("刷新当前订阅")
        refresh.pressed = { [weak self] in
            guard let self, let name = sources.titleOfSelectedItem else { return }
            onRefresh?(name)
        }
        settings.compact = true
        settings.pressed = { [weak self] in self?.onSettings?() }
        sources.target = self
        sources.action = #selector(showProvider)
        sources.setAccessibilityLabel("概览订阅源")
        sources.isBordered = false
        sources.font = .systemFont(ofSize: 13, weight: .medium)
        sources.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        sources.widthAnchor.constraint(lessThanOrEqualToConstant: 152).isActive = true
        sourceName.widthAnchor.constraint(lessThanOrEqualToConstant: 156).isActive = true
        let header = UIStyle.row([heading, NSView(), settings, sources, sourceName, refresh], spacing: 8)
        let values = UIStyle.column([remaining, usage], spacing: 6)
        standbyIcon.isHidden = true
        let amount = UIStyle.row([ring, standbyIcon, values], spacing: 16)
        let info = UIStyle.column([line("到期日期", expiry), line("自动刷新", interval)], spacing: 3)
        let body = UIStyle.column([header, amount, info], spacing: 17)
        UIStyle.pin(body, in: self)
    }

    required init?(coder: NSCoder) { nil }

    private func line(_ name: String, _ value: NSTextField) -> NSStackView {
        let line = UIStyle.row([UIStyle.caption(name, size: 13), NSView(), value])
        line.heightAnchor.constraint(equalToConstant: 31).isActive = true
        return line
    }

    func update(_ model: AppModel) {
        self.model = model
        let until = model.catalog?.standbyUntil
        ring.isHidden = until != nil
        standbyIcon.isHidden = until == nil
        if let until {
            showStandby(until: until, snapshot: model.snapshot)
            return
        }
        heading.stringValue = "订阅流量"
        remaining.textColor = UIStyle.ink
        expiry.toolTip = nil
        let names = model.snapshot?.providers.map(\.name) ?? model.subscriptionSettings.map(\.name)
        if names != sources.itemTitles {
            let selected = sources.titleOfSelectedItem
            sources.removeAllItems()
            sources.addItems(withTitles: names)
            if let selected, names.contains(selected) { sources.selectItem(withTitle: selected) }
        }
        sources.isHidden = names.count <= 1
        sourceName.isHidden = names.count != 1
        sourceName.stringValue = names.first ?? ""
        sourceName.toolTip = names.first
        refresh.isHidden = names.isEmpty
        settings.isHidden = !names.isEmpty
        showProvider()
    }

    private func showStandby(until: UInt64, snapshot: EngineSnapshot?) {
        heading.stringValue = "备用线路"
        settings.isHidden = true
        sources.isHidden = true
        refresh.isHidden = true
        sourceName.isHidden = false
        sourceName.stringValue = "本地订阅缓存"
        sourceName.toolTip = "仅使用已选的备用节点，不会自动下载或续期"
        interval.stringValue = "已关闭"
        let date = Date(timeIntervalSince1970: Double(until))
        expiry.stringValue = date.formatted(date: .numeric, time: .shortened)
        expiry.toolTip = date.formatted(date: .long, time: .standard)
        let state: EngineSnapshot.Standby.State? = date <= Date() ? .expired : snapshot?.standby?.state
        expiry.textColor = state == .expired ? UIStyle.danger : UIStyle.ink
        let info: (String, String, NSColor, String)
        switch state {
        case nil:
            info = ("备用已配置", "连接时检查订阅缓存", UIStyle.muted, "arrow.triangle.swap")
        case .ready where snapshot?.mode == .direct:
            info = ("已暂停", "直连模式不使用备用线路", UIStyle.muted, "pause.circle")
        case .ready:
            info = ("备用待命", "主节点无法连接时自动切换", UIStyle.green, "arrow.triangle.swap")
        case .active:
            info = ("备用使用中", "\(snapshot?.standby?.activeCount ?? 0) 条连接正经过旧订阅", UIStyle.warning, "arrow.triangle.swap")
        case .expired:
            info = ("备用已到期", "已停止使用旧订阅", UIStyle.muted, "clock")
        case .unavailable:
            info = ("备用不可用", "未能载入指定的订阅缓存", UIStyle.warning, "exclamationmark.triangle")
        }
        let (title, detail, color, symbol) = info
        remaining.stringValue = title
        remaining.textColor = color
        usage.stringValue = detail
        usage.toolTip = detail
        standbyIcon.image = UIStyle.symbol(symbol, size: 34)
        standbyIcon.contentTintColor = color
    }

    @objc private func showProvider() {
        guard let model else { return }
        let name = sources.titleOfSelectedItem
        sources.toolTip = name
        let busy = name.map(model.refreshingProviders.contains) ?? false
        refresh.isEnabled = model.canRefresh(provider: name)
        refresh.symbolName = busy ? "hourglass" : "arrow.clockwise"
        refresh.toolTip = busy ? "刷新中…" : "刷新当前订阅"
        let provider = model.catalog?.providers.first { $0.name == name }
        let minutes = provider.map { Int(clamping: $0.refreshSeconds / 60) }
            ?? model.subscriptionSettings.first { $0.name == name }?.refreshMinutes
        let prefix = model.connection == .disconnected ? "连接后" : ""
        interval.stringValue = minutes.map { "\(prefix)每 \($0) 分钟" } ?? "—"
        expiry.stringValue = "—"
        expiry.textColor = UIStyle.ink
        if let expire = provider?.usage?.expire, expire > 0 {
            let date = Date(timeIntervalSince1970: Double(expire))
            expiry.stringValue = date.formatted(date: .numeric, time: .omitted)
            expiry.textColor = date < Date() ? UIStyle.danger : UIStyle.ink
        }
        guard let info = provider?.usage, info.total > 0 || info.used > 0 else {
            ring.fraction = nil
            let loaded = (provider?.nodes ?? 0) > 0
            remaining.stringValue = name == nil ? "本地配置" : loaded ? "暂无用量" : "等待刷新"
            usage.stringValue = name == nil ? "当前配置没有订阅源" : loaded ? "订阅源未提供流量信息" : "刷新订阅以获取节点和用量"
            usage.toolTip = nil
            return
        }
        let used = info.used
        guard info.total > 0 else {
            ring.fraction = nil
            remaining.stringValue = "已用 \(UIStyle.data(used))"
            usage.stringValue = "订阅源未提供流量总额"
            usage.toolTip = nil
            return
        }
        let available = info.total > used ? info.total - used : 0
        ring.fraction = Double(available) / Double(info.total)
        remaining.stringValue = "剩余 \(UIStyle.data(available))"
        usage.stringValue = "已用 \(UIStyle.data(used))  /  共 \(UIStyle.data(info.total))"
        usage.toolTip = usage.stringValue
    }
}

@MainActor
private final class QuotaRing: NSView {
    var fraction: Double? {
        didSet {
            guard fraction != oldValue else { return }
            needsDisplay = true
            setAccessibilityLabel(fraction.map { "订阅剩余 \($0.formatted(.percent.precision(.fractionLength(1))))" })
        }
    }
    override init(frame: NSRect) {
        super.init(frame: frame)
        widthAnchor.constraint(equalToConstant: 84).isActive = true
        heightAnchor.constraint(equalTo: widthAnchor).isActive = true
        setAccessibilityElement(true)
        setAccessibilityRole(.image)
    }
    required init?(coder: NSCoder) { nil }

    override func draw(_ dirtyRect: NSRect) {
        let area = bounds.insetBy(dx: 5, dy: 5)
        let track = NSBezierPath(ovalIn: area)
        track.lineWidth = 8
        UIStyle.soft.setStroke()
        track.stroke()
        let color = (fraction ?? 1) < 0.10 ? UIStyle.warning : UIStyle.green
        if let fraction, fraction > 0 {
            let path = NSBezierPath()
            path.appendArc(withCenter: NSPoint(x: area.midX, y: area.midY), radius: area.width / 2,
                           startAngle: 90, endAngle: 90 - fraction * 360, clockwise: true)
            path.lineWidth = 8
            path.lineCapStyle = .round
            color.setStroke()
            path.stroke()
        }
        let text = (fraction.map { $0.formatted(.percent.precision(.fractionLength(0))) } ?? "—") as NSString
        let attrs: [NSAttributedString.Key: Any] = [
            .font: NSFont.monospacedDigitSystemFont(ofSize: 15, weight: .semibold),
            .foregroundColor: fraction == nil ? UIStyle.muted : color
        ]
        let size = text.size(withAttributes: attrs)
        text.draw(at: NSPoint(x: area.midX - size.width / 2, y: area.midY - size.height / 2), withAttributes: attrs)
    }
}
