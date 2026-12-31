import AppKit
import FastwayCore

@MainActor
final class OverviewPage: NSViewController {
    private let model: AppModel
    private let artwork = ConnectionArtwork()
    private let status = UIStyle.label(size: 37, weight: .bold, color: .white)
    private let detail = UIStyle.label(size: 14, weight: .medium, color: .white.withAlphaComponent(0.83), monospaced: true)
    private let power = PowerButton()
    private let powerLabel = UIStyle.label(size: 13, weight: .medium, color: .white)
    private let system = ActionButton("系统代理", symbol: "desktopcomputer", style: .transport)
    private let tunnel = ActionButton("TUN 代理", symbol: "network", style: .transport)
    private let add = ActionButton("添加订阅", symbol: "plus", style: .transport)
    private let importer = ActionButton("导入配置", symbol: "folder", style: .transport)
    private let message = UIStyle.caption(size: 13)
    private let metrics = Metrics()
    private let route = UIStyle.label(size: 19, weight: .semibold)
    private let routeDetail = UIStyle.caption()
    private let routeFields = UIStyle.caption(size: 12)
    private let lastTransport = UIStyle.caption(size: 12)
    private let privateLink = ActionButton("私人服务器", symbol: "lock.shield", style: .link)
    private let mode = NSSegmentedControl(labels: RoutingMode.allCases.map(\.title), trackingMode: .selectOne, target: nil, action: nil)
    private let health = UIStyle.label(monospaced: true)
    private let quality = QualityRow()
    private let policy = ActionButton("选择节点", style: .link)
    private let policyRow = UIStyle.row([])
    private let endpoint = UIStyle.label(size: 12, color: UIStyle.muted, monospaced: true)
    private let copy = ActionButton("", symbol: "doc.on.doc", style: .quiet)
    private let profile = UIStyle.caption()
    private let subscription = SubscriptionSummary()
    private let manage = ActionButton("管理节点", symbol: "server.rack", style: .link)
    private var healthRevision: UInt64?
    private var openAIGroup: String?
    private var setup: NSView!
    private var dashboard: NSView!
    var onActivity: (() -> Void)?
    var onPrivateServer: (() -> Void)?
    var onManageNodes: ((String?) -> Void)?
    var onSettings: (() -> Void)?
    var onImport: (() -> Void)?

    init(model: AppModel) { self.model = model; super.init(nibName: nil, bundle: nil) }
    required init?(coder: NSCoder) { nil }

    override func loadView() {
        let canvas = PageCanvas(edgeToEdge: true)
        view = canvas
        configureHeader()
        canvas.add(artwork)
        let heroHeight = artwork.heightAnchor.constraint(equalTo: view.heightAnchor, multiplier: 0.34)
        heroHeight.priority = .defaultHigh
        NSLayoutConstraint.activate([
            artwork.heightAnchor.constraint(greaterThanOrEqualToConstant: 216),
            artwork.heightAnchor.constraint(lessThanOrEqualToConstant: 306),
            heroHeight
        ])
        message.isSelectable = true
        message.maximumNumberOfLines = 3
        message.lineBreakMode = .byWordWrapping
        message.preferredMaxLayoutWidth = 650
        let activityLink = ActionButton("", symbol: "arrow.up.right", style: .secondary)
        activityLink.setAccessibilityLabel("查看流量监测")
        activityLink.toolTip = "查看流量监测"
        activityLink.pressed = { [weak self] in self?.onActivity?() }
        activityLink.widthAnchor.constraint(equalToConstant: 34).isActive = true
        let band = UIStyle.row([metrics, activityLink])
        let routeBody = routeSection()
        let separator = Surface(UIStyle.divider)
        let columns = UIStyle.row([routeBody, separator, subscription], spacing: 28)
        columns.alignment = .top
        NSLayoutConstraint.activate([
            separator.widthAnchor.constraint(equalToConstant: 1),
            separator.heightAnchor.constraint(equalTo: columns.heightAnchor),
            routeBody.widthAnchor.constraint(equalTo: subscription.widthAnchor)
        ])
        subscription.onRefresh = { [weak self] in self?.model.refresh(provider: $0) }
        subscription.onSettings = { [weak self] in self?.onSettings?() }
        dashboard = UIStyle.column([UIStyle.padded(band, x: 0, y: 5), UIStyle.line(), columns,
                                    UIStyle.line(), footer()], spacing: 22)
        setup = introduction()
        let body = UIStyle.column([message, dashboard, setup], spacing: 14)
        canvas.add(UIStyle.padded(body, x: 34, y: 0))
        update()
    }

    private func configureHeader() {
        power.target = self
        power.action = #selector(toggle)
        let control = UIStyle.stack([power, powerLabel], spacing: 7, alignment: .centerX)
        artwork.addSubview(control)
        let buttons = UIStyle.row([system, tunnel, add, importer], spacing: 10)
        system.pressed = { [weak self] in self?.model.toggleConnection(usingTunnel: false) }
        tunnel.pressed = { [weak self] in self?.model.toggleConnection(usingTunnel: true) }
        add.selected = true
        add.pressed = { [weak self] in self?.onSettings?() }
        importer.pressed = { [weak self] in self?.onImport?() }
        let text = UIStyle.column([status, detail, buttons], spacing: 8)
        text.setCustomSpacing(24, after: detail)
        buttons.addArrangedSubview(NSView())
        artwork.addSubview(text)
        NSLayoutConstraint.activate([
            text.leadingAnchor.constraint(equalTo: artwork.leadingAnchor, constant: 38),
            text.widthAnchor.constraint(equalTo: artwork.widthAnchor, multiplier: 0.56),
            text.centerYAnchor.constraint(equalTo: artwork.centerYAnchor),
            NSLayoutConstraint(item: control, attribute: .centerX, relatedBy: .equal, toItem: artwork,
                               attribute: .trailing, multiplier: 0.80, constant: 0),
            control.centerYAnchor.constraint(equalTo: artwork.centerYAnchor)
        ])
    }

    private func routeSection() -> NSView {
        manage.compact = true
        manage.pressed = { [weak self] in self?.onManageNodes?(self?.model.catalog?.defaultGroup?.name) }
        privateLink.compact = true
        privateLink.pressed = { [weak self] in self?.onPrivateServer?() }
        let header = UIStyle.section("当前线路", actions: [privateLink, manage])
        mode.controlSize = .regular
        mode.setAccessibilityLabel("出站模式")
        mode.target = self
        mode.action = #selector(selectMode)
        for index in RoutingMode.allCases.indices { mode.setWidth(55, forSegment: index) }
        let routing = UIStyle.row([UIStyle.caption("出站模式", size: 13), NSView(), mode])
        policy.pressed = { [weak self] in self?.onManageNodes?(self?.openAIGroup) }
        policy.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        let ai = UIStyle.caption("OpenAI / Codex", size: 13)
        ai.setContentCompressionResistancePriority(.required, for: .horizontal)
        for v in [ai, NSView(), policy] { policyRow.addArrangedSubview(v) }
        let availability = UIStyle.row([UIStyle.caption("节点状态", size: 13), NSView(), health])
        let node = UIStyle.column([route, routeDetail, routeFields, lastTransport], spacing: 5)
        let rows = UIStyle.column([routing, availability, quality.view, policyRow], spacing: 3)
        for row in rows.arrangedSubviews { row.heightAnchor.constraint(equalToConstant: 34).isActive = true }
        return UIStyle.column([header, node, rows], spacing: 16)
    }

    private func footer() -> NSView {
        copy.compact = true
        copy.toolTip = "复制本地代理地址"
        copy.setAccessibilityLabel("复制本地代理地址")
        copy.pressed = { [weak self] in
            guard let self, let port = model.snapshot?.proxyPort else { return }
            UIStyle.copy("127.0.0.1:\(port)")
            copy.confirmCopy()
        }
        let config = ActionButton("", symbol: "slider.horizontal.3", style: .quiet)
        config.compact = true
        config.setAccessibilityLabel("管理配置与订阅")
        config.toolTip = "管理配置与订阅"
        config.pressed = { [weak self] in self?.onSettings?() }
        endpoint.setContentCompressionResistancePriority(.required, for: .horizontal)
        return UIStyle.row([UIStyle.icon("network", size: 13, color: UIStyle.muted), endpoint, copy,
                            NSView(), profile, config], spacing: 7)
    }

    private func introduction() -> NSView {
        func guide(_ symbol: String, _ name: String, _ info: String) -> NSView {
            let title = UIStyle.label(name, size: 15, weight: .semibold)
            let text = UIStyle.caption(info, size: 13)
            text.maximumNumberOfLines = 2
            text.lineBreakMode = .byWordWrapping
            return UIStyle.row([UIStyle.icon(symbol, size: 21), UIStyle.column([title, text], spacing: 7)], spacing: 16)
        }
        return UIStyle.column([
            UIStyle.label("选择适合你的连接方式", size: 18, weight: .semibold),
            guide("desktopcomputer", "系统代理", "适用于浏览器和遵循 macOS 系统代理设置的应用。"),
            UIStyle.line(),
            guide("network", "TUN 代理", "接管 TCP、UDP 和 DNS。UDP 转发需要节点支持，首次开启 TUN 时需授权安装服务。")
        ], spacing: 22)
    }

    func update() {
        guard isViewLoaded else { return }
        let state = model.connection
        let snapshot = model.snapshot
        let name = model.profileName
        let needsRecovery = state == .disconnected && model.session.requiresCleanup
        let firstUse = name == nil && !needsRecovery
        setup.isHidden = !firstUse
        dashboard.isHidden = firstUse
        artwork.connected = state == .connected || state == .switchingTransport
        status.stringValue = firstUse ? "欢迎使用 Fastway" : needsRecovery ? "待恢复" : state.title
        let transport = model.transportTitle
        if firstUse {
            detail.stringValue = "添加订阅地址，或导入本地 YAML、JSON 配置。"
        } else if needsRecovery {
            detail.stringValue = "请先恢复上次连接修改的系统代理设置。"
        } else if state == .connected {
            detail.stringValue = "\(transport)    ·    \(UIStyle.duration(since: model.connectedSince))"
        } else {
            detail.stringValue = "\(transport)    ·    \(name ?? "Fastway")"
        }
        power.active = state == .connected
        power.isEnabled = model.canToggleConnection
        powerLabel.stringValue = needsRecovery ? "恢复系统代理" : state == .connected ? "断开连接" :
            state == .disconnected ? "开始连接" : state.button
        power.setAccessibilityLabel(powerLabel.stringValue)
        power.toolTip = powerLabel.stringValue
        power.superview?.isHidden = firstUse

        for button in [add, importer] {
            button.isHidden = !firstUse
            button.isEnabled = model.canChangeProfile
        }
        importer.title = model.importing ? "取消导入" : "导入配置"
        importer.isEnabled = model.canChangeProfile || model.importing
        system.title = needsRecovery ? "恢复系统代理" : "系统代理"
        for button in [system, tunnel] {
            let isTunnel = button === tunnel
            let selected = state == .connected && model.usesTunnel == isTunnel
            button.isHidden = firstUse || (needsRecovery && isTunnel)
            button.selected = selected
            button.isEnabled = model.canToggleConnection && state != .recovering && !(needsRecovery && isTunnel)
                && (selected || !model.companyVPNActive)
            let action: String
            if let switchHint = model.transportSwitchHint {
                action = selected ? "断开 Fastway 和公司 VPN" : switchHint
            } else if needsRecovery {
                action = "恢复系统代理设置"
            } else {
                action = (selected ? "断开" : state == .connected ? "切换到" : "连接") + button.title
            }
            button.toolTip = action
            button.setAccessibilityHelp(action)
            button.setAccessibilityValue(selected ? "已启用" : "未启用")
        }
        message.stringValue = model.message ?? ""
        message.textColor = model.isSuccessMessage ? UIStyle.green : UIStyle.warning
        message.toolTip = model.message
        message.isHidden = model.message == nil || !state.canInterrupt
        guard !firstUse else { return }

        metrics.update(snapshot: snapshot, speed: model.speed, samples: model.samples)
        mode.isEnabled = state == .connected
        mode.selectedSegment = RoutingMode.allCases.firstIndex(of: snapshot?.mode ?? .rule) ?? 0
        manage.isEnabled = model.catalog?.defaultGroup != nil
        endpoint.stringValue = snapshot.map { "本地代理    127.0.0.1:\($0.proxyPort)" } ?? "本地代理未启动"
        copy.isHidden = snapshot == nil
        profile.stringValue = name ?? ""
        profile.toolTip = name
        let group = snapshot?.defaultGroup
        let node = snapshot?.standby?.state == .active ? nil : snapshot?.displayedNode
        let fixedPrivacy = snapshot?.privacyNode != nil
        privateLink.isHidden = !fixedPrivacy && (model.privateServer == nil || model.privateServer?.unavailable == true)
        privateLink.toolTip = fixedPrivacy ? "查看已锁定的隐私模式  ⌘\(Page.server.shortcut)"
                                           : "切换私人协议与对比测速  ⌘\(Page.server.shortcut)"
        let server = node?.kind == "fastway-mtls" ? model.privateServer?.snapshot : nil
        lastTransport.stringValue = server.map { status in
            let reason = status.lastTrafficLabel.map { " · \($0)" } ?? ""
            return "最近协商    \(status.negotiatedName ?? "等待新连接")\(reason)"
        } ?? ""
        lastTransport.toolTip = server.map { _ in "最近一次成功的私人连接，不含测速" }
        lastTransport.isHidden = server == nil
        routeDetail.toolTip = server?.route.authentication ?? node?.protocolHelp
        routeFields.stringValue = node?.configuredTransport.map { server == nil ? $0 : "配置    \($0)" } ?? ""
        routeFields.isHidden = routeFields.stringValue.isEmpty
        routeFields.toolTip = node?.protocolHelp
        if snapshot?.mode == .direct {
            route.stringValue = "直连模式"
            routeDetail.stringValue = "直接连接目标地址"
        } else if let standby = snapshot?.standby, standby.state == .active {
            route.stringValue = "正在使用备用线路"
            routeDetail.stringValue = "新连接优先尝试 " + (group?.current ?? "主节点")
        } else if group?.adaptiveUnavailable == true {
            route.stringValue = "暂无可用线路"
            routeDetail.stringValue = "等待自动复测，或在节点页手动测速"
        } else {
            route.stringValue = group?.current.map { NodeLabel($0).title } ?? "等待连接"
            routeDetail.stringValue = node.map {
                if let server {
                    return "新连接    \(server.route.summary)   ·   \(server.mode.title)"
                }
                if $0.isPrivacyMode { return "\($0.protocolSummary)   ·   模式已锁定" }
                return "\($0.protocolSummary)   ·   \(group?.selectionLabel ?? "自动选择")"
            } ?? "连接后显示当前线路和节点状态"
        }
        route.toolTip = route.stringValue
        if snapshot?.mode != .direct, let group, group.fixed == nil,
           let bulk = group.bulkCurrent, bulk != group.current {
            route.toolTip = "\(route.stringValue)\n大流量线路    \(bulk)"
        }
        quality.update(snapshot?.mode == .direct ? nil : snapshot?.quality)

        if model.catalogVersion != healthRevision {
            healthRevision = model.catalogVersion
            var unique = Set<UInt64>(), tested = Set<UInt64>(), healthy = Set<UInt64>()
            for group in snapshot?.groups ?? [] {
                for node in group.nodes {
                    guard let id = node.nodeId else { continue }
                    unique.insert(id)
                    if node.tested { tested.insert(id) }
                    if node.delay != nil { healthy.insert(id) }
                }
            }
            if snapshot == nil || unique.isEmpty {
                health.stringValue = "—"
            } else if tested.isEmpty {
                health.stringValue = "尚未测速"
            } else {
                health.stringValue = "\(healthy.count) / \(tested.count) 测速成功"
            }
            health.toolTip = "已测速 \(tested.count) 个，成功 \(healthy.count) 个"
            let ai = snapshot?.groups.first { $0.name.localizedCaseInsensitiveContains("OpenAI") }
            openAIGroup = ai?.name
            policyRow.isHidden = ai == nil
            let separate = ai?.usesSeparateWebsite == true
            let pooled = ai?.multiplexed == true
            var parts = [String]()
            if separate { parts.append("双节点") }
            if pooled { parts.append("多路复用") }
            parts.append(ai?.current.map { NodeLabel($0).title } ?? "选择节点")
            policy.title = parts.joined(separator: " · ") + "  ›"
            var details = [String]()
            if let current = ai?.current { details.append("ChatGPT / Codex  " + current) }
            if let website = ai?.website { details.append("官网和静态资源  " + website) }
            if pooled { details.append("ChatGPT 和 Codex 的首条网页连接独立传输，其他并发连接和 API 可复用，最多同时 4 条") }
            policy.toolTip = details.isEmpty ? nil : details.joined(separator: "\n")
            policy.setAccessibilityHelp(policy.toolTip)
        }
        subscription.update(model)
    }

    @objc private func toggle() { model.toggleConnection() }
    @objc private func selectMode() {
        guard RoutingMode.allCases.indices.contains(mode.selectedSegment) else { return }
        model.setMode(RoutingMode.allCases[mode.selectedSegment])
    }
}

@MainActor
final class QualityRow {
    let view: NSStackView
    let summary = UIStyle.label(monospaced: true)
    let detail = UIStyle.label(size: 12, color: UIStyle.muted, monospaced: true)

    init() {
        let primary = UIStyle.caption("主线新建连接", size: 13)
        primary.setContentCompressionResistancePriority(.required, for: .horizontal)
        let row = UIStyle.row([primary, NSView(), summary])
        detail.alignment = .right
        view = UIStyle.column([row, detail], spacing: 1)
    }

    func update(_ recent: EngineSnapshot.Quality?) {
        view.isHidden = recent == nil
        guard let recent else { return }

        let attempts = recent.successes + recent.failures + recent.standbyRecoveries
        let median = recent.medianDialMs.map { "\($0) ms" } ?? "—"
        summary.stringValue = attempts == 0 ? "暂无样本" : "成功 \(recent.successes)/\(attempts) · \(median)"
        var help = """
        最近 \(attempts + recent.preconnectHits) 次实际连接（最多 64 次）
        主线新建成功 \(recent.successes) 次，备用接替 \(recent.standbyRecoveries) 次，最终失败 \(recent.failures) 次
        命中预连接 \(recent.preconnectHits) 次，不计入新建连接
        主线新建成功耗时中位数 \(median)（含目标连接，不含网页加载）
        """
        var parts = [String]()
        if let connect = recent.connectFailures {
            let tcp = recent.tcpFailures ?? 0
            let tls = recent.tlsFailures ?? 0
            var stages = [String]()
            if recent.quicFailures == nil || tcp + tls > 0 {
                stages.append("TCP \(tcp) · TLS \(tls)")
            }
            if let quic = recent.quicFailures {
                stages.append("QUIC \(quic)")
                help += "\nQUIC 包括会话建立与认证。"
            }
            stages.append(recent.quicFailures == nil ? "CONNECT \(connect)" : "目标连接 \(connect)")
            let failures = stages.joined(separator: " · ")
            if tcp + tls + (recent.quicFailures ?? 0) + connect > 0 {
                parts.append("主线失败  " + failures)
            }
            help += "\n主线失败阶段（含备用接替成功的连接，合计近期各协议）  " + failures
            help += "\n目标连接包括认证后的请求和网关连接目标的过程。"
        }
        if let waits = recent.backoffWaits {
            if waits > 0 { parts.append("退避等待 \(waits) 次") }
            help += "\n新请求因退避而等待 \(waits) 次，等待本身不计为失败。"
        }
        detail.stringValue = parts.joined(separator: "  ·  ")
        detail.isHidden = parts.isEmpty
        for label in [summary, detail] {
            label.toolTip = help
            label.setAccessibilityHelp(help)
        }
    }
}
