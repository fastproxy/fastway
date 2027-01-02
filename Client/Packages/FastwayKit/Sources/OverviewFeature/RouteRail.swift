import DesignSystem
import Domain
import Session
import SwiftUI

struct RouteRail: View {
    let session: SessionStore

    var body: some View {
        GeometryReader { geometry in
            let macWidth: CGFloat = 144
            let appWidth: CGFloat = 104
            let nodeWidth = min(178, max(146, geometry.size.width * 0.21))
            let linkWidth = (geometry.size.width - macWidth - appWidth - nodeWidth - 36) / 3
            let direct = session.mode == .direct
            HStack(spacing: 0) {
                stop(tr("This Mac"), detail: macDetail) { badge("laptopcomputer") }
                    .frame(width: macWidth, alignment: .leading)
                RailLink(session.transport.title, state: firstLink, index: 0, count: direct ? 2 : 3)
                    .frame(width: max(106, linkWidth))
                stop("Fastway", detail: session.mode.title) {
                    ConnectionMark(size: 38, isConnected: isLive)
                }
                .frame(width: appWidth, alignment: .leading)
                if direct {
                    RailLink(tr("Direct"), state: exitLink, index: 1, count: 2)
                } else {
                    RailLink(protocolName, state: nodeLink, index: 1)
                    stop(nodeTitle, detail: nodeDetail) { badge("server.rack") }
                        .frame(width: nodeWidth, alignment: .leading)
                    RailLink(tr("Exit"), state: exitLink, index: 2)
                }
                badge("globe").accessibilityLabel(tr("Internet"))
            }
            .frame(height: geometry.size.height)
        }
        .frame(height: 44)
    }

    private var isLive: Bool { session.phase.isOnline }
    private var node: ProxyNode? { session.catalog.defaultGroup?.currentNode }
    private var isStandby: Bool { session.standby?.state == .active }

    private var protocolName: String {
        guard !isStandby, let node else { return tr("Proxy") }
        if node.kind == "fastway-mtls", let status = session.privateServer?.status { return status.routeName }
        return node.protocolName
    }

    private var macDetail: String {
        isLive ? tr("\(session.traffic.counters.activeConnections) connections") : tr("Not routed")
    }

    private var nodeTitle: String {
        if isStandby { return tr("Standby Route") }
        if session.catalog.defaultGroup?.hasNoAdaptiveRoute == true { return tr("No Available Route") }
        return node?.label.name ?? tr("Proxy Node")
    }

    private var nodeDetail: String {
        if isStandby { return tr("\(session.standby?.activeCount ?? 0) connections") }
        if session.catalog.defaultGroup?.hasNoAdaptiveRoute == true { return tr("Waiting for retest") }
        if session.notice?.failedProxyCheck == true { return tr("Check failed") }
        if session.notice?.isConnectionFailure == true { return tr("Not connected") }
        guard let node else { return "—" }
        switch node.latency {
        case .measured(let value): return isLive ? tr("Latency \(String(value)) ms") : tr("Last \(String(value)) ms")
        case .timedOut: return tr("Timed out")
        case .untested, .unsupported, .notApplicable: return tr("Not tested")
        }
    }

    private var firstLink: RailLink.State {
        session.phase == .connecting ? .pending : isLive ? .active : .inactive
    }

    private var nodeLink: RailLink.State {
        session.phase == .disconnected && session.notice?.failedProxyCheck == true ? .broken : firstLink
    }

    private var exitLink: RailLink.State { isLive ? .active : .inactive }

    private func badge(_ symbol: String) -> some View {
        Image(systemName: symbol)
            .font(.system(size: 17))
            .foregroundStyle(isLive ? Theme.Text.primary : Theme.Text.secondary)
            .frame(width: 36, height: 36)
            .background(Theme.separator, in: .rect(cornerRadius: Theme.Radius.badge))
    }

    private func stop(_ title: String, detail: String, @ViewBuilder badge: () -> some View) -> some View {
        HStack(spacing: 10) {
            badge().frame(width: 38, height: 38).accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 1) {
                Text(title).fontWeight(.medium).truncationMode(.middle).help(title)
                Text(detail).font(.callout).foregroundStyle(Theme.Text.secondary).monospacedDigit().help(detail)
            }
            .lineLimit(1)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .accessibilityElement(children: .combine)
    }
}

private struct RailLink: View {
    enum State { case active, pending, broken, inactive }

    private let label: String
    private let state: State
    private let index: Int
    private let count: Int
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.appearsActive) private var appearsActive
    private var animates: Bool { appearsActive && !reduceMotion }

    init(_ label: String, state: State, index: Int, count: Int = 3) {
        self.label = label
        self.state = state
        self.index = index
        self.count = count
    }

    var body: some View {
        VStack(spacing: 5) {
            Text(label).font(.callout).foregroundStyle(Theme.Text.secondary).lineLimit(1).help(label)
            line.frame(height: 4).accessibilityHidden(true)
            Text(verbatim: " ").font(.callout).accessibilityHidden(true)
        }
        .frame(minWidth: 44, maxWidth: .infinity)
        .padding(.horizontal, 10)
    }

    @ViewBuilder private var line: some View {
        if state == .broken {
            HStack(spacing: 6) {
                Slash().fill(Theme.control)
                Image(systemName: "xmark.octagon.fill").foregroundStyle(Theme.Status.error).frame(height: 4)
                Slash().fill(Theme.control)
            }
        } else {
            ZStack {
                Slash().fill(Theme.control).opacity(state == .pending ? 0 : 1)
                HStack(spacing: 3) {
                    ForEach(0..<6, id: \.self) { item in Slash().fill(item < 3 ? Theme.data : Theme.control) }
                }
                .opacity(state == .pending ? 1 : 0)
                RailFill(progress: state == .active ? 1 : 0, index: index, count: count)
                    .fill(Theme.data)
                    .animation(animates ? .easeInOut(duration: 0.42) : nil, value: state == .active)
            }
            .animation(animates ? .easeOut(duration: 0.12) : nil, value: state == .pending)
        }
    }
}

private nonisolated struct RailFill: Shape {
    var progress: CGFloat
    let index: Int
    let count: Int

    var animatableData: CGFloat {
        get { progress }
        set { progress = newValue }
    }

    func path(in rect: CGRect) -> Path {
        let fraction = min(1, max(0, progress * CGFloat(count) - CGFloat(index)))
        return Slash().path(in: CGRect(origin: rect.origin, size: CGSize(width: rect.width * fraction, height: rect.height)))
    }
}
