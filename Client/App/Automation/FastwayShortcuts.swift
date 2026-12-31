import AppIntents

struct FastwayShortcuts: AppShortcutsProvider {
    static let shortcutTileColor: ShortcutTileColor = .orange

    static var appShortcuts: [AppShortcut] {
        AppShortcut(
            intent: ConnectIntent(),
            phrases: ["Connect \(.applicationName)", "Turn on \(.applicationName)"],
            shortTitle: "Connect", systemImageName: "bolt.fill"
        )
        AppShortcut(
            intent: DisconnectIntent(),
            phrases: ["Disconnect \(.applicationName)", "Turn off \(.applicationName)"],
            shortTitle: "Disconnect", systemImageName: "bolt.slash.fill"
        )
        AppShortcut(
            intent: GetConnectionStatusIntent(),
            phrases: ["Get \(.applicationName) status", "Is \(.applicationName) connected"],
            shortTitle: "Connection Status", systemImageName: "gauge.with.dots.needle.50percent"
        )
        AppShortcut(
            intent: SetRoutingModeIntent(),
            phrases: ["Set \(.applicationName) to \(\.$mode)", "Set the routing mode in \(.applicationName)"],
            shortTitle: "Set Routing Mode", systemImageName: "arrow.triangle.branch"
        )
        AppShortcut(
            intent: RefreshSubscriptionIntent(),
            phrases: ["Refresh the \(.applicationName) subscription"],
            shortTitle: "Refresh Subscription", systemImageName: "arrow.clockwise"
        )
        AppShortcut(
            intent: OpenPageIntent(),
            phrases: ["Open \(\.$target) in \(.applicationName)"],
            shortTitle: "Open Page", systemImageName: "macwindow"
        )
    }
}
