import DesignSystem
import Domain
import Session
import SwiftUI

struct NodeInspector: View {
    let session: SessionStore
    let group: ProxyGroup?
    let node: ProxyNode?
    let route: String?
    let testDownload: (ProxyNode) -> Void

    var body: some View {
        VStack(spacing: 0) {
            if let group {
                groupHeader(group)
                    .padding(.horizontal, Theme.Spacing.page)
                    .padding(.vertical, Theme.Spacing.card)
                Hairline()
            }
            ScrollView {
                VStack(alignment: .leading, spacing: 18) {
                    if let group, let node {
                        heading(node).foregroundColor(Theme.Text.primary)
                        if session.phase == .connected { actions(node, in: group) }
                        facts(node).foregroundColor(Theme.Text.primary)
                    } else if let group, !group.nodes.isEmpty || group.canRestoreAutomatic {
                        Text(group.missingPinNotice ?? tr("No Selection"))
                            .foregroundColor(Theme.Text.secondary)
                    }
                }
                .padding(Theme.Spacing.page)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .background(SidebarBackground().ignoresSafeArea())
    }

    private func groupHeader(_ group: ProxyGroup) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                Text(group.name)
                    .fontWeight(.medium)
                    .foregroundColor(Theme.Text.primary)
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .help(group.name)
                Spacer(minLength: 0)
                Text(group.selectionTitle).foregroundColor(Theme.Text.secondary).fixedSize()
            }
            .accessibilityElement(children: .combine)
            if let pinned = group.pinned, pinned != node?.name {
                Label(NodeLabel(pinned).name, systemImage: "pin.fill")
                    .font(.callout)
                    .foregroundColor(Theme.Text.primary)
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .help(pinned)
            }
            if session.phase == .connected, group.canRemember, let pinned = group.pinned {
                Toggle(tr("Remember on reconnect"), isOn: Binding(
                    get: { session.rememberedGroups.contains(group.name) },
                    set: { session.remember(node: pinned, in: group.name, enabled: $0) }
                ))
                .toggleStyle(.checkbox)
                .disabled(session.savingSelection)
            }
            if session.phase == .connected && group.canRestoreAutomatic {
                Button { session.select(node: nil, in: group.name) } label: {
                    Text(tr("Choose Automatically")).frame(maxWidth: .infinity)
                }
                .disabled(session.savingSelection)
                .help(tr("Restore Automatic Selection in \(group.name)"))
                .accessibilityLabel(tr("Restore Automatic Selection in \(group.name)"))
            }
        }
    }

    private func heading(_ node: ProxyNode) -> some View {
        let status = usage(node)
        return VStack(alignment: .leading, spacing: 0) {
            Text(node.label.name)
                .font(.title2)
                .fontWeight(.medium)
                .lineLimit(4)
                .truncationMode(.middle)
                .textSelection(.enabled)
                .help([node.name, status].joined(separator: "\n"))
                .accessibilityValue(status)
            if let value = node.milliseconds {
                HStack(alignment: .firstTextBaseline, spacing: 6) {
                    DisplayNumber(String(value), size: value < 1000 ? 56 : 44)
                    Text(verbatim: "ms").font(.display(16)).foregroundColor(Theme.Text.secondary)
                }
                .padding(.top, 10)
                LatencyGauge(milliseconds: value, scale: 1.6).padding(.top, 4)
            } else {
                LatencyCell(node: node, isMeasuring: session.measuringNodes.contains(node.name)).padding(.top, 14)
            }
        }
    }

    private func actions(_ node: ProxyNode, in group: ProxyGroup) -> some View {
        VStack(spacing: 10) {
            if group.pinned != node.name {
                Button { session.select(node: node.name, in: group.name) } label: {
                    Text(group.selection == .manual ? tr("Use Node") : tr("Pin Node"))
                        .frame(maxWidth: .infinity)
                }
                .help(pinTitle(group))
                .accessibilityLabel(pinTitle(group))
                .primaryAction()
                .disabled(session.savingSelection || !group.canChoose(node))
            }
            Button { session.measure(node: node.name, in: group.name) } label: {
                Text(tr("Test Latency")).frame(maxWidth: .infinity)
            }
            .disabled(!node.isAvailable || node.engineID == nil || session.measuringNodes.contains(node.name))
            Button { testDownload(node) } label: {
                Text(node.download == .testing ? tr("Testing…") : tr("Test Download…")).frame(maxWidth: .infinity)
            }
            .disabled(!node.canTestDownload || session.isTestingDownload)
            .help(node.kind == "fastway-mtls"
                ? tr("Compare private protocols on the Private Server page.") : tr("Requests 1 MiB through this node"))
        }
        .controlSize(.large)
    }

    private func facts(_ node: ProxyNode) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            if node.kind == "fastway-mtls", let route {
                FactRow(tr("New Connections"), value: route)
                Hairline()
            }
            FactRow(tr("Protocol"), value: node.protocolName)
            Hairline()
            FactRow(tr("Transport"), value: node.transportName)
            if let download = node.download, download != .testing {
                Hairline()
                FactRow(tr("Tested Download"), value: downloadText(download))
            }
            if let supported = node.supportsUDP {
                Hairline()
                FactRow("UDP", value: supported ? tr("Supported") : tr("Unsupported"))
            }
            Text(tr("Groups"))
                .font(.callout)
                .fontWeight(.medium)
                .foregroundColor(Theme.Text.secondary)
                .padding(.top, 14)
                .accessibilityAddTraits(.isHeader)
            ForEach(memberships(node)) { group in
                Hairline()
                FactRow(group.name, value: group.current == node.name ? group.selectionTitle : tr("Not in Use"))
            }
        }
    }

    private func downloadText(_ result: DownloadTest) -> String {
        if case .measured(let rate) = result { ScaledQuantity.rate(rate).text } else { tr("Failed") }
    }

    private func memberships(_ node: ProxyNode) -> [ProxyGroup] {
        session.catalog.groups.filter { group in group.nodes.contains { $0.name == node.name } }.prefix(8).map { $0 }
    }

    private func usage(_ node: ProxyNode) -> String {
        let names = session.catalog.groups.filter { $0.current == node.name }.map(\.name)
        guard !names.isEmpty else { return tr("Not in Use") }
        return session.phase.isOnline
            ? tr("In use by \(ListFormatter.localizedString(byJoining: names))") : tr("Last used by \(ListFormatter.localizedString(byJoining: names))")
    }
}
