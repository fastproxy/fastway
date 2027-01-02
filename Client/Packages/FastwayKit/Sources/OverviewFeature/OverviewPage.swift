import DesignSystem
import Domain
public import Session
public import SwiftUI

public struct OverviewActions {
    let addSubscription: () -> Void
    let importProfile: () -> Void
    let showNodes: (String) -> Void
    let openNetworkSettings: () -> Void
    let refreshSubscriptions: () -> Void

    public init(
        addSubscription: @escaping () -> Void, importProfile: @escaping () -> Void,
        showNodes: @escaping (String) -> Void, openNetworkSettings: @escaping () -> Void,
        refreshSubscriptions: @escaping () -> Void
    ) {
        self.addSubscription = addSubscription
        self.importProfile = importProfile
        self.showNodes = showNodes
        self.openNetworkSettings = openNetworkSettings
        self.refreshSubscriptions = refreshSubscriptions
    }
}

public struct OverviewPage: View {
    private let session: SessionStore
    private let isModeSetByFocus: Bool
    private let actions: OverviewActions

    public init(session: SessionStore, isModeSetByFocus: Bool = false, actions: OverviewActions) {
        self.session = session
        self.isModeSetByFocus = isModeSetByFocus
        self.actions = actions
    }

    public var body: some View {
        Group {
            if showsDashboard {
                Dashboard(session: session, isModeSetByFocus: isModeSetByFocus, actions: actions)
            } else {
                WelcomePage(session: session, actions: actions)
            }
        }
        .navigationTitle(tr("Overview"))
        .toolbar {
            if showsDashboard { ConnectionToolbar(session: session) }
        }
    }

    private var showsDashboard: Bool { session.hasProfile || session.phase == .needsRecovery }
}

private struct Dashboard: View {
    let session: SessionStore
    let isModeSetByFocus: Bool
    let actions: OverviewActions

    var body: some View {
        VStack(spacing: 0) {
            LiveField(session: session)
                .padding(.top, 114)
                .overlay(alignment: .top) { header.padding(.top, 8) }
            route.padding(.top, Theme.Spacing.card)
            ProxyFooter(session: session)
                .padding(.horizontal, Theme.Spacing.page)
                .padding(.vertical, 10)
        }
    }

    private var header: some View {
        ConnectionHeader(session: session, isModeSetByFocus: isModeSetByFocus, actions: actions)
            .padding(.horizontal, Theme.Spacing.page)
    }

    private var route: some View {
        VStack(spacing: Theme.Spacing.card) {
            RouteRail(session: session)
                .task(id: session.privateServer.map(ObjectIdentifier.init)) { await session.privateServer?.watchStatus() }
            if session.hasProfile {
                TileRow(session: session, actions: actions).frame(height: 132)
            }
        }
        .padding(.horizontal, Theme.Spacing.page)
    }
}

private struct LiveField: View {
    let session: SessionStore

    var body: some View {
        SpeedField(
            phase: phase,
            window: SpeedWindow(session.traffic.samples.map { SpeedBar(date: $0.date, download: $0.download, upload: $0.upload) }),
            text: text
        )
    }

    private var phase: SpeedField.Phase {
        switch session.phase {
        case .connected, .switchingTransport, .disconnecting: .live
        case .connecting, .recoveringTunnel: .connecting
        case .disconnected, .needsRecovery: .idle
        }
    }

    private var text: SpeedFieldText {
        let download = ScaledQuantity.rate(session.traffic.download).text
        let upload = ScaledQuantity.rate(session.traffic.upload).text
        return SpeedFieldText(
            title: tr("Traffic over the last minute"), download: tr("Download"), upload: tr("Upload"),
            seconds: tr("Seconds"), summary: tr("Download \(download), upload \(upload)"),
            axis: [tr("60 s ago"), tr("30 s ago"), tr("Now")]
        )
    }
}
