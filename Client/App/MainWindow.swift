import CompanyVPNFeature
import Automation
import DesignSystem
import Domain
import NodesFeature
import OverviewFeature
import PrivateServerFeature
import RulesFeature
import Session
import SettingsFeature
import SwiftUI
import TrafficFeature
import Updates

struct MainWindow: View {
    @Bindable var app: AppModel
    @Environment(\.openWindow) private var openWindow
    @Environment(\.openSettings) private var openSettings
    @State private var sidebarWidth: CGFloat = 196

    private static let items = MainPage.allCases.map { SidebarItem(id: $0, title: $0.title, symbol: $0.symbol) }

    var body: some View {
        NavigationSplitView {
            SidebarList(items: Self.items, selection: $app.page)
                .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { if $0 >= 180 { sidebarWidth = min($0, 220) } }
                .navigationSplitViewColumnWidth(min: 180, ideal: 196, max: 220)
        } detail: {
            MainDetail(app: app)
        }
        .overlay(alignment: .bottomLeading) { UpdateCard(updates: app.updates, width: sidebarWidth) }
        .frame(minWidth: 980, minHeight: 640)
        .onChange(of: app.session.phase.isOnline) { _, online in
            if !online { app.trafficDisplay.resume() }
        }
        .onChange(of: app.session.rulesVersion, initial: true) { _, version in
            app.rulesDisplay.discardOldSnapshots(currentVersion: version)
        }
        .importsProfile(isPresented: $app.isImporting, candidate: $app.importCandidate, session: app.session)
        .sheet(item: $app.editor) { SubscriptionSheet(session: app.session, editor: $0) }
        .sheet(isPresented: Binding(
            get: { app.session.authorization != nil }, set: { if !$0 { app.session.cancelAuthorization() } }
        )) { TunnelAuthorizationSheet(session: app.session) }
        .dropDestination(for: URL.self) { urls, _ in
            guard app.session.canEditProfile, let url = urls.first(where: isProfile) else { return }
            app.importCandidate = url
        }
        .onAppear {
            app.openWindow = openWindow
            app.openSettings = openSettings
        }
    }

    private func isProfile(_ url: URL) -> Bool {
        url.isFileURL && ["yaml", "yml", "json"].contains(url.pathExtension.lowercased())
    }
}

private struct MainDetail: View {
    @Bindable var app: AppModel

    var body: some View {
        pages
            .frame(minWidth: 760, maxWidth: .infinity, maxHeight: .infinity)
            .overlay(alignment: .top) {
                SessionFeedback(
                    session: app.session, showsConnectionAlerts: app.page != .overview && !app.showsConnectionPlaceholder
                )
            }
            .stagePage(fadesBandsAtTop: app.page != .overview)
    }

    @ViewBuilder private var pages: some View {
        let session = app.session
        if app.showsConnectionPlaceholder {
            ConnectionPlaceholder(app: app).navigationTitle(app.page.title)
        } else {
            switch app.page {
            case .overview:
                OverviewPage(session: session, isModeSetByFocus: app.automation.focus.isControllingMode, actions: OverviewActions(
                    addSubscription: app.addSubscription, importProfile: app.importProfile, showNodes: app.showNodes,
                    openNetworkSettings: { app.showSettings(.network) }, refreshSubscriptions: app.refreshSubscriptions
                ))
            case .traffic: TrafficPage(session: session, display: app.trafficDisplay)
            case .nodes:
                NodesPage(session: session, display: app.nodesDisplay, group: $app.nodeGroup, isSearching: $app.isSearching)
            case .rules: RulesPage(session: session, display: app.rulesDisplay, isSearching: $app.isSearching)
            case .privateServer: PrivateServerPage(session: session, showNodes: app.showNodes)
            case .companyVPN: CompanyVPNPage(session: session)
            }
        }
    }
}

private struct ConnectionPlaceholder: View {
    let app: AppModel
    private var session: SessionStore { app.session }
    private var needsProfile: Bool { session.phase == .disconnected && !session.hasProfile }
    private var requiresLocalProfile: Bool {
        app.page == .privateServer && session.phase == .disconnected && session.notice == nil
            && session.hasProfile && (!session.subscriptions.isEmpty || !session.catalog.providers.isEmpty)
    }

    var body: some View {
        if requiresLocalProfile {
            UnsupportedPrivateServer {
                ProfileButtons(session: session, importProfile: app.importProfile)
            }
        } else {
            connectionState
        }
    }

    private var connectionState: some View {
        let title = needsProfile ? String(localized: "No Configuration") : session.connectionTitle
        return EmptyState(symbol: app.page.symbol, title: title) {
            VStack(spacing: 16) {
                if !needsProfile {
                    if session.phase == .recoveringTunnel {
                        Text(session.recoveryProgress).foregroundStyle(Theme.Text.secondary).monospacedDigit()
                        RecoveryNotice(session: session, alignment: .center)
                    } else {
                        ConnectionReason(session: session)
                            .multilineTextAlignment(.center)
                    }
                }
                action
                if app.page == .privateServer, session.phase == .disconnected, session.notice == nil {
                    PrivateServerGuide()
                }
            }
        }
        .padding(.bottom, 36)
    }

    @ViewBuilder private var action: some View {
        if session.phase.isChanging && session.phase != .recoveringTunnel {
            ProgressView().controlSize(.small)
        } else if needsProfile {
            if app.page == .privateServer {
                ProfileButtons(session: session, importProfile: app.importProfile)
            } else {
                ProfileButtons(session: session, addSubscription: app.addSubscription, importProfile: app.importProfile)
            }
        } else {
            Button(session.connectionActionTitle) {
                guard !session.phase.isOnline else { return }
                session.toggleConnection()
            }
            .primaryAction()
            .disabled(!session.canToggleConnection)
            .help(session.phase == .needsRecovery ? session.connectionActionTitle : session.transport.title)
        }
    }
}

struct SettingsWindow: View {
    @Bindable var app: AppModel

    var body: some View {
        SettingsView(session: app.session, preferences: app.preferences, updates: app.updates, releases: GitHubUpdates.releases, pane: $app.settingsPane)
    }
}
