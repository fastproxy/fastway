import DesignSystem
import Domain
import Session
import SwiftUI

struct RouteDetailsButton: View {
    let session: SessionStore
    @State private var presented = false

    var body: some View {
        Button { presented.toggle() } label: {
            Label(tr("Route Details"), systemImage: "info.circle")
        }
        .buttonStyle(.borderless)
        .fixedSize()
        .popover(isPresented: $presented, arrowEdge: .top) {
            ScrollView {
                VStack(alignment: .leading, spacing: Theme.Spacing.gap) {
                    routes
                    if let quality = session.quality {
                        Divider()
                        QualityDetails(quality: quality)
                    }
                }
                .textSelection(.enabled)
                .lineLimit(nil)
                .monospacedDigit()
                .padding(Theme.Spacing.card)
            }
            .scrollBounceBehavior(.basedOnSize)
            .frame(width: 370)
            .frame(maxHeight: 460)
            .fixedSize(horizontal: true, vertical: true)
        }
    }

    @ViewBuilder private var routes: some View {
        Text(tr("Route Details")).font(.headline)
        if let status = session.privateServer?.status {
            DetailLine(tr("Configured"), status.name(of: status.configuredID))
            DetailLine(tr("New Connections"), status.routeSummary)
            DetailLine(tr("Selection"), status.mode.title)
            DetailLine(tr("Last Negotiated"), status.negotiatedID.map(status.name) ?? tr("Waiting"))
            if let traffic = status.lastTrafficLabel {
                DetailLine(tr("Last Traffic Type"), traffic)
            }
        }
        let health = session.catalog.nodeHealth
        if health.count > 0 {
            DetailLine(tr("Available Nodes"), "\(health.available) / \(health.count)")
            DetailLine(tr("Latency Tests Passed"), health.tested == 0 ? tr("Not tested") : "\(health.passed) / \(health.tested)")
        }
        ForEach(session.catalog.featuredGroups) { group in
            Divider()
            Text(group.name).fontWeight(.medium)
            DetailLine(group.selectionTitle, group.current ?? group.pinned ?? tr("Not selected"))
            if let node = group.currentNode {
                DetailLine(tr("Protocol"), node.protocolName)
                if node.network != nil { DetailLine(tr("Transport"), node.transportName) }
            }
            if let bulk = group.separateBulk { DetailLine(tr("Large Transfers"), bulk) }
            if let site = group.separateWebsite { DetailLine(tr("Website and Static Assets"), site) }
            if group.isMultiplexed {
                Label(tr("Multiplexing enabled"), systemImage: "point.3.connected.trianglepath.dotted")
                    .font(.callout).foregroundStyle(Theme.Text.secondary)
            }
        }
    }
}

private struct QualityDetails: View {
    let quality: ConnectionQuality

    var body: some View {
        Text(tr("Connection Quality")).font(.headline)
        DetailLine(tr("New Primary Connections"), "\(quality.successes) / \(quality.attempts)")
        if let median = quality.medianMilliseconds { DetailLine(tr("Median"), "\(median) ms") }
        DetailLine(tr("Standby Takeovers"), quality.standbyRecoveries.formatted())
        DetailLine(tr("Final Failures"), quality.failures.formatted())
        DetailLine(tr("Preconnected"), quality.preconnectHits.formatted())
        if let waits = quality.backoffWaits { DetailLine(tr("Backoff Waits"), waits.formatted()) }
        Text(tr("Preconnected requests don’t count as new connections. Waiting for a retry doesn’t count as a failure."))
            .font(.callout).foregroundStyle(Theme.Text.secondary)
        if quality.connectFailures != nil || quality.tcpFailures != nil || quality.tlsFailures != nil || quality.quicFailures != nil {
            Text(tr("Primary Failures by Stage")).fontWeight(.medium)
            if let count = quality.tcpFailures { DetailLine("TCP", count.formatted()) }
            if let count = quality.tlsFailures { DetailLine("TLS", count.formatted()) }
            if let count = quality.quicFailures { DetailLine("QUIC", count.formatted()) }
            if let count = quality.connectFailures { DetailLine(tr("Target Connection"), count.formatted()) }
            Text(tr("Includes connections recovered by the standby route. QUIC includes authentication. Target connection includes the gateway dialing the destination."))
                .font(.callout).foregroundStyle(Theme.Text.secondary)
        }
    }
}

private struct DetailLine: View {
    let title: String
    let value: String

    init(_ title: String, _ value: String) {
        self.title = title
        self.value = value
    }

    var body: some View {
        LabeledContent {
            Text(verbatim: value).multilineTextAlignment(.trailing).foregroundStyle(Theme.Text.primary)
        } label: {
            Text(title).foregroundStyle(Theme.Text.secondary)
        }
        .accessibilityElement(children: .combine)
    }
}
