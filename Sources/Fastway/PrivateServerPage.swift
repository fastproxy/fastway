import AppKit
import FastwayCore

extension PrivateTransports.Mode {
    var title: String {
        switch self {
        case .default: "默认 H2"
        case .manual: "手动指定"
        case .traffic: "按流量分流"
        case .smart: "智能选择"
        case .fastest: "极速优先"
        case .latency: "低延迟优先"
        case .stable: "稳定优先"
        }
    }

    var hint: String {
        switch self {
        case .default: "优先使用 H2，保留配置中的备用策略。"
        case .manual: "仅使用所选协议，不启用备用。"
        case .traffic: "浏览和 AI 走 H2，已识别的视频和下载走 WireGuard。"
        case .smart: "综合吞吐量、延迟和稳定性，不启用备用。"
        case .fastest: "优先选择实测吞吐量高的协议，不启用备用。"
        case .latency: "优先选择首字节响应快的协议，不启用备用。"
        case .stable: "优先选择成功率高、延迟波动小的协议，不启用备用。"
        }
    }
}

@MainActor
final class PrivateServerPage: NSViewController, NSTableViewDataSource, NSTableViewDelegate {
    var onOverview: (() -> Void)?
    var onManageNodes: ((String?) -> Void)?
    private weak var server: PrivateServerSession?
    private var policy: PrivateTransports.Policy?
    private var online = false
    private var routingHint: String?
    private var items = [PrivateComparison]()
    private var rebuilding = false

    private let empty = EmptyState()
    private let dashboard = NSView()
    private let endpoint = UIStyle.caption(size: 13)
    private let authentication = UIStyle.caption()
    private lazy var security = UIStyle.row([UIStyle.icon("checkmark.shield.fill"), authentication])
    private let configured = UIStyle.label(size: 14, weight: .semibold)
    private let selected = UIStyle.label(size: 14, weight: .semibold, color: UIStyle.green)
    private let negotiated = UIStyle.label(size: 14, weight: .semibold)
    private let detailTitle = UIStyle.caption()
    private let detail = UIStyle.label(size: 14, weight: .semibold)
    private let selectionTitle = UIStyle.caption()
    private let mode = NSPopUpButton()
    private let transport = NSPopUpButton()
    private let hint = UIStyle.caption(size: 13)
    private let apply = ActionButton("应用设置")
    private let note = UIStyle.caption()

    private lazy var tabs = UIStyle.segmented(["性能对比", "测速历史"], width: 76, target: self, action: #selector(switchTab))
    private let order = NSPopUpButton()
    private let history = NSPopUpButton()
    private let progress = UIStyle.caption()
    private let paired = ActionButton("对比 H2 与 WireGuard", style: .link)
    private let compare = ActionButton("测速所选")
    private let all = ActionButton("全部测速", symbol: "speedometer", style: .primary)
    private let firstColumn = UIStyle.label("协议", size: 12, weight: .medium, color: UIStyle.muted)
    private lazy var list = ListPane(label: "私人协议测速", rowHeight: 40, header: ComparisonCell.heading(first: firstColumn))
    private let activity = UIStyle.label(monospaced: true)
    private let disclosure = UIStyle.caption()

    private var showingHistory: Bool { tabs.selectedSegment == 1 }
    private var rows: [PrivateTransports.Row] { server?.snapshot?.rows ?? [] }
    private var chosen: [String] {
        if showingHistory { return [historyID].compactMap { $0 } }
        return list.table.selectedRowIndexes.compactMap { items.indices.contains($0) ? items[$0].id : nil }
    }
    private var historyID: String? { history.selectedItem?.representedObject as? String }

    override func loadView() {
        view = NSView()
        let header = UIStyle.header("私人服务器", detail: endpoint, actions: [security])
        let body = NSView()
        UIStyle.page([header, UIStyle.line(), body], in: view)
        UIStyle.pin(empty, in: body)
        UIStyle.pin(dashboard, in: body)
        UIStyle.popup(mode, label: "协议选择方式", target: self, action: #selector(updatePolicy))
        UIStyle.popup(transport, label: "手动协议", target: self, action: #selector(updatePolicy))
        let controls = UIStyle.row([mode, transport, hint, apply])
        mode.widthAnchor.constraint(equalToConstant: 132).isActive = true
        transport.widthAnchor.constraint(equalToConstant: 200).isActive = true
        apply.pressed = { [weak self] in
            guard let self, let draft, online else { return }
            server?.send(.select(draft))
        }
        let choices = UIStyle.column([controls, note], spacing: 7)

        tabs.setAccessibilityLabel("协议测速视图")
        UIStyle.popup(order, label: "协议排序", target: self, action: #selector(reloadList))
        order.addItems(withTitles: PrivateComparison.Order.allCases.map(\.title))
        UIStyle.popup(history, label: "历史记录协议", target: self, action: #selector(reloadList))
        order.widthAnchor.constraint(equalToConstant: 130).isActive = true
        history.widthAnchor.constraint(equalToConstant: 184).isActive = true
        paired.compact = true
        paired.toolTip = "仅测试 H2 和 WireGuard，约 2.5 MiB。WireGuard 通过隧道解析域名。智能选择会根据实测结果重新评估新连接。"
        paired.pressed = { [weak self] in
            guard let self, online, !showingHistory, paired.isEnabled else { return }
            let pair = PrivateTransports.pair
            let indexes = items.indices.filter { pair.contains(items[$0].id) }
            guard indexes.count == pair.count else { return }
            list.table.selectRowIndexes(IndexSet(indexes), byExtendingSelection: false)
            list.table.scrollRowToVisible(indexes[0])
            server?.send(.compare(pair))
        }
        let actions = UIStyle.row([tabs, order, history, paired, NSView(), progress, compare, all])
        compare.pressed = { [weak self] in
            guard let self, online, !chosen.isEmpty else { return }
            server?.send(.compare(chosen))
        }
        all.pressed = { [weak self] in
            guard let self, online, let running = server?.snapshot?.running else { return }
            server?.send(running ? .cancel : .compare(nil))
        }
        list.table.allowsMultipleSelection = true
        list.table.delegate = self
        list.table.dataSource = self
        list.table.target = self
        list.table.doubleAction = #selector(showHistory)
        list.table.onReturn = { [weak self] in self?.showHistory() }
        let footer = UIStyle.column([activity, disclosure], spacing: 6)
        let sections = UIStyle.column([statusCard(), choices, UIStyle.line(), actions, list, footer], spacing: 14)
        UIStyle.pin(sections, in: dashboard)
    }

    private func statusCard() -> NSView {
        let box = Surface(UIStyle.background, radius: 12)
        let fields = [(UIStyle.caption("配置文件"), configured), (selectionTitle, selected),
                      (UIStyle.caption("最近协商"), negotiated), (detailTitle, detail)]
        let bar = UIStyle.row(fields.map { UIStyle.column([$0, $1], spacing: 6) }, spacing: 14)
        bar.distribution = .fillEqually
        UIStyle.pin(bar, in: box, horizontal: 16, vertical: 14)
        return box
    }

    func update(server: PrivateServerSession?, connection: AppModel.Connection, snapshot: EngineSnapshot?) {
        _ = view
        if self.server !== server {
            self.server = server
            policy = nil
            items.removeAll()
            list.table.reloadData()
            tabs.selectedSegment = 0
            order.selectItem(at: 0)
            list.resetScroll()
        }
        online = connection == .connected
        let ready = server?.snapshot?.rows.isEmpty == false && online
        dashboard.isHidden = !ready
        empty.isHidden = ready
        security.isHidden = !ready
        endpoint.stringValue = ready ? snapshot?.displayedNode?.name ?? "" : ""
        endpoint.toolTip = endpoint.stringValue
        guard let server, let status = server.snapshot, ready else {
            items.removeAll()
            list.table.reloadData()
            if connection.changing {
                empty.show("network", connection.title, "连接后可查看私人服务器的传输模式。", pressed: nil)
            } else if !online {
                empty.show("power", "未连接", "请先连接私人服务器。", pressed: onOverview)
            } else if let node = snapshot?.privacyNode {
                if snapshot?.mode == .direct {
                    empty.show("exclamationmark.triangle", "当前为全局直连",
                               "流量不会经过隐私网关。请在概览中切回规则或全局代理。", pressed: onOverview)
                } else {
                    empty.show("lock.shield", node.protocolName,
                               "私人连接失败时不会切换其他线路。连接明细已隐藏。显式直连规则仍然生效。", pressed: nil)
                }
            } else if let server, !server.unavailable, server.snapshot == nil {
                empty.show("server.rack", "正在读取协议", server.message ?? "正在获取私人服务器状态。", pressed: nil)
            } else if let group = snapshot?.groups.first(where: { group in
                group.nodes.contains { $0.kind == "fastway-mtls" && $0.available }
            }) {
                let detail = group.kind == "adaptive"
                    ? "自适应策略为每条新连接选择线路。可在节点页查看主线、大流量线路和暂时排除的节点。"
                    : "此配置按策略组选择私人线路。请在节点页选择网关或测量延迟。"
                empty.show("server.rack", "私人线路由策略组管理", detail, button: "查看节点") { [weak self] in
                    self?.onManageNodes?(group.name)
                }
            } else {
                empty.show("server.rack", "当前配置不支持协议切换", "请使用只有一个 fastway-mtls 节点、network 为 h2 的本地配置。", pressed: onOverview)
            }
            return
        }

        let route = status.route
        authentication.stringValue = route.authentication
        authentication.toolTip = authentication.stringValue
        configured.stringValue = "network: \(status.configured)"
        configured.toolTip = "type: fastway-mtls\n\(configured.stringValue)"
        selectionTitle.stringValue = "新连接 · \(status.mode.title)"
        selected.stringValue = route.label
        selected.toolTip = selected.stringValue
        negotiated.stringValue = status.negotiatedName ?? "等待新连接"
        negotiated.toolTip = "最近一次成功的私人连接 · \(negotiated.stringValue)，不含测速"
        if status.mode == .traffic {
            detailTitle.stringValue = "最近流量类型"
            detail.stringValue = status.lastTrafficLabel ?? "—"
        } else {
            detailTitle.stringValue = "多路复用"
            detail.stringValue = status.selectedRow?.multiplexed == true ? "支持" : "不支持"
        }

        let menuChanged = transport.itemArray.compactMap { $0.representedObject as? String } != rows.map(\.id)
        if menuChanged || policy == nil {
            mode.removeAllItems()
            for option in status.availableModes {
                mode.addItem(withTitle: option.title)
                mode.lastItem?.representedObject = option
            }
            for popup in [transport, history] {
                popup.removeAllItems()
                for row in rows {
                    popup.addItem(withTitle: row.label)
                    popup.lastItem?.representedObject = row.id
                }
            }
        }
        if menuChanged || policy != status.policy {
            policy = status.policy
            mode.selectItem(withTitle: status.mode.title)
            transport.selectItem(at: rows.firstIndex { $0.id == status.selected } ?? 0)
        }
        routingHint = switch snapshot?.mode {
        case .direct: "当前为直连模式，所选协议只用于主动测速。"
        case .global: "全局模式跳过直连规则。要让国内和局域网直连，请切换到规则模式。"
        default: snapshot?.standby?.state == .active ? "备用线路有活动连接，已有连接不受切换影响。" : nil
        }
        updatePolicy()
        reloadList()
    }

    private var draft: PrivateTransports.Policy? {
        guard let option = mode.selectedItem?.representedObject as? PrivateTransports.Mode,
              let id = transport.selectedItem?.representedObject as? String else { return nil }
        return .init(mode: option, transport: id)
    }

    @objc private func updatePolicy() {
        guard let draft, let server else { return }
        transport.isHidden = draft.mode != .manual
        let busy = server.pending != nil
        mode.isEnabled = online && !busy
        transport.isEnabled = mode.isEnabled
        apply.isEnabled = mode.isEnabled && draft != policy
        hint.stringValue = switch draft.protocol {
        case "socks4": "仅支持 IPv4 地址，域名连接会失败。"
        case "wireguard": "独立密钥，仅支持 IPv4，不启用备用。"
        default: draft.mode.hint
        }
        hint.toolTip = hint.stringValue
        let scope = "仅对本次会话的新连接生效。"
        let rule = switch draft.mode {
        case .manual where draft.protocol == "wireguard": "WireGuard 通过隧道解析域名。"
        case .traffic: "直连规则不变，无备用。普通连接收满 8 MiB 后，同域名同端口走 WireGuard 10 分钟。"
        case .default, .manual: "切换时已有连接继续使用原协议。"
        default: "依据近 30 分钟内 H2 和其他协议的完整对比结果选择，缺少结果时从 H2 开始。"
        }
        note.stringValue = server.message ?? routingHint ?? scope + rule
        note.textColor = server.message == nil && routingHint == nil ? UIStyle.muted : UIStyle.warning
        note.toolTip = note.stringValue
    }

    @objc private func showHistory() {
        guard !showingHistory, !chosen.isEmpty else { return }
        tabs.selectedSegment = 1
        switchTab()
    }

    @objc private func switchTab() {
        guard let snapshot = server?.snapshot else { return }
        if showingHistory {
            let row = list.table.selectedRow
            let id = items.indices.contains(row) ? items[row].id : snapshot.selected
            history.selectItem(at: rows.firstIndex { $0.id == id } ?? 0)
        }
        reloadList()
        if !showingHistory, let index = items.firstIndex(where: { $0.id == historyID }) {
            list.table.selectRowIndexes(IndexSet(integer: index), byExtendingSelection: false)
            list.table.scrollRowToVisible(index)
        } else {
            list.resetScroll()
        }
    }

    @objc private func reloadList() {
        guard let status = server?.snapshot else { return }
        let historical = showingHistory ? rows.first { $0.id == historyID } : nil
        let sort = PrivateComparison.Order(rawValue: order.indexOfSelectedItem) ?? .original
        let next = PrivateComparison.rows(status, order: sort, history: historical)
        history.isHidden = !showingHistory
        order.isHidden = showingHistory
        firstColumn.stringValue = showingHistory ? "测速时间" : "协议"
        list.empty.isHidden = !next.isEmpty
        if next.isEmpty { list.empty.show("clock", "暂无测速记录", "本次会话中暂无该协议的测速结果。", pressed: nil) }
        if items != next {
            let previous = Set(chosen)
            rebuilding = true
            items = next
            list.table.reloadData()
            list.table.allowsMultipleSelection = !showingHistory
            if !showingHistory {
                let selection = previous.isEmpty ? Set(status.activeIDs) : previous
                let indexes = items.indices.filter { selection.contains(items[$0].id) }
                list.table.selectRowIndexes(IndexSet(indexes), byExtendingSelection: false)
            }
            rebuilding = false
        }
        updateActions()
    }

    private func updateActions() {
        guard let server, let status = server.snapshot else { return }
        let ids = chosen
        let canAct = online && server.pending == nil
        progress.stringValue = status.running ? "已完成 \(status.completed) / \(status.total)" : ""
        all.title = status.running ? "停止测速" : "全部测速"
        all.symbolName = status.running ? "stop.fill" : "speedometer"
        all.isEnabled = canAct
        all.toolTip = status.running ? "停止测速，保留已完成的记录" : "经私人服务器测试 \(rows.count) 项，约 \(String(format: "%.2f", Double(rows.count) * 1.25)) MiB"
        paired.isHidden = showingHistory || status.running || !status.hasPair
        paired.isEnabled = canAct && !paired.isHidden
        compare.isHidden = status.running
        compare.isEnabled = canAct && !status.running && !ids.isEmpty
        compare.toolTip = "仅测速选中的 \(ids.count) 个协议"
        if ids.count == 1, let row = rows.first(where: { $0.id == ids[0] }) {
            let success = PrivateComparison.percentage(row.successes, of: row.attempts)
            let reuse = PrivateComparison.percentage(row.reused, of: row.successes)
            let failure = row.lastFailure.map { "    ·    最近失败 \(PrivateComparison.failure($0))" } ?? ""
            let counts = row.attempts == 0 ? "暂无实际连接" : "实际连接成功 \(row.successes)/\(row.attempts)（\(success)）    ·    复用率 \(reuse)"
            let port = row.udpEndpoint.map { "    ·    \($0)" } ?? ""
            activity.stringValue = "\(row.label)\(port)    ·    \(counts)" + failure
        } else {
            activity.stringValue = "已选 \(ids.count) 个协议    ·    按住 ⌘ 点选多项，双击协议查看历史。"
        }
        activity.toolTip = activity.stringValue
        let dns = rows.contains { $0.id == "socks4" } ? "仅 SOCKS4 测速用本机 DNS 解析此域名。" : ""
        let tip = showingHistory ? "每项保留最近 8 次。" : "按住 ⌘ 可多选。"
        disclosure.stringValue = "测速经私人服务器访问 speed.cloudflare.com，每项约 1.25 MiB。\(dns)\(tip)"
        disclosure.toolTip = disclosure.stringValue
    }

    func numberOfRows(in tableView: NSTableView) -> Int { items.count }

    func tableViewSelectionDidChange(_ notification: Notification) {
        if !rebuilding { updateActions() }
    }

    func tableView(_ tableView: NSTableView, rowViewForRow row: Int) -> NSTableRowView? { DataRow() }

    func tableView(_ tableView: NSTableView, viewFor column: NSTableColumn?, row: Int) -> NSView? {
        let key = NSUserInterfaceItemIdentifier("comparison")
        let cell = tableView.makeView(withIdentifier: key, owner: self) as? ComparisonCell ?? ComparisonCell()
        cell.identifier = key
        cell.update(items[row])
        return cell
    }
}
