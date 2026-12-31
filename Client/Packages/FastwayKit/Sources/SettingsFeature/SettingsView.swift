import DesignSystem
public import Session
public import SwiftUI

public enum SettingsPane: String, CaseIterable, Sendable {
    case general, subscription, network, advanced

    var title: String {
        switch self {
        case .general: tr("General")
        case .subscription: tr("Subscription")
        case .network: tr("Network")
        case .advanced: tr("Advanced")
        }
    }

    var symbol: String {
        switch self {
        case .general: "gearshape"
        case .subscription: "arrow.triangle.2.circlepath"
        case .network: "network"
        case .advanced: "slider.horizontal.3"
        }
    }
}

public struct SettingsView: View {
    private let session: SessionStore
    private let preferences: Preferences
    private let updates: UpdateStore
    private let releases: URL
    @Binding private var pane: SettingsPane

    public init(session: SessionStore, preferences: Preferences, updates: UpdateStore, releases: URL, pane: Binding<SettingsPane>) {
        self.session = session
        self.preferences = preferences
        self.updates = updates
        self.releases = releases
        _pane = pane
    }

    public var body: some View {
        NavigationSplitView {
            SidebarList(
                items: SettingsPane.allCases.map { SidebarItem(id: $0, title: $0.title, symbol: $0.symbol) },
                selection: $pane
            )
            .navigationSplitViewColumnWidth(min: 150, ideal: 156, max: 160)
            .toolbar(removing: .sidebarToggle)
        } detail: {
            ScrollView {
                VStack(alignment: .leading, spacing: Theme.Spacing.card) { content }
                    .padding(Theme.Spacing.card)
                    .frame(maxWidth: .infinity, alignment: .topLeading)
            }
            .safeAreaInset(edge: .top, spacing: 0) {
                SessionFeedback(session: session, showsConnectionAlerts: true)
                    .padding(.horizontal, Theme.Spacing.card)
            }
            .scrollBounceBehavior(.basedOnSize)
            .stagePage()
            .navigationTitle(pane.title)
        }
        .windowMinimizeBehavior(.disabled)
        .windowResizeBehavior(.disabled)
        .frame(width: 720, height: 410)
    }

    @ViewBuilder private var content: some View {
        switch pane {
        case .general: GeneralPane(preferences: preferences)
        case .subscription: SubscriptionPane(session: session)
        case .network: NetworkPane(session: session)
        case .advanced: AdvancedPane(session: session, updates: updates, releases: releases)
        }
    }
}

struct SettingsToggle: View {
    let title: String
    @Binding var isOn: Bool

    var body: some View {
        Toggle(title, isOn: $isOn).toggleStyle(.switch).controlSize(.small).tint(Theme.accentFill).labelsHidden()
    }
}
