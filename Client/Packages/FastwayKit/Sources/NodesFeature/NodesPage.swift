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
    @ObservationIgnored private var group: String?

    public init() {}

    func show(group: String) {
        guard self.group != group else { return }
        self.group = group
        if selection != nil { selection = nil }
        if !query.isEmpty { query = "" }
    }
}

public struct NodesPage: View {
    private let session: SessionStore
    @Bindable private var display: NodesDisplay
    @Binding private var requestedGroup: String?
    @Binding private var isSearching: Bool
    @State private var downloadCandidate: ProxyNode?
    @State private var tableWidth: CGFloat = 0
    @State private var confirmsClear = false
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
                content(group, route: session.privateServer?.status?.routeSummary)
            } else {
                EmptyState(symbol: "server.rack", title: tr("No Nodes"))
            }
        }
        .navigationTitle(tr("Nodes"))
        .task(id: session.privateServer.map(ObjectIdentifier.init)) { await session.privateServer?.watchStatus() }
    }

    private func content(_ group: ProxyGroup, route: String?) -> some View {
        let nodes = group.nodes.map { $0.tested(session.downloads) }
        let list = display.cache.rows(for: nodes, query: display.query, order: display.order, route: route)
        return VStack(spacing: 0) {
            if !nodes.isEmpty {
                LatencyStrip(
                    list: list, current: group.currentNode, selectedID: display.selection,
                    measurement: session.measurements[group.name], isLive: session.phase.isOnline
                )
            }
            groupPicker(group)
            if list.rows.isEmpty {
                emptyState(nodes: nodes).frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                table(list.rows, group: group, route: route)
                    .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { tableWidth = $0 }
            }
        }
        .navigationSubtitle(subtitle(total: nodes.count, shown: list.rows.count))
        .toolbar { toolbar(group) }
        .pageSearch(text: $display.query, isSearching: $isSearching, prompt: tr("Name, protocol, or transport"))
        .inspector(isPresented: $showsInspector) {
            NodeInspector(
                session: session, group: group, node: nodes.first { $0.id == display.selection } ?? nodes.first { $0.id == group.current },
                route: route, testDownload: { downloadCandidate = $0 }
            )
            .inspectorColumnWidth(min: 230, ideal: 236, max: 320)
        }
        .confirmDownload(candidate: $downloadCandidate) { node in
            session.measureDownload(node: node, in: group.name)
        }
        .onChange(of: group.name, initial: true) {
            display.show(group: group.name)
            downloadCandidate = nil
        }
        .onDisappear { downloadCandidate = nil }
    }

    private func groupPicker(_ group: ProxyGroup) -> some View {
        Picker(tr("Group"), selection: Binding(get: { group.name }, set: { requestedGroup = $0 })) {
            ForEach(session.catalog.groups) { Text($0.name).tag($0.name) }
        }
        .labelsHidden()
        .help(tr("Group"))
        .disabled(session.catalog.groups.count < 2)
        .frame(maxWidth: 260, alignment: .leading)
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal, Theme.Spacing.page)
        .padding(.top, group.nodes.isEmpty ? Theme.Spacing.card : 0)
        .padding(.bottom, 8)
    }

    private func table(_ rows: [ProxyNode], group: ProxyGroup, route: String?) -> some View {
        let showsDownloads = !session.downloads.isEmpty
        let isCompact = showsDownloads && tableWidth < 620
        let measuring = session.measuringNodes
        let isLive = session.phase.isOnline
        var columns: [DataColumn<ProxyNode>] = [
            DataColumn("name", tr("Name"), width: .fill(240, min: 120, weight: 3), sort: KeyPathComparator(\.name)),
            DataColumn("protocol", tr("Protocol"), width: .fill(140, min: 72), sort: KeyPathComparator(\.protocolName)),
            DataColumn("latency", tr("Latency"), width: isCompact ? .fixed(112) : .sized(124, min: 72), alignment: .trailing, sort: KeyPathComparator(\.latencyOrder))
        ]
        if showsDownloads {
            columns.append(DataColumn("download", tr("Download"), width: .sized(92, min: 72), alignment: .trailing, sort: KeyPathComparator(\.downloadOrder)))
        }
        return DataList("nodes", rows: rows, columns: columns, selection: .single($display.selection), order: $display.order) { node in
            nodeCells(
                node, group: group, route: route, isLive: isLive, isMeasuring: measuring.contains(node.name),
                isCompact: isCompact, showsDownloads: showsDownloads
            )
        }
        .searching(display.query, scope: [group.name, display.query])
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
            Menu {
                Button(tr("Original Order")) { display.order = [] }
                Button(tr("Latency")) { display.order = NodeRows.latencyOrder }
                Button(tr("Name")) { display.order = [KeyPathComparator(\.name)] }
                if !session.downloads.isEmpty {
                    Button(tr("Download")) { display.order = [KeyPathComparator(\.downloadOrder)] }
                }
            } label: {
                Label(tr("Sort Nodes"), systemImage: "arrow.up.arrow.down")
            }
            .help(tr("Sort Nodes"))
        }
        ToolbarItem {
            if session.phase == .disconnected && session.hasRememberedSelections {
                Button { confirmsClear = true } label: { Label(tr("Clear Selections"), systemImage: "pin.slash") }
                    .disabled(!session.canEditProfile || session.savingSelection)
                    .help(tr("Clear Selections"))
                    .alert(isPresented: $confirmsClear) {
                        Alert(title: Text(tr("Clear remembered nodes for all groups?")),
                              message: Text(tr("The next connection will use the configuration’s selections.")),
                              primaryButton: .destructive(Text(tr("Clear Selections")), action: session.clearRememberedSelections),
                              secondaryButton: .cancel(Text(tr("Cancel"))))
                    }
            }
        }
        ToolbarItem { action(group) }
        ToolbarItem {
            Button { showsInspector.toggle() } label: { Label(tr("Inspector"), systemImage: "sidebar.trailing") }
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
            Button { session.cancelMeasurement(group: group.name) } label: { Label(title, systemImage: "stop.fill") }.help(title)
        } else {
            let title = tr("Test All Nodes in \(group.name)")
            Button { session.measure(group: group.name) } label: { Label(title, systemImage: "speedometer") }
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
    private var latest: (nodes: [ProxyNode], query: String, order: [KeyPathComparator<ProxyNode>], route: String?, rows: NodeRows)?

    func rows(for nodes: [ProxyNode], query: String, order: [KeyPathComparator<ProxyNode>], route: String? = nil) -> NodeRows {
        if let latest, latest.query == query, latest.order == order, latest.route == route, latest.nodes == nodes {
            return latest.rows
        }
        let rows = NodeRows(nodes, query: query, order: order, route: route)
        latest = (nodes, query, order, route, rows)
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

    init(_ nodes: [ProxyNode], query: String, order: [KeyPathComparator<ProxyNode>], route: String? = nil) {
        let term = query.trimmingCharacters(in: .whitespaces)
        let matches = term.isEmpty ? nodes : nodes.filter {
            $0.matches(term) || ($0.kind == "fastway-mtls" && route?.localizedCaseInsensitiveContains(term) == true)
        }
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

private func nodeCells(
    _ node: ProxyNode, group: ProxyGroup, route: String?, isLive: Bool, isMeasuring: Bool, isCompact: Bool, showsDownloads: Bool
) -> [DataCell] {
    let isCurrent = node.name == group.current
    var name: [DataElement] = [
        .badge(node.label.region, isActive: isCurrent && isLive),
        .text(node.label.name, .strong, node.isAvailable ? .primary : .tertiary, truncatesMiddle: true).searchable
    ]
    var states: [String] = []
    if node.name == group.pinned {
        name.append(.symbol("pin.fill", isLive ? .accent : .secondary))
        states.append(tr("Pinned"))
    } else if isCurrent {
        name.append(.symbol(isLive ? "checkmark" : "clock", isLive ? .accent : .secondary))
        states.append(isLive ? tr("Current") : tr("Last Used"))
    }
    if node.isExcluded && isLive && node.name != group.pinned {
        name.append(.text(tr("Temporarily Excluded"), .caption, .warning))
        states += [tr("Temporarily Excluded"), tr("Recent connections through this node failed. A successful latency test restores it.")]
    }
    if node.name == group.separateBulk {
        name.append(.text(tr("Large Transfers"), .caption, .secondary))
        states.append(tr("Large Transfers"))
    }
    if node.name == group.separateWebsite {
        name.append(.text(tr("Website"), .caption, .secondary))
        states.append(tr("Website"))
    }
    let activeRoute = node.kind == "fastway-mtls" ? route : nil
    var transport: [DataElement] = [.text(activeRoute ?? node.protocolName, .body, .secondary).searchable]
    if !isCompact, activeRoute == nil, node.network != nil { transport.append(.text(node.transportName, .caption, .tertiary).searchable.optional) }
    var cells = [
        DataCell(
            name, spacing: 10, help: ([node.name] + states).joined(separator: "\n"),
            label: ([node.label.region, node.label.name].compactMap { $0 } + states).joined(separator: " ")
        ),
        DataCell(transport, help: [activeRoute, node.protocolName, node.network == nil ? nil : node.transportName].compactMap { $0 }.joined(separator: "\n")),
        latencyCell(node, isMeasuring: isMeasuring, isCompact: isCompact)
    ]
    if showsDownloads { cells.append(downloadCell(node.download)) }
    return cells
}

private func latencyCell(_ node: ProxyNode, isMeasuring: Bool, isCompact: Bool) -> DataCell {
    if isMeasuring { return DataCell(.spinner, .text(tr("Testing…"), .body, .secondary)) }
    return switch node.latency {
    case .measured(let value):
        isCompact
            ? DataCell(.text("\(value) ms", .strong))
            : DataCell(.gauge(milliseconds: value).optional, .text("\(value) ms", .strong, minimum: 58), spacing: 10)
    case .timedOut: DataCell(DataElement.status(tr("Timed Out"), .warning))
    case .unsupported: DataCell(DataElement.status(tr("Not Supported"), .inactive))
    case .untested: DataCell(.text(tr("Not Tested"), .body, .secondary))
    case .notApplicable: DataCell(.text("—", .body, .secondary))
    }
}

private func downloadCell(_ result: DownloadTest?) -> DataCell {
    switch result {
    case .testing: DataCell(.spinner, label: tr("Testing…"))
    case .failed: DataCell(DataElement.status(tr("Failed"), .warning))
    case .measured(let rate): DataCell(.text(ScaledQuantity.rate(rate).text, .strong))
    case nil: DataCell(.text("—", .body, .secondary))
    }
}

struct LatencyCell: View {
    let node: ProxyNode
    var isMeasuring = false

    var body: some View {
        if isMeasuring {
            HStack(spacing: 6) {
                ProgressView().controlSize(.mini)
                CellText(tr("Testing…"), isMuted: true)
            }
        } else {
            switch node.latency {
            case .measured(let value):
                Text(verbatim: "\(value) ms").fontWeight(.medium).monospacedDigit().foregroundStyle(Theme.Text.primary).lineLimit(1)
            case .timedOut: StatusLabel(tr("Timed Out"), tone: .warning)
            case .unsupported: StatusLabel(tr("Not Supported"), tone: .inactive)
            case .untested: CellText(tr("Not Tested"), isMuted: true)
            case .notApplicable: CellText("—", isMuted: true)
            }
        }
    }
}

private extension View {
    @ViewBuilder
    func confirmDownload(candidate: Binding<ProxyNode?>, start: @escaping (ProxyNode) -> Void) -> some View {
        let title = candidate.wrappedValue.map { tr("Test the download speed of “\($0.label.name)”?") } ?? ""
        let message = Text(tr("Fastway requests 1 MiB from speed.cloudflare.com through this node only, which uses subscription data. The current node and routing don’t change."))
        confirmationDialog(title, item: candidate) { node in
            Button(tr("Test Download")) { start(node) }
            Button(tr("Cancel"), role: .cancel) {}
        } message: { _ in message }
    }
}
