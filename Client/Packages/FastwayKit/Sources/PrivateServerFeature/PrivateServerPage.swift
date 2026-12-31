import DesignSystem
import Domain
public import Session
public import SwiftUI

public struct PrivateServerPage: View {
    private let session: SessionStore
    public init(session: SessionStore) {
        self.session = session
    }

    public var body: some View {
        Group {
            if session.phase.isOnline, let server = session.privateServer, let status = server.status {
                PrivateServerDashboard(session: session, server: server, status: status)
            } else {
                placeholder
            }
        }
        .navigationTitle(tr("Private Server"))
        .navigationSubtitle(session.privateServer?.status == nil ? "" : session.currentNode?.name ?? "")
        .task(id: session.privateServer.map(ObjectIdentifier.init)) {
            while !Task.isCancelled, let server = session.privateServer {
                server.refresh()
                try? await Task.sleep(for: .seconds(1))
            }
        }
    }

    @ViewBuilder private var placeholder: some View {
        if session.phase.isChanging {
            EmptyState(symbol: "lock.shield", title: session.phase.title)
        } else if let server = session.privateServer, !server.isUnavailable {
            EmptyState(
                symbol: "lock.shield",
                title: server.issue == nil ? tr("Reading Protocols…") : tr("Status unavailable. Retrying…")
            )
        } else {
            UnsupportedPrivateServer {
                Button(session.connectionActionTitle) { session.disconnect() }
                    .help(tr("Disconnect to import a local configuration."))
            }
        }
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
    @State private var historyID: PrivateProtocol.ID?

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            headline.padding(.horizontal, Theme.Spacing.page)
            PolicyCard(session: session, server: server, status: status).padding(.horizontal, Theme.Spacing.page)
            actions.padding(.horizontal, Theme.Spacing.page)
            switch tab {
            case .comparison:
                ComparisonTable(status: status, selection: $selection, showHistory: showHistory)
            case .history:
                HistoryTable(item: status.protocols.first { $0.id == shownHistoryID })
            }
        }
        .padding(.top, 12)
    }

    private var shownHistoryID: PrivateProtocol.ID { historyID ?? status.selectedID }

    private func showHistory(_ id: PrivateProtocol.ID) {
        historyID = id
        tab = .history
    }

    private var headline: some View {
        HStack(alignment: .lastTextBaseline, spacing: 32) {
            VStack(alignment: .leading, spacing: 0) {
                Text(tr("New Connections")).font(.callout).foregroundStyle(Theme.Text.secondary)
                Text(status.mode == .traffic ? "H2 + WireGuard" : status.name(of: status.selectedID))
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
            Text(title).font(.callout).foregroundStyle(Theme.Text.secondary)
            HStack(alignment: .firstTextBaseline, spacing: 5) {
                DisplayNumber(number(value, digits: digits), size: 26)
                Text(unit).foregroundStyle(Theme.Text.secondary)
            }
        }
        .fixedSize()
        .accessibilityElement(children: .combine)
    }

    private var actions: some View {
        HStack(spacing: 14) {
            SegmentedTabs(
                tr("View"), selection: $tab, options: [(.comparison, tr("Comparison")), (.history, tr("Test History"))],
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
                Text(tr("Completed \(status.completed)/\(status.total)")).monospacedDigit().foregroundStyle(Theme.Text.secondary)
                Meter(value: status.total == 0 ? 0 : Double(status.completed) / Double(status.total))
                    .frame(width: 160)
                    .accessibilityLabel(tr("Test progress"))
                Button(tr("Stop Testing"), action: server.cancelComparison).disabled(server.pending != nil)
            } else {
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
        return includesSOCKS4 ? target + "\n" + tr("SOCKS4 uses local DNS.") : target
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
        .onChange(of: status.policy) {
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
        if session.standby?.state == .active { return tr("Standby route active") }
        return nil
    }

    private func fact(_ title: String, _ value: String) -> some View {
        VStack(alignment: .leading, spacing: 3) {
            Text(title).font(.callout).foregroundStyle(Theme.Text.secondary)
            Text(value).fontWeight(.medium)
        }
        .lineLimit(1)
        .fixedSize()
        .accessibilityElement(children: .combine)
    }
}

func number(_ value: Double?, digits: Int) -> String {
    value.map { $0.formatted(.number.precision(.fractionLength(digits))) } ?? "—"
}

func percent(_ value: Double?) -> String {
    value.map { $0.formatted(.percent.precision(.fractionLength(0))) } ?? "—"
}
