import AppKit
import FastwayCore

@MainActor
final class NodesPage: NSViewController, NSTableViewDataSource, NSTableViewDelegate, NSSearchFieldDelegate {
    private let model: AppModel
    private let groups = NSPopUpButton()
    private let order = NSPopUpButton()
    private let search = NSSearchField()
    private let count = UIStyle.caption(size: 13)
    private let mode = UIStyle.caption()
    private let progress = UIStyle.caption()
    private let automatic = ActionButton("恢复自动", symbol: "arrow.triangle.2.circlepath")
    private let remember = ActionButton("记住节点", symbol: "pin")
    private let probe = ActionButton("批量测延迟", symbol: "speedometer", style: .primary)
    private let list = ListPane(label: "代理节点", rowHeight: 52,
                                header: ListPane.heading(["节点名称", "协议与传输", "延迟与下载", "操作"], widths: NodeCell.widths))
    private var rows: [EngineSnapshot.Node] = []
    private var groupName: String?
    private var renderedGroup: String?
    private var renderedOnline = false
    private var renderedTransport: PrivateTransports.Route?
    private var revision: UInt64?
    private var lastQuery = ""
    private var lastOrder = -1
    var onOverview: (() -> Void)?

    init(model: AppModel) { self.model = model; super.init(nibName: nil, bundle: nil) }
    required init?(coder: NSCoder) { nil }

    private var group: EngineSnapshot.Group? { model.catalog?.groups.first { $0.name == groupName } }

    func focus(group name: String?) {
        _ = view
        groupName = name
        search.stringValue = ""
        update()
        if model.connection == .connected, let index = rows.firstIndex(where: { $0.name == group?.current }) {
            list.table.scrollRowToVisible(index)
        }
    }

    func focusSearch() { search.window?.makeFirstResponder(search) }

    override func loadView() {
        view = NSView()
        automatic.pressed = { [weak self] in
            guard let self, let groupName else { return }
            model.choose(nil, group: groupName)
        }
        remember.pressed = { [weak self] in
            guard let self else { return }
            if model.connection == .disconnected {
                let alert = NSAlert()
                alert.messageText = "清除所有策略组的固定记录？"
                alert.informativeText = "下次连接将按配置选择节点。"
                alert.addButton(withTitle: "清除记录")
                alert.addButton(withTitle: "取消")
                guard alert.runModal() == .alertFirstButtonReturn, model.connection == .disconnected else { return }
            }
            model.toggleRememberedSelection(group)
        }
        probe.pressed = { [weak self] in
            guard let self, let groupName else { return }
            model.probe(group: groupName)
        }
        let heading = UIStyle.header("代理节点", detail: count, actions: [progress, remember, automatic, probe])
        UIStyle.popup(groups, label: "策略组", target: self, action: #selector(switchGroup))
        UIStyle.popup(order, label: "节点排序", target: self, action: #selector(update))
        order.addItems(withTitles: ["默认顺序", "延迟优先", "名称排序", "下载优先"])
        UIStyle.search(search, label: "搜索节点", placeholder: "名称、协议或传输", delegate: self)
        let filters = UIStyle.row([UIStyle.caption("策略组", size: 13), groups, mode, NSView(), search, order])
        groups.widthAnchor.constraint(equalTo: filters.widthAnchor, multiplier: 0.25).isActive = true
        search.widthAnchor.constraint(equalTo: filters.widthAnchor, multiplier: 0.28).isActive = true
        order.widthAnchor.constraint(equalToConstant: 116).isActive = true
        list.table.dataSource = self
        list.table.delegate = self
        list.table.target = self
        list.table.doubleAction = #selector(selectRow)
        list.table.onReturn = { [weak self] in self?.selectRow() }
        UIStyle.page([heading, UIStyle.line(), filters, list], in: view)
        update()
    }

    @objc func update() {
        guard isViewLoaded else { return }
        let query = search.stringValue.trimmingCharacters(in: .whitespacesAndNewlines)
        let current = model.catalogVersion
        let online = model.connection == .connected
        let status = online ? model.privateServer?.snapshot : nil
        let active = status.flatMap { $0.mode == .traffic || $0.selected != $0.configured ? $0.route : nil }
        if revision != current || renderedOnline != online || groupName != renderedGroup
            || renderedTransport != active
            || lastQuery != query || order.indexOfSelectedItem != lastOrder {
            let names = model.catalog?.groups.map(\.name) ?? []
            if names != groups.itemTitles {
                groups.removeAllItems()
                groups.addItems(withTitles: names)
            }
            if !names.contains(groupName ?? "") { groupName = model.catalog?.defaultGroup?.name }
            if let groupName { groups.selectItem(withTitle: groupName) }
            groups.toolTip = groupName
            groups.isEnabled = names.count > 1
            search.isEnabled = !names.isEmpty
            order.isEnabled = !names.isEmpty
            let changedFilter = groupName != renderedGroup || lastQuery != query || lastOrder != order.indexOfSelectedItem
            let prior = !changedFilter && rows.indices.contains(list.table.selectedRow) ? rows[list.table.selectedRow] : nil
            let group = self.group
            let nodes = group?.nodes ?? []
            renderedTransport = active
            rows = Self.filtered(nodes, query: query, order: order.indexOfSelectedItem,
                                 downloads: model.downloads, transport: active)
            revision = current
            renderedOnline = online
            renderedGroup = groupName
            lastQuery = query
            lastOrder = order.indexOfSelectedItem
            list.table.reloadData()
            if let prior, let index = rows.firstIndex(where: { $0.name == prior.name && $0.nodeId == prior.nodeId }) {
                list.table.selectRowIndexes(IndexSet(integer: index), byExtendingSelection: false)
            } else {
                list.table.deselectAll(nil)
            }
            if changedFilter { list.resetScroll() }
            count.stringValue = group == nil ? "" : query.isEmpty ? "\(nodes.count) 个节点" : "\(rows.count) / \(nodes.count) 个节点"
            mode.stringValue = group.map { online ? $0.selectionLabel : "仅浏览" } ?? ""
            mode.textColor = online && group?.adaptiveUnavailable == true ? UIStyle.warning : UIStyle.muted
            mode.toolTip = group?.kind == "adaptive"
                ? "按探测和实际建连表现选择新连接的线路，视频和下载还会参考实际传输速率。暂时排除的节点可通过测速恢复。"
                : nil
            mode.setAccessibilityHelp(mode.toolTip)
            list.empty.isHidden = !rows.isEmpty
            if names.isEmpty {
                list.empty.show("server.rack", "还没有节点列表", "刷新订阅后可查看节点，连接后可选择节点和测速。", pressed: onOverview)
            } else if nodes.isEmpty {
                list.empty.show("server.rack", "此策略组没有节点", "切换其他策略组，或检查订阅源。", pressed: nil)
            } else if rows.isEmpty {
                list.empty.show("magnifyingglass", "没有匹配的节点", "可搜索节点名称、协议或传输方式。", button: "清空搜索") { [weak self] in
                    self?.search.stringValue = ""
                    self?.update()
                }
            }
        }
        let testing = groupName.map(model.isProbing) ?? false
        let saved = group.map(model.session.remembers) ?? false
        remember.isHidden = online ? group?.fixedIdentity == nil : !model.session.hasRememberedSelections
        remember.isEnabled = !model.connection.changing && !model.profileBusy && !model.savingSelection
        remember.title = online ? (saved ? "取消记住" : "记住节点") : "清除固定记录"
        remember.symbolName = online && !saved ? "pin" : "pin.slash"
        remember.toolTip = online ? "下次连接时恢复这个策略组的固定节点。换节点或恢复自动后清除记录。" : "清除所有已记住的节点"
        automatic.isHidden = group?.fixed == nil
        automatic.isEnabled = model.connection == .connected && !model.savingSelection
        probe.isEnabled = testing || (model.connection == .connected && group?.nodes.isEmpty == false)
        probe.title = testing ? "取消测延迟" : "批量测延迟"
        probe.symbolName = testing ? "stop.fill" : "speedometer"
        progress.stringValue = groupName.flatMap { model.probeProgress[$0] }.map { "已测 \($0)" } ?? ""
        progress.isHidden = progress.stringValue.isEmpty
    }

    static func filtered(_ nodes: [EngineSnapshot.Node], query: String, order: Int,
                         downloads: [UInt64: AppModel.Download] = [:],
                         transport: PrivateTransports.Route? = nil) -> [EngineSnapshot.Node] {
        let matching = query.isEmpty ? nodes : nodes.filter {
            $0.name.localizedCaseInsensitiveContains(query) || $0.matchesProtocol(query)
                || ($0.kind == "fastway-mtls" && transport?.summary.localizedCaseInsensitiveContains(query) == true)
        }
        switch order {
        case 1: return matching.sorted { ($0.delay ?? .max) < ($1.delay ?? .max) }
        case 2: return matching.sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
        case 3:
            func speed(_ node: EngineSnapshot.Node) -> Double {
                node.nodeId.flatMap { downloads[$0]?.speed } ?? -1
            }
            return matching.sorted { speed($0) > speed($1) }
        default: return matching
        }
    }

    @objc private func switchGroup() {
        groupName = groups.titleOfSelectedItem
        search.stringValue = ""
        update()
    }

    @objc private func selectRow() {
        let selected = list.table.selectedRow
        guard rows.indices.contains(selected) else { return }
        choose(rows[selected])
    }

    private func choose(_ node: EngineSnapshot.Node) {
        guard model.connection == .connected, let groupName, node.available else { return }
        model.choose(node.name, group: groupName)
    }

    static func downloadConfirmation(_ name: String) -> NSAlert {
        let alert = NSAlert()
        alert.messageText = "测试「\(name)」的下载速度？"
        alert.informativeText = "仅通过这个节点向 speed.cloudflare.com 请求 1 MiB 数据，会消耗订阅流量。结果只代表本次请求，不会切换节点或改变分流。"
        alert.addButton(withTitle: "测试下载")
        alert.addButton(withTitle: "取消")
        return alert
    }

    func controlTextDidChange(_ notification: Notification) { update() }
    func numberOfRows(in tableView: NSTableView) -> Int { rows.count }
    func tableView(_ tableView: NSTableView, rowViewForRow row: Int) -> NSTableRowView? { DataRow() }

    func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row: Int) -> NSView? {
        guard rows.indices.contains(row) else { return nil }
        let node = rows[row]
        let cell = tableView.makeView(withIdentifier: NodeCell.id, owner: self) as? NodeCell ?? NodeCell()
        cell.update(node, online: model.connection == .connected, group: group,
                    transport: node.kind == "fastway-mtls" ? renderedTransport : nil,
                    result: node.nodeId.flatMap { model.downloads[$0] }, busy: model.measuringDownload)
        cell.download.pressed = { [weak self] in
            guard let self, let groupName else { return }
            let generation = model.generation
            let alert = Self.downloadConfirmation(node.name)
            guard alert.runModal() == .alertFirstButtonReturn, generation == model.generation else { return }
            model.measureDownload(node, group: groupName)
        }
        cell.pin.pressed = { [weak self] in self?.choose(node) }
        cell.probe.pressed = { [weak self] in
            guard let self, let groupName else { return }
            model.probe(node: node.name, group: groupName)
        }
        return cell
    }
}

@MainActor
private final class NodeCell: ListCell {
    static let id = NSUserInterfaceItemIdentifier("node-row")
    static let widths: [CGFloat?] = [nil, 126, 122, 154]
    private let region = UIStyle.label(size: 12, weight: .medium, color: UIStyle.muted)
    private let name = UIStyle.label(size: 14)
    private let badge = UIStyle.label(size: 11, weight: .semibold, color: UIStyle.green)
    private let kind = UIStyle.caption()
    private let network = UIStyle.caption(size: 11)
    private let bars = UIStyle.icon("chart.bar.fill", size: 12)
    private let delay = UIStyle.label(weight: .medium, monospaced: true)
    private let rate = UIStyle.caption(size: 11)
    let download = ActionButton("下载", style: .quiet)
    let pin = ActionButton("固定", symbol: "pin", style: .link)
    let probe = ActionButton("延迟", style: .quiet)

    init() {
        super.init(frame: .zero)
        identifier = Self.id
        textField = name
        badge.setContentCompressionResistancePriority(.required, for: .horizontal)
        region.font = .monospacedSystemFont(ofSize: 12, weight: .medium)
        region.widthAnchor.constraint(equalToConstant: 26).isActive = true
        let node = UIStyle.row([region, name, badge, NSView()], spacing: 8)
        let time = UIStyle.column([UIStyle.row([bars, delay, NSView()], spacing: 7), rate], spacing: 2)
        for button in [probe, download, pin] { button.compact = true }
        let actions = UIStyle.row([probe, download, pin, NSView()], spacing: 4)
        let transport = UIStyle.column([kind, network], spacing: 2)
        setContents(ListPane.columns([node, transport, time, actions], widths: Self.widths))
    }
    required init?(coder: NSCoder) { nil }

    func update(_ node: EngineSnapshot.Node, online: Bool, group: EngineSnapshot.Group?,
                transport: PrivateTransports.Route?, result: AppModel.Download?, busy: Bool) {
        let fixed = online && node.name == group?.fixed
        let excluded = online && node.excluded == true && !fixed
        let tag = online ? group?.badge(for: node) : nil
        let selected = tag != nil && !excluded
        let label = NodeLabel(node.name)
        region.isHidden = label.region == nil
        region.stringValue = label.region ?? ""
        name.stringValue = label.name
        name.toolTip = node.name
        name.font = .systemFont(ofSize: 14, weight: selected ? .semibold : .regular)
        name.textColor = selected ? UIStyle.green : node.available && !excluded ? UIStyle.ink : UIStyle.muted
        badge.isHidden = tag == nil
        badge.stringValue = tag ?? ""
        badge.textColor = excluded ? UIStyle.warning : UIStyle.green
        badge.toolTip = excluded ? "探测失败或连续建连失败。测速成功后会自动恢复，也可手动固定。" : nil
        kind.stringValue = transport?.label ?? node.protocolName
        network.stringValue = transport?.detail ?? node.packetLabel ?? ""
        network.isHidden = network.stringValue.isEmpty
        kind.toolTip = transport.map { "新连接    \($0.summary)\n配置文件\n\(node.protocolHelp)" } ?? node.protocolHelp
        network.toolTip = node.udp == true ? "该配置支持转发应用 UDP，实际可用性取决于节点和网络。" : kind.toolTip
        rate.stringValue = result?.text ?? ""
        rate.isHidden = result == nil
        rate.toolTip = "本次连接中通过该节点下载 1 MiB 的实测速率，不含握手时间。"
        download.isEnabled = online && !busy && node.available && node.nodeId != nil && node.kind != "fastway-mtls"
        download.setAccessibilityLabel("测试下载 \(node.name)")
        if node.isPrivacyMode {
            download.toolTip = "固定隐私模式不参与下载对比"
        } else {
            download.toolTip = node.kind == "fastway-mtls" ? "仅单个已配对的 H2 网关可在服务器页对比协议" : "通过该节点测试下载速率（1 MiB）"
        }
        if let ms = node.delay {
            delay.stringValue = "\(ms) ms"
            delay.textColor = ms < 120 ? UIStyle.green : ms < 260 ? UIStyle.warning : UIStyle.danger
        } else {
            delay.stringValue = !node.available ? "不支持" : node.tested ? "探测失败" : node.nodeId == nil ? "—" : "未测速"
            delay.textColor = node.tested || !node.available ? UIStyle.danger : UIStyle.muted
        }
        bars.contentTintColor = delay.textColor
        bars.isHidden = node.delay == nil
        pin.isEnabled = online && node.available && !fixed
        pin.setAccessibilityLabel("固定节点 \(node.name)")
        pin.toolTip = !online ? "连接后可固定节点" : fixed ? "点按上方的恢复自动以取消固定" : "固定到该节点"
        probe.isEnabled = online && node.available && node.nodeId != nil
        probe.setAccessibilityLabel("测速 \(node.name)")
        probe.toolTip = online ? "测量此节点的延迟" : "连接后可测速"
    }
}
