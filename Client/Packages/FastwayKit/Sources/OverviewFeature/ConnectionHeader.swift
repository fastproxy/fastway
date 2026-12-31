import DesignSystem
import Domain
import Session
import SwiftUI

struct ConnectionHeader: View {
    let session: SessionStore
    let isModeSetByFocus: Bool
    let actions: OverviewActions
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.appearsActive) private var appearsActive

    private var showsRate: Bool { session.phase.isOnline || session.phase == .disconnecting }
    private let headlineHeight: CGFloat = 104

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 16) {
                ConnectionStatus(session: session)
                if isModeSetByFocus {
                    Label(tr("Routing mode set by Focus"), systemImage: "moon.fill")
                        .labelStyle(.iconOnly)
                        .foregroundStyle(Theme.Text.secondary)
                        .help(tr("Routing mode set by Focus"))
                }
            }
            .frame(height: 18)
            VStack(alignment: .leading, spacing: 0) {
                PhaseHeadline(title: showsRate ? nil : session.connectionTitle, connecting: session.phase == .connecting)
                    .frame(height: headlineHeight, alignment: .top)
                    .accessibilityHidden(showsRate)
                RateHeadline(traffic: session.traffic, visible: showsRate)
                    .frame(height: headlineHeight, alignment: .top)
                    .accessibilityHidden(!showsRate)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .compositingGroup()
            .animation(nil, value: showsRate)
            .offset(y: showsRate ? -headlineHeight : 0)
            .animation(reduceMotion || !appearsActive ? nil : .easeInOut(duration: 0.28), value: showsRate)
            .frame(height: headlineHeight, alignment: .top)
            .clipped()
            .allowsHitTesting(false)
            if session.phase == .recoveringTunnel {
                RecoveryNotice(session: session)
            } else if !showsRate, session.notice != nil {
                ConnectionIssue(session: session, actions: actions)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

private struct ConnectionStatus: View {
    let session: SessionStore

    var body: some View {
        switch session.phase {
        case .connected:
            if session.standby?.state == .active {
                StatusLabel(session.connectionTitle, tone: .warning)
            } else if let start = session.connectedSince {
                TimelineView(.periodic(from: start, by: 1)) { context in
                    StatusLabel(tr("Connected for \(DurationText.since(start, now: context.date))"), tone: .success)
                        .monospacedDigit()
                }
            }
        case .connecting: StatusLabel(session.transport.title, tone: .processing)
        case .switchingTransport: StatusLabel(tr("Switching to \(session.transport.title)…"), tone: .processing)
        case .recoveringTunnel: StatusLabel(session.recoveryProgress, tone: .processing)
        case .disconnecting: StatusLabel(session.phase.title, tone: .processing)
        case .needsRecovery: StatusLabel(session.transport.title, tone: .warning)
        case .disconnected where session.notice?.isConnectionFailure == true:
            StatusLabel(session.transport.title, tone: .error)
        case .disconnected where session.notice?.isUnexpectedDisconnect == true:
            StatusLabel(session.transport.title, tone: .warning)
        case .disconnected:
            StatusLabel(session.profileName.map { tr("\(session.transport.title), \($0)") } ?? "", tone: .inactive)
        }
    }
}

private struct RateHeadline: View {
    let traffic: TrafficMeter
    let visible: Bool
    @State private var lastSample: TrafficSample?

    var body: some View {
        let reading = visible ? traffic.latest : lastSample
        let download = reading?.download ?? 0
        let upload = ScaledQuantity.steadyRate(reading?.upload ?? 0).text
        ViewThatFits(in: .horizontal) {
            row(download, upload: upload, size: 84)
            row(download, upload: upload, size: 64)
            row(download, upload: upload, size: 48)
        }
        .onChange(of: traffic.latest, initial: true) {
            if let reading = traffic.latest { lastSample = reading }
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(tr("Download \(ScaledQuantity.steadyRate(download).text), upload \(upload)"))
    }

    private func row(_ download: Double, upload: String, size: CGFloat) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 10) {
            RateNumber(download, size: size, unitSize: 20, spacing: 10)
            VStack(alignment: .leading, spacing: 6) {
                rate(tr("Download"), symbol: "arrow.down", color: Theme.data)
                FixedSlot {
                    rate(tr("Upload \(upload)"), symbol: "arrow.up", color: Theme.Text.tertiary)
                } template: {
                    ForEach(ScaledQuantity.rateUnits, id: \.self) { unit in
                        rate(tr("Upload \(ScaledQuantity.widestValue + " " + unit)"), symbol: "arrow.up", color: .clear)
                    }
                }
            }
            .monospacedDigit()
            .padding(.leading, 14)
            .alignmentGuide(.firstTextBaseline) { $0[.lastTextBaseline] }
        }
        .lineLimit(1)
        .fixedSize()
    }

    private func rate(_ title: String, symbol: String, color: Color) -> some View {
        Label {
            Text(title).foregroundStyle(Theme.Text.secondary)
        } icon: {
            Image(systemName: symbol).foregroundStyle(color)
        }
        .labelStyle(.titleAndIcon)
    }
}

private struct PhaseHeadline: View {
    let title: String?
    let connecting: Bool
    @State private var previousTitle: String?

    private var displayedTitle: String {
        if let title, !connecting { return title }
        return previousTitle ?? title ?? ""
    }

    var body: some View {
        Text(displayedTitle)
            .font(.system(size: 64, weight: .medium))
            .lineLimit(1)
            .minimumScaleFactor(0.6)
            .padding(.top, 8)
            .accessibilityAddTraits(.isHeader)
            .accessibilityLabel(title ?? "")
            .task(id: title) {
                guard let title else { return }
                if connecting {
                    do { try await Task.sleep(for: .milliseconds(120)) } catch { return }
                }
                previousTitle = title
            }
    }
}

private struct ConnectionIssue: View {
    let session: SessionStore
    let actions: OverviewActions

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            ConnectionReason(session: session)
            if session.phase == .disconnected, session.notice?.isConnectionFailure == true {
                HStack(spacing: 10) {
                    if !session.usesStandbyProfile && !session.subscriptions.isEmpty {
                        Button(tr("Refresh Subscriptions"), action: actions.refreshSubscriptions)
                            .disabled(!session.subscriptions.contains { session.canRefresh(provider: $0.name) })
                    }
                    Button(tr("Network Settings…"), action: actions.openNetworkSettings)
                }
                .padding(.top, 6)
            }
        }
    }
}

public struct RecoveryNotice: View {
    private let session: SessionStore
    private let alignment: HorizontalAlignment

    public init(session: SessionStore, alignment: HorizontalAlignment = .leading) {
        self.session = session
        self.alignment = alignment
    }

    public var body: some View {
        VStack(alignment: alignment, spacing: 4) {
            if let fault = session.recoveryFault { Text(fault.message).foregroundStyle(Theme.Text.secondary) }
            StatusLabel(ConnectionPhase.recoveryWarning, tone: .warning)
        }
        .fixedSize(horizontal: false, vertical: true)
        .accessibilityElement(children: .combine)
    }
}

public struct ConnectionReason: View {
    private let session: SessionStore

    public init(session: SessionStore) { self.session = session }

    public var body: some View {
        if let notice = session.notice {
            HStack(spacing: 10) {
                Text(reason(for: notice))
                    .foregroundStyle(Theme.Text.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                    .textSelection(.enabled)
                if let technical = notice.technicalDetail {
                    DetailButton(tr("Details"), detail: technical)
                }
            }
        }
    }

    private func reason(for notice: SessionNotice) -> String {
        if session.phase == .needsRecovery, case .recoveryFailed(let error) = notice {
            return error.message
        }
        return notice.message
    }
}
