import DesignSystem
public import Domain
public import Session
public import SwiftUI

public struct PrivateServerPage: View {
    private let session: SessionStore
    private let showNodes: (String) -> Void

    public init(session: SessionStore, showNodes: @escaping (String) -> Void) {
        self.session = session
        self.showNodes = showNodes
    }

    public var body: some View {
        Group {
            if session.phase.isOnline, let server = session.privateServer {
                ServerContent(session: session, server: server, fallback: placeholder)
                    .id(ObjectIdentifier(server))
            } else {
                placeholder
            }
        }
        .navigationTitle(tr("Private Server"))
    }

    @ViewBuilder private var placeholder: some View {
        if session.phase.isChanging {
            EmptyState(symbol: "lock.shield", title: session.phase.title)
        } else if let node = privacyNode {
            EmptyState(symbol: "lock.shield", title: node.protocolName) {
                Text(session.mode == .direct
                    ? tr("Direct mode bypasses the privacy gateway. Choose Rule or Global mode on Overview.")
                    : tr("Connection details are hidden. If the private connection fails, it won’t switch routes. Explicit direct rules still apply in Rule mode."))
                    .multilineTextAlignment(.center).frame(maxWidth: 420)
            }
        } else if let group = session.catalog.privateGroup {
            EmptyState(symbol: "server.rack", title: tr("Private gateways are managed by the group")) {
                VStack(spacing: 12) {
                    Text(group.kind == "adaptive"
                        ? tr("Adaptive routing chooses a path for each new connection. Check the current, large transfer and excluded nodes.")
                        : tr("Choose a gateway or test latency on Nodes."))
                        .multilineTextAlignment(.center).frame(maxWidth: 420)
                    Button(tr("Show Nodes")) { showNodes(group.name) }
                }
            }
        } else {
            UnsupportedPrivateServer {
                Button(session.connectionActionTitle) { session.disconnect() }
                    .help(tr("Disconnect to import a local configuration."))
            }
        }
    }

    private var privacyNode: ProxyNode? {
        guard session.quality != nil, session.catalog.providers.isEmpty else { return nil }
        return session.catalog.groups.lazy.compactMap { group in
            group.nodes.first { $0.kind == "fastway-mtls" && ($0.network == "fwp-wg" || $0.network == "fwp-h3") }
        }.first
    }
}

extension Catalog {
    public nonisolated var privateGroup: ProxyGroup? {
        groups.first { $0.nodes.contains { $0.kind == "fastway-mtls" && $0.isAvailable } }
    }
}

private struct ServerContent<Fallback: View>: View {
    let session: SessionStore
    let server: PrivateServerStore
    let fallback: Fallback

    var body: some View {
        Group {
            if let status = server.status, !status.protocols.isEmpty {
                PrivateServerDashboard(session: session, server: server, status: status)
            } else if server.isUnavailable || server.status != nil {
                fallback
            } else {
                EmptyState(symbol: "lock.shield",
                           title: server.issue == nil ? tr("Reading Protocols…") : tr("Status unavailable. Retrying…"))
            }
        }
        .navigationSubtitle(server.status == nil ? "" : session.currentNode?.name ?? "")
        .task(id: ObjectIdentifier(server)) { await server.watchStatus() }
    }
}

public struct UnsupportedPrivateServer<Action: View>: View {
    private let action: Action

    public init(@ViewBuilder action: () -> Action) { self.action = action() }

    public var body: some View {
        EmptyState(symbol: "lock.shield", title: tr("Unsupported Configuration")) {
            VStack(spacing: 16) {
                action
                PrivateServerGuide()
            }
        }
        .padding(.bottom, 36)
    }
}

public struct PrivateServerGuide: View {
    public init() {}

    public var body: some View {
        Link(destination: guide) {
            Label(tr("Configuration Guide"), systemImage: "arrow.up.right.square")
                .labelStyle(.titleAndIcon)
        }
        .help(tr("Local configuration with one fastway-mtls node (network: h2) and no subscription providers."))
    }

    private var guide: URL {
        let isChinese = Bundle.module.preferredLocalizations.first?.hasPrefix("zh") == true
        let page = isChinese ? "guide.zh-CN.md#对比私人协议" : "guide.md#compare-private-transports"
        return URL(string: "https://github.com/fastproxy/fastway/blob/main/docs/\(page)")!
    }
}

private struct PrivateServerDashboard: View {
    enum Tab: Hashable { case comparison, history }

    let session: SessionStore
    let server: PrivateServerStore
    let status: PrivateServerStatus
    @State private var tab = Tab.comparison
    @State private var selection: Set<PrivateProtocol.ID> = []
    @State private var order: [KeyPathComparator<ComparisonRow>] = []
    @State private var historyID: PrivateProtocol.ID?

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            headline.padding(.horizontal, Theme.Spacing.page)
            PolicyCard(session: session, server: server, status: status).padding(.horizontal, Theme.Spacing.page)
            VStack(alignment: .leading, spacing: 5) {
                actions
                Text(testHelp(includesSOCKS4: status.protocols.contains { $0.id == "socks4" }))
                    .font(.callout)
                    .foregroundColor(Theme.Text.secondary)
            }
            .padding(.horizontal, Theme.Spacing.page)
            switch tab {
            case .comparison:
                ComparisonTable(status: status, selection: $selection, showHistory: showHistory, order: $order)
            case .history:
                HistoryTable(item: status.protocols.first { $0.id == shownHistoryID })
            }
        }
        .padding(.top, 12)
        .onChange(of: status.protocols.map(\.id), initial: true) { _, ids in
            selection.formIntersection(ids)
            if selection.isEmpty { selection = Set(ids.filter(status.usesProtocol)) }
            if let historyID, !ids.contains(historyID) { self.historyID = nil }
        }
    }

    private var selectedTab: Binding<Tab> {
        Binding(get: { tab }, set: { next in
            guard next != tab else { return }
            if next == .history {
                historyID = selection.count == 1 ? selection.first : status.selectedID
            } else {
                selection = [shownHistoryID]
            }
            tab = next
        })
    }

    private var shownHistoryID: PrivateProtocol.ID { historyID ?? status.selectedID }

    private func showHistory(_ id: PrivateProtocol.ID) {
        historyID = id
        tab = .history
    }

    private var headline: some View {
        HStack(alignment: .lastTextBaseline, spacing: 32) {
            VStack(alignment: .leading, spacing: 0) {
                Text(tr("New Connections")).font(.callout).foregroundColor(Theme.Text.secondary)
                Text(status.routeName)
                    .font(.display(44))
                    .tracking(-1)
                    .lineLimit(1)
                    .minimumScaleFactor(0.5)
            }
            .accessibilityElement(children: .combine)
            Spacer(minLength: 0)
            if status.mode != .traffic, let sample = status.selected?.latest {
                metric(tr("Tested Download"), sample.downloadMbps, unit: "Mbps", digits: 2)
                metric(tr("Tested Upload"), sample.uploadMbps, unit: "Mbps", digits: 2)
                metric(tr("First Byte"), sample.firstByteMilliseconds, unit: "ms", digits: 0)
            }
        }
    }

    private func metric(_ title: String, _ value: Double?, unit: String, digits: Int) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(title).font(.callout).foregroundColor(Theme.Text.secondary)
            HStack(alignment: .firstTextBaseline, spacing: 5) {
                DisplayNumber(number(value, digits: digits), size: 26)
                Text(unit).foregroundColor(Theme.Text.secondary)
            }
        }
        .fixedSize()
        .accessibilityElement(children: .combine)
    }

    private var actions: some View {
        HStack(spacing: 14) {
            SegmentedTabs(
                tr("View"), selection: selectedTab, options: [(.comparison, tr("Comparison")), (.history, tr("Test History"))],
                help: tr("Last 8 tests per protocol")
            )
            if tab == .history {
                Picker(tr("Protocol"), selection: Binding(get: { shownHistoryID }, set: { historyID = $0 })) {
                    ForEach(status.protocols) { Text($0.name).tag($0.id) }
                }
                .labelsHidden()
                .fixedSize()
            }
            Spacer(minLength: 0)
            if status.isRunning {
                Text(tr("Completed \(status.completed)/\(status.total)")).font(.body.monospacedDigit()).foregroundColor(Theme.Text.secondary)
                Meter(value: status.total == 0 ? 0 : Double(status.completed) / Double(status.total))
                    .frame(width: 160)
                    .accessibilityLabel(tr("Test progress"))
                Button(tr("Stop Testing"), action: server.cancelComparison).disabled(server.pending != nil)
            } else {
                if tab == .comparison, status.availableModes.contains(.traffic) {
                    Button(tr("Test H2 + WireGuard")) {
                        selection = ["h2", "wireguard"]
                        server.compare(selection)
                    }
                    .disabled(!canAct)
                    .help(testHelp(includesSOCKS4: false))
                }
                Button(tr("Test Selected")) { server.compare(testTargets) }
                    .disabled(testTargets.isEmpty || !canAct)
                    .help(testHelp(includesSOCKS4: testTargets.contains("socks4")))
                Button(tr("Test All")) { server.compare() }
                    .disabled(!canAct)
                    .help(testHelp(includesSOCKS4: status.protocols.contains { $0.id == "socks4" }))
            }
        }
    }

    private var testTargets: Set<PrivateProtocol.ID> { tab == .history ? [shownHistoryID] : selection }
    private var canAct: Bool { server.pending == nil && session.phase == .connected }

    private func testHelp(includesSOCKS4: Bool) -> String {
        let target = tr("speed.cloudflare.com via the private server · ~1.25 MiB per test")
        return includesSOCKS4 ? target + " · " + tr("SOCKS4 uses local DNS.") : target
    }
}

private struct PolicyCard: View {
    let session: SessionStore
    let server: PrivateServerStore
    let status: PrivateServerStatus
    @State private var mode: PrivateSelectionMode?
    @State private var protocolID: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 32) {
                fact(tr("Configuration"), status.name(of: status.configuredID))
                fact(tr("Last Negotiated"), status.negotiatedID.map(status.name) ?? tr("Waiting"))
                if status.mode == .traffic {
                    fact(tr("Last Traffic Type"), status.lastTrafficLabel ?? "—")
                    fact(tr("Security"), tr("mTLS + Public Key"))
                } else {
                    fact(tr("Multiplexing"), status.selected?.isMultiplexed == true ? tr("Supported") : tr("Not Supported"))
                    fact(tr("Security"), status.selectedID == "wireguard" ? tr("Public Key") : tr("Mutual TLS 1.3"))
                }
            }
            Hairline()
            HStack(spacing: 10) {
                Picker(tr("Selection"), selection: Binding(get: { draft.mode }, set: { mode = $0 })) {
                    ForEach(status.availableModes, id: \.self) { Text($0.title).tag($0) }
                }
                .fixedSize()
                .help(draft.mode.explanation)
                if draft.mode == .manual {
                    Picker(tr("Protocol"), selection: Binding(get: { draft.protocolID ?? "" }, set: { protocolID = $0 })) {
                        ForEach(status.protocols) { Text($0.name).tag($0.id) }
                    }
                    .labelsHidden()
                    .fixedSize()
                    .help(draft.protocolID == "wireguard"
                        ? tr("WireGuard uses separate keys and resolves domains through the tunnel. IPv4 only.")
                        : draft.mode.explanation)
                }
                Spacer(minLength: 0)
                Button(tr("Apply")) { server.apply(draft) }
                    .disabled(draft == status.policy)
                    .help(tr("New connections in this session only"))
            }
            .disabled(!isEnabled)
            if let warning {
                StatusLabel(warning, tone: .warning).font(.callout)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(Theme.Spacing.card)
        .tileSurface()
        .onChange(of: status.policy) { _, _ in
            mode = nil
            protocolID = nil
        }
    }

    private var isEnabled: Bool { server.pending == nil && session.phase == .connected }

    private var draft: PrivatePolicy {
        PrivatePolicy(mode: mode ?? status.mode, protocolID: protocolID ?? status.selectedID)
    }

    private var warning: String? {
        switch server.issue {
        case .busy: return tr("Test already running")
        case .unreadable: return tr("Status unavailable. Retrying…")
        case .unconfirmed: return tr("Result unconfirmed")
        case nil: break
        }
        if session.mode == .direct { return tr("Direct mode · Tests only") }
        if draft.mode == .manual, draft.protocolID == "socks4" {
            return tr("SOCKS4 · IPv4 addresses only")
        }
        if session.mode == .global { return tr("Global mode bypasses direct rules.") }
        if session.standby?.state == .active { return tr("Standby route active") }
        return nil
    }

    private func fact(_ title: String, _ value: String) -> some View {
        VStack(alignment: .leading, spacing: 3) {
            Text(title).font(.callout).foregroundColor(Theme.Text.secondary)
            Text(value).fontWeight(.medium)
        }
        .lineLimit(1)
        .fixedSize()
        .accessibilityElement(children: .combine)
    }
}

func number(_ value: Double?, digits: Int) -> String {
    guard let value else { return "—" }
    return value.formatted(.number.precision(.fractionLength(digits)))
}

nonisolated func percent(_ value: Double?) -> String {
    guard let value else { return "—" }
    return value.formatted(.percent)
}
