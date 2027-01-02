import DesignSystem
import Domain
import Foundation
import Session
import SwiftUI

struct TileRow: View {
    let session: SessionStore
    let actions: OverviewActions

    var body: some View {
        HStack(spacing: Theme.Spacing.gap) {
            ForEach(session.catalog.featuredGroups) { group in
                GroupTile(group: group, online: session.phase.isOnline) { actions.showNodes(group.name) }
            }
            if let until = session.catalog.standbyUntil {
                StandbyTile(until: until, status: session.standby)
            } else {
                SubscriptionTile(session: session)
            }
        }
    }
}

private struct GroupTile: View {
    let group: ProxyGroup
    let online: Bool
    let chooseNode: () -> Void

    var body: some View {
        let node = group.currentNode
        let title = node?.label.name ?? (group.current ?? group.pinned).map { NodeLabel($0).name } ?? tr("Not selected")
        Tile {
            VStack(alignment: .leading, spacing: 0) {
                VStack(alignment: .leading, spacing: 0) {
                    HStack(spacing: 8) {
                        Text(group.name).lineLimit(1).truncationMode(.middle).help(group.name)
                        Spacer(minLength: 0)
                        Text(group.selectionTitle).fixedSize()
                    }
                    .font(.callout)
                    .foregroundStyle(Theme.Text.secondary)
                    Text(title)
                        .font(.system(size: 22, weight: .medium))
                        .lineLimit(1)
                        .truncationMode(.middle)
                        .help(title)
                        .padding(.top, 6)
                }
                .accessibilityElement(children: .combine)
                Spacer(minLength: 6)
                HStack(spacing: 6) {
                    if let value = node?.milliseconds {
                        let latency = online ? "\(value) ms" : tr("Last \(String(value)) ms")
                        ViewThatFits(in: .horizontal) {
                            if online {
                                HStack(spacing: 6) {
                                    LatencyGauge(milliseconds: value).accessibilityHidden(true)
                                    Text(latency)
                                }
                                .fixedSize()
                            }
                            Text(latency).fixedSize()
                        }
                        .monospacedDigit()
                        .layoutPriority(1)
                    } else if node == nil, let notice = group.missingPinNotice {
                        Text(notice)
                            .font(.callout)
                            .foregroundStyle(Theme.Status.warning)
                            .lineLimit(2)
                            .fixedSize(horizontal: false, vertical: true)
                    } else {
                        Text(tr("Not tested")).foregroundStyle(Theme.Text.secondary)
                    }
                    Spacer(minLength: 0)
                    Button(online ? tr("Choose…") : tr("View Nodes…"), action: chooseNode)
                        .fixedSize()
                        .accessibilityLabel(online ? tr("Choose a node for \(group.name)") : tr("View nodes in \(group.name)"))
                }
                .lineLimit(1)
            }
        }
    }
}

private struct SubscriptionTile: View {
    let session: SessionStore
    @State private var selected: String?

    var body: some View {
        Tile {
            VStack(alignment: .leading, spacing: 0) {
                header
                if let usage = provider?.usage, usage.total > 0 {
                    HStack(alignment: .firstTextBaseline, spacing: 8) {
                        Text(ScaledQuantity.bytes(usage.remaining).text).font(.display(22)).monospacedDigit()
                        Text(tr("of \(ScaledQuantity.bytes(usage.total).text)")).font(.callout).foregroundStyle(Theme.Text.secondary)
                    }
                    .lineLimit(1)
                    .padding(.top, 6)
                    Spacer(minLength: 6)
                    Meter(value: usage.remainingFraction)
                        .accessibilityLabel(tr("Data left out of \(ScaledQuantity.bytes(usage.total).text)"))
                    Text(footnote(usage)).font(.callout).foregroundStyle(Theme.Text.secondary).lineLimit(1).padding(.top, 8)
                } else {
                    Text(summary).font(.system(size: 22, weight: .medium)).lineLimit(1).padding(.top, 6)
                    if let name, names.count == 1 {
                        Spacer(minLength: 6)
                        let title = Subscription.title(for: name)
                        Text(title).font(.callout).foregroundStyle(Theme.Text.secondary)
                            .lineLimit(1).truncationMode(.middle).help(title)
                    }
                }
            }
        }
    }

    private var names: [String] {
        let live = session.catalog.providers.map(\.name)
        return live.isEmpty ? session.subscriptions.map(\.name) : live
    }

    private var name: String? { selected.flatMap { names.contains($0) ? $0 : nil } ?? names.first }
    private var provider: ProviderStatus? { session.catalog.providers.first { $0.name == name } }

    private var header: some View {
        HStack(spacing: 6) {
            if names.count > 1 {
                Picker(tr("Subscription"), selection: Binding(get: { name ?? "" }, set: { selected = $0 })) {
                    ForEach(names, id: \.self) { Text(Subscription.title(for: $0)).tag($0) }
                }
                .labelsHidden()
                .pickerStyle(.menu)
                .buttonStyle(.borderless)
                .lineLimit(1)
                .layoutPriority(-1)
            } else {
                Text((provider?.usage?.total ?? 0) > 0 ? tr("Subscription Data Left") : tr("Subscription"))
                    .font(.callout)
                    .foregroundStyle(Theme.Text.secondary)
                    .lineLimit(1)
            }
            Spacer(minLength: 0)
            if let name {
                if session.refreshingProviders.contains(name) {
                    ProgressView().controlSize(.small).accessibilityLabel(tr("Refreshing"))
                } else {
                    IconButton(tr("Refresh Subscription"), symbol: "arrow.clockwise") { session.refresh(provider: name) }
                        .padding(.trailing, -5)
                        .disabled(!session.canRefresh(provider: name))
                }
            }
        }
        .frame(height: 16)
    }

    private var summary: String {
        guard name != nil else { return tr("Local Configuration") }
        guard let provider, provider.nodeCount > 0 else { return tr("Waiting to Refresh") }
        if let usage = provider.usage, usage.used > 0 {
            return tr("Used \(ScaledQuantity.bytes(usage.used).text)")
        }
        return tr("\(provider.nodeCount) Nodes")
    }

    private func footnote(_ usage: SubscriptionUsage) -> String {
        guard let expires = usage.expires else { return tr("Used \(ScaledQuantity.bytes(usage.used).text)") }
        let date = expires.formatted(date: .long, time: .omitted)
        return expires < .now ? tr("Expired \(date)") : tr("Expires \(date)")
    }
}

private struct StandbyTile: View {
    let until: Date
    let status: StandbyStatus?

    var body: some View {
        Tile {
            VStack(alignment: .leading, spacing: 0) {
                Text(tr("Standby Route")).font(.callout).foregroundStyle(Theme.Text.secondary)
                    .help(tr("Used when the main node cannot connect."))
                StatusLabel(info.title, tone: info.tone).font(.system(size: 20, weight: .medium)).lineLimit(1).padding(.top, 8)
                Spacer(minLength: 6)
                if let detail = info.detail {
                    Text(detail).font(.callout).foregroundStyle(Theme.Text.secondary).lineLimit(1)
                }
                Text(until <= .now ? date : tr("Available until \(date)"))
                    .font(.callout)
                    .foregroundStyle(Theme.Text.secondary)
                    .lineLimit(1)
                    .padding(.top, 4)
            }
        }
    }

    private var date: String { until.formatted(date: .abbreviated, time: .shortened) }

    private var info: (title: String, detail: String?, tone: StatusTone) {
        switch until <= .now ? .expired : status?.state {
        case nil: (tr("Configured"), nil, .inactive)
        case .ready: (tr("Ready"), nil, .success)
        case .active: (tr("In Use"), tr("\(status?.activeCount ?? 0) active connections"), .warning)
        case .expired: (tr("Expired"), nil, .inactive)
        case .unavailable: (tr("Unavailable"), tr("Subscription load failed"), .warning)
        }
    }
}

struct ProxyFooter: View {
    let session: SessionStore

    var body: some View {
        HStack(spacing: 12) {
            if let port = session.proxyPort {
                localProxy("127.0.0.1:\(port)")
                Spacer(minLength: 0)
                if session.mode != .direct {
                    if let quality = session.quality, quality.attempts > 0 { metrics(quality) }
                    RouteDetailsButton(session: session)
                }
            }
        }
        .frame(height: 24)
        .font(.callout)
        .lineLimit(1)
        .monospacedDigit()
        .foregroundStyle(Theme.Text.secondary)
    }

    private func localProxy(_ address: String) -> some View {
        HStack(spacing: 8) {
            Text(tr("Local Proxy")).accessibilityHidden(true)
            HStack(spacing: 0) {
                Text(verbatim: address)
                    .font(.system(.callout, design: .monospaced, weight: .medium))
                    .foregroundStyle(Theme.Text.primary)
                    .textSelection(.enabled)
                    .accessibilityElement(children: .ignore)
                    .accessibilityLabel(tr("Local Proxy"))
                    .accessibilityValue(address)
                    .padding(.horizontal, 8)
                Divider().frame(height: 12)
                CopyButton(tr("Copy Local Proxy Address"), text: address)
            }
            .background(Theme.Stage.tile, in: .rect(cornerRadius: Theme.Radius.segment))
            .overlay {
                RoundedRectangle(cornerRadius: Theme.Radius.segment)
                    .strokeBorder(Theme.separator, lineWidth: 1)
                    .allowsHitTesting(false)
            }
        }
        .fixedSize()
    }

    private func metrics(_ quality: ConnectionQuality) -> some View {
        let fraction = Double(quality.successes) / Double(quality.attempts)
        let percentage = fraction.formatted(.percent.precision(.fractionLength(0...1)))
        let description = summary(quality, percentage: percentage)
        return HStack(spacing: 14) {
            HStack(spacing: 6) {
                ZStack {
                    Circle().stroke(Theme.control.opacity(0.45), lineWidth: 2.5)
                    Circle().trim(from: 0, to: fraction)
                        .stroke(Theme.Status.success, lineWidth: 2.5)
                        .rotationEffect(.degrees(-90))
                }
                .frame(width: 12, height: 12)
                Text(tr("Recent successes"))
                HStack(spacing: 2) {
                    value(quality.successes)
                    Text(verbatim: "/")
                    Text(verbatim: String(quality.attempts))
                }
            }
            if let median = quality.medianMilliseconds {
                Divider().frame(height: 14)
                HStack(spacing: 6) {
                    Image(systemName: "stopwatch")
                    Text(tr("Median"))
                    HStack(spacing: 3) {
                        value(median)
                        Text(verbatim: "ms")
                    }
                }
            }
        }
        .help(description)
        .accessibilityRepresentation { Text(description) }
    }

    private func value(_ number: Int) -> some View {
        Text(verbatim: String(number))
            .fontWeight(.semibold)
            .foregroundStyle(Theme.Text.primary)
            .fixedSize()
    }

    private func summary(_ quality: ConnectionQuality, percentage: String) -> String {
        let rate = "\(quality.successes)/\(quality.attempts)"
        guard let median = quality.medianMilliseconds else { return tr("Recent successes \(rate) (\(percentage))") }
        return tr("Recent successes \(rate) (\(percentage)) · Median connection time \(median) ms")
    }
}
