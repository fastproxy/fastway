import DesignSystem
import Domain
import Foundation
public import Observation
public import Session
public import SwiftUI

@Observable
public final class NodesDisplay {
    var selection: ProxyNode.ID?
    var order = NodeRows.latencyOrder
    var query = ""
    @ObservationIgnored let cache = NodeRowsCache()

    public init() {}
}

public struct NodesPage: View {
    private let session: SessionStore
    @Bindable private var display: NodesDisplay
    @Binding private var requestedGroup: String?
    @Binding private var isSearching: Bool
    @State private var downloadCandidate: ProxyNode?
    @State private var tableWidth: CGFloat = 0
    @FocusState private var isSearchFocused: Bool
    @AppStorage("nodes.showsInspector") private var showsInspector = true

    public init(session: SessionStore, display: NodesDisplay, group: Binding<String?>, isSearching: Binding<Bool>) {
        self.session = session
        self.display = display
        _requestedGroup = group
        _isSearching = isSearching
    }

    public var body: some View {
        Group {
            if let group = session.catalog.group(named: requestedGroup) ?? session.catalog.defaultGroup {
                content(group)
            } else {
                EmptyState(symbol: "server.rack", title: tr("No Nodes"))
            }
        }
        .navigationTitle(tr("Nodes"))
    }

    private func content(_ group: ProxyGroup) -> some View {
        let nodes = group.nodes.map { $0.tested(session.downloads) }
        let list = display.cache.rows(for: nodes, query: display.query, order: display.order)
        return VStack(spacing: 0) {
            if list.rows.isEmpty {
                emptyState(nodes: nodes)
            } else {
                LatencyStrip(
                    list: list, current: group.currentNode, selectedID: display.selection,
                    measurement: session.measurements[group.name], isLive: session.phase.isOnline
                )
                table(list.rows, group: group)
                    .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { tableWidth = $0 }
            }
        }
        .navigationSubtitle(subtitle(total: nodes.count, shown: list.rows.count))
        .toolbar { toolbar(group) }
        .searchable(text: $display.query, placement: .toolbar, prompt: tr("Name, protocol, or transport"))
        .searchFocused($isSearchFocused)
        .task(id: isSearching) {
            guard isSearching else { return }
            isSearchFocused = true
            isSearching = false
        }
        .inspector(isPresented: $showsInspector) {
            NodeInspector(
                session: session, group: group, node: nodes.first { $0.id == (display.selection ?? group.current) },
                testDownload: { downloadCandidate = $0 }
            )
            .inspectorColumnWidth(min: 230, ideal: 236, max: 320)
        }
        .confirmationDialog(
            downloadCandidate.map { tr("Test the download speed of “\($0.label.name)”?") } ?? "",
            item: $downloadCandidate
        ) { node in
            Button(tr("Test Download")) { session.measureDownload(node: node, in: group.name) }
            Button(tr("Cancel"), role: .cancel) {}
        } message: { _ in
            Text(tr("Fastway requests 1 MiB from speed.cloudflare.com through this node only, which uses subscription data. The current node and routing don’t change."))
        }
        .onChange(of: group.name) { display.selection = nil }
        .onDisappear { downloadCandidate = nil }
    }

    private func table(_ rows: [ProxyNode], group: ProxyGroup) -> some View {
        let showsDownloads = !session.downloads.isEmpty
        let isCompact = showsDownloads && tableWidth < 620
        var columns: [DataColumn<ProxyNode>] = [
            DataColumn(tr("Name"), sort: KeyPathComparator(\.name)),
            DataColumn(tr("Protocol"), width: isCompact ? 90 : 150, sort: KeyPathComparator(\.protocolName)),
            DataColumn(tr("Latency"), width: isCompact ? 72 : 118, alignment: .trailing, sort: KeyPathComparator(\.latencyOrder))
        ]
        if showsDownloads {
            columns.append(DataColumn(tr("Download"), width: 84, alignment: .trailing, sort: KeyPathComparator(\.downloadOrder)))
        }
        return DataList(rows, columns: columns, selection: .single($display.selection), order: $display.order) { node in
            NodeName(node: node, group: group, isLive: session.phase.isOnline)
            NodeProtocol(node: node, showsTransport: !isCompact)
            LatencyCell(node: node, isMeasuring: session.measuringNodes.contains(node.name), showsGauge: !isCompact)
            if showsDownloads { DownloadCell(result: node.download) }
        }
        .typeSelect(\.label.name)
        .onCopy { $0.map(\.name).joined(separator: "\n") }
        .menu { nodes in nodes.first.map { rowActions($0, group: group) } ?? [] }
        .onOpen { node in
            guard session.phase == .connected, group.canChoose(node) else { return }
            session.select(node: node.name, in: group.name)
        }
    }

    private func rowActions(_ node: ProxyNode, group: ProxyGroup) -> [DataAction] {
        let copy = DataAction(tr("Copy Name")) { Pasteboard.copy(node.name) }
        guard session.phase == .connected else { return [copy] }
        let canTest = node.isAvailable && node.engineID != nil && !session.measuringNodes.contains(node.name)
        let choose = group.canRestoreAutomatic && group.pinned == node.name
            ? DataAction(tr("Choose Automatically")) { session.select(node: nil, in: group.name) }
            : DataAction(pinTitle(group), isEnabled: group.canChoose(node)) { session.select(node: node.name, in: group.name) }
        return [
            choose,
            DataAction(tr("Test Latency"), isEnabled: canTest) { session.measure(node: node.name, in: group.name) },
            DataAction(tr("Test Download…"), isEnabled: node.canTestDownload && !session.isTestingDownload) { downloadCandidate = node },
            .divider,
            copy
        ]
    }

    @ToolbarContentBuilder private func toolbar(_ group: ProxyGroup) -> some ToolbarContent {
        ToolbarItem {
            Picker(tr("Group"), selection: Binding(get: { group.name }, set: { requestedGroup = $0 })) {
                ForEach(session.catalog.groups) { Text($0.name).tag($0.name) }
            }
            .help(tr("Group"))
            .disabled(session.catalog.groups.count < 2)
        }
        ToolbarSpacer(.fixed)
        ToolbarItem { action(group) }
        ToolbarSpacer(.fixed)
        ToolbarItem {
            Button(tr("Inspector"), systemImage: "sidebar.trailing") { showsInspector.toggle() }
                .help(showsInspector ? tr("Hide Inspector") : tr("Show Inspector"))
        }
    }

    @ViewBuilder private func action(_ group: ProxyGroup) -> some View {
        if !session.phase.isOnline && session.notice == nil {
            Button(session.connectionActionTitle, action: session.toggleConnection)
                .primaryToolbarAction()
                .disabled(!session.canToggleConnection)
                .help(tr("Connect to choose or test nodes."))
        } else if session.measurements[group.name] != nil {
            let title = tr("Stop Testing \(group.name)")
            Button(title, systemImage: "stop.fill") { session.cancelMeasurement(group: group.name) }.help(title)
        } else {
            let title = tr("Test All Nodes in \(group.name)")
            Button(title, systemImage: "speedometer") { session.measure(group: group.name) }
                .help(session.phase == .connected ? title : tr("Connect to choose or test nodes."))
                .disabled(session.phase != .connected || group.nodes.isEmpty)
        }
    }

    @ViewBuilder private func emptyState(nodes: [ProxyNode]) -> some View {
        if nodes.isEmpty {
            EmptyState(symbol: "server.rack", title: tr("Empty Group"))
        } else {
            EmptyState(symbol: "magnifyingglass", title: tr("No Matching Nodes")) {
                Button(tr("Clear Search")) { display.query = "" }
            }
        }
    }

    private func subtitle(total: Int, shown: Int) -> String {
        total == 0 ? "" : shown == total ? tr("\(total) nodes") : tr("\(shown) of \(total) nodes")
    }
}

final class NodeRowsCache {
    private var latest: (nodes: [ProxyNode], query: String, order: [KeyPathComparator<ProxyNode>], rows: NodeRows)?

    func rows(for nodes: [ProxyNode], query: String, order: [KeyPathComparator<ProxyNode>]) -> NodeRows {
        if let latest, latest.query == query, latest.order == order, latest.nodes == nodes {
            return latest.rows
        }
        let rows = NodeRows(nodes, query: query, order: order)
        latest = (nodes, query, order, rows)
        return rows
    }
}

final class NodeRows {
    static let latencyOrder = [KeyPathComparator(\ProxyNode.latencyOrder)]
    let rows: [ProxyNode]
    let byLatency: [ProxyNode]
    let medianMilliseconds: Int?
    let missing: Int
    let overflow: Int

    init(_ nodes: [ProxyNode], query: String, order: [KeyPathComparator<ProxyNode>]) {
        let term = query.trimmingCharacters(in: .whitespaces)
        let matches = term.isEmpty ? nodes : nodes.filter { $0.matches(term) }
        if order == Self.latencyOrder {
            rows = matches.sorted { $0.latencyOrder < $1.latencyOrder }
            byLatency = rows
        } else {
            rows = matches.sorted(using: order)
            byLatency = rows.sorted { $0.latencyOrder < $1.latencyOrder }
        }

        let measured = byLatency.prefix { $0.milliseconds != nil }
        missing = rows.count - measured.count
        overflow = measured.count { LatencyPlot.isOverflow($0.milliseconds) }
        if !measured.isEmpty,
           let lower = measured[(measured.count - 1) / 2].milliseconds,
           let upper = measured[measured.count / 2].milliseconds {
            medianMilliseconds = upper - (upper - lower) / 2
        } else {
            medianMilliseconds = nil
        }
    }
}

extension ProxyGroup {
    var canRestoreAutomatic: Bool { allowsAutomatic && pinned != nil }

    func canChoose(_ node: ProxyNode) -> Bool {
        node.isAvailable && pinned != node.name && (selection != .manual || current != node.name)
    }
}

func pinTitle(_ group: ProxyGroup) -> String {
    group.selection == .manual ? tr("Use in \(group.name)") : tr("Pin in \(group.name)")
}

private struct NodeName: View {
    let node: ProxyNode
    let group: ProxyGroup
    let isLive: Bool

    var body: some View {
        HStack(spacing: 10) {
            RegionBadge(region: node.label.region, isCurrent: isCurrent && isLive)
            Text(node.label.name)
                .fontWeight(.medium)
                .foregroundStyle(node.isAvailable ? Theme.Text.primary : Theme.Text.tertiary)
                .lineLimit(1)
                .help(node.name)
            if let mark {
                Label(mark.title, systemImage: mark.symbol)
                    .labelStyle(.iconOnly)
                    .font(.callout)
                    .foregroundStyle(isLive ? Theme.accent : Theme.Text.secondary)
                    .help(mark.title)
            }
            if node.isExcluded && isLive && node.name != group.pinned {
                Text(tr("Temporarily Excluded"))
                    .font(.callout)
                    .foregroundStyle(Theme.Status.warning)
                    .lineLimit(1)
                    .help(tr("Recent connections through this node failed. A successful latency test restores it."))
            }
            if node.name == group.separateBulk { Text(tr("Large Transfers")).font(.callout).foregroundStyle(Theme.Text.secondary).lineLimit(1) }
            if node.name == group.separateWebsite { Text(tr("Website")).font(.callout).foregroundStyle(Theme.Text.secondary) }
        }
    }

    private var isCurrent: Bool { node.name == group.current }

    private var mark: (title: String, symbol: String)? {
        if node.name == group.pinned { return (tr("Pinned"), "pin.fill") }
        guard isCurrent else { return nil }
        return isLive ? (tr("Current"), "checkmark") : (tr("Last Used"), "clock")
    }
}

private struct RegionBadge: View {
    let region: String?
    let isCurrent: Bool

    var body: some View {
        Group {
            if let region { Text(region).font(.display(11)) } else { Image(systemName: "globe").font(.callout) }
        }
        .foregroundStyle(isCurrent ? Theme.Text.onAccent : Theme.Text.secondary)
        .frame(width: 32, height: 20)
        .background(isCurrent ? Theme.accentFill : Theme.separator.opacity(0.55), in: .rect(cornerRadius: Theme.Radius.segment))
    }
}

private struct NodeProtocol: View {
    let node: ProxyNode
    let showsTransport: Bool

    var body: some View {
        HStack(spacing: 6) {
            Text(node.protocolName).foregroundStyle(Theme.Text.secondary)
            if showsTransport, node.network != nil {
                Text(node.transportName).font(.callout).foregroundStyle(Theme.Text.tertiary)
            }
        }
        .lineLimit(1)
        .help([node.protocolName, node.network == nil ? nil : node.transportName].compactMap { $0 }.joined(separator: "\n"))
    }
}

struct LatencyCell: View {
    let node: ProxyNode
    var isMeasuring = false
    var showsGauge = false

    var body: some View {
        if isMeasuring {
            HStack(spacing: 6) {
                ProgressView().controlSize(.mini)
                CellText(tr("Testing…"), isMuted: true)
            }
        } else {
            switch node.latency {
            case .measured(let value):
                HStack(spacing: 10) {
                    if showsGauge { LatencyGauge(milliseconds: value) }
                    Text(verbatim: "\(value) ms").fontWeight(.medium).monospacedDigit().foregroundStyle(Theme.Text.primary)
                        .frame(minWidth: showsGauge ? 58 : 0, alignment: .trailing)
                }
            case .timedOut: StatusLabel(tr("Timed Out"), tone: .warning)
            case .unsupported: StatusLabel(tr("Not Supported"), tone: .inactive)
            case .untested: CellText(tr("Not Tested"), isMuted: true)
            case .notApplicable: CellText("—", isMuted: true)
            }
        }
    }
}

struct DownloadCell: View {
    let result: DownloadTest?

    var body: some View {
        switch result {
        case .testing:
            ProgressView().controlSize(.mini).accessibilityLabel(tr("Testing…"))
        case .failed: StatusLabel(tr("Failed"), tone: .warning)
        case .measured(let rate): CellText(ScaledQuantity.rate(rate).text).fontWeight(.medium)
        case nil: CellText("—", isMuted: true)
        }
    }
}
