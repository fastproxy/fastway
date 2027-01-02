import Domain
import MenuBarFeature
import Session
import SwiftUI
import TrafficFeature

struct AppCommands: Commands {
    let app: AppModel
    @AppStorage("nodes.showsInspector") private var showsNodeInspector = true
    @AppStorage("rules.showsInspector") private var showsRuleInspector = false
    @Environment(\.openURL) private var openURL

    private var showsInspector: Bool { app.page == .rules ? showsRuleInspector : showsNodeInspector }

    private var hasInspector: Bool {
        guard !app.showsConnectionPlaceholder else { return false }
        return app.page == .rules || app.page == .nodes && app.latencyGroup != nil
    }

    var body: some Commands {
        CommandGroup(after: .appInfo) {
            Button(String(localized: "Check for Updates…"), action: app.checkForUpdates)
                .disabled(app.updates.status == .checking)
        }
        CommandGroup(replacing: .newItem) {
            Button(
                app.subscriptionCommand != .edit ? String(localized: "Add Subscription…") : String(localized: "Edit Subscription…"),
                action: app.addSubscription
            )
                .keyboardShortcut("n")
                .disabled(app.subscriptionCommand == nil)
            Button(String(localized: "Import Configuration…"), action: app.importProfile)
                .keyboardShortcut("o")
                .disabled(!app.session.canEditProfile)
        }
        CommandGroup(after: .textEditing) {
            Button(String(localized: "Find…"), action: app.find)
                .keyboardShortcut("f")
                .disabled(!app.canFind)
        }
        CommandGroup(before: .sidebar) {
            Button(String(localized: "Open Fastway")) { app.showMain() }.keyboardShortcut("0")
            ForEach(MainPage.allCases, id: \.self) { page in
                Button(page.title) { app.showMain(page) }.keyboardShortcut(page.shortcut)
            }
            Divider()
            Button(app.trafficDisplay.isPaused(for: app.session) ? String(localized: "Resume Traffic Display") : String(localized: "Pause Traffic Display")) {
                app.trafficDisplay.togglePause(session: app.session)
            }
            .disabled(app.page != .traffic || !app.session.phase.isOnline)
            Divider()
        }
        SidebarCommands()
        CommandGroup(after: .sidebar) {
            Button(showsInspector ? String(localized: "Hide Inspector") : String(localized: "Show Inspector")) {
                if app.page == .rules { showsRuleInspector.toggle() } else { showsNodeInspector.toggle() }
            }
            .keyboardShortcut("i", modifiers: [.command, .control])
            .disabled(!hasInspector)
        }
        CommandMenu(String(localized: "Connection")) {
            Button(app.session.connectionActionTitle, action: app.session.toggleConnection)
                .keyboardShortcut("k")
                .disabled(!app.session.canToggleConnection)
            Picker(String(localized: "Connection Method"), selection: Binding(
                get: { app.session.transport }, set: { app.session.setTransport($0) }
            )) {
                ForEach(Transport.allCases, id: \.self) { Text($0.title).tag($0) }
            }
            .pickerStyle(.inline)
            .disabled(!app.session.canChangeTransport)
            Picker(String(localized: "Routing Mode"), selection: Binding(get: { app.session.mode }, set: { app.session.setMode($0) })) {
                ForEach(RoutingMode.allCases, id: \.self) { Text($0.title).tag($0) }
            }
            .pickerStyle(.inline)
            .disabled(app.session.phase != .connected)
            Divider()
            Button(automaticTitle) {
                guard let group = pinnedGroup else { return }
                app.session.select(node: nil, in: group.name)
            }
            .keyboardShortcut("r", modifiers: [.command, .shift])
            .disabled(pinnedGroup == nil)
            Button(testTitle, action: app.testLatency)
                .keyboardShortcut("t", modifiers: [.command, .shift])
                .disabled(app.session.phase != .connected || app.latencyGroup?.nodes.isEmpty != false)
            Button(String(localized: "Refresh Subscriptions"), action: app.refreshSubscriptions)
                .keyboardShortcut("r")
                .disabled(app.refreshableProviders.isEmpty)
        }
        CommandGroup(replacing: .appTermination) {
            if app.presence.staysInMenuBar {
                Button(String(localized: "Quit to Menu Bar"), action: app.quit).keyboardShortcut("q")
                Button(String(localized: "Quit Fastway Completely")) { NSApp.terminate(nil) }
                    .keyboardShortcut("q", modifiers: [.command, .option])
            } else {
                Button(String(localized: "Quit Fastway"), action: app.quit).keyboardShortcut("q")
            }
        }
        CommandGroup(replacing: .help) {
            Button(String(localized: "Fastway User Guide")) { openURL(guide) }
        }
    }

    private var pinnedGroup: ProxyGroup? {
        guard app.page == .nodes, app.session.phase == .connected, let group = app.latencyGroup,
              group.allowsAutomatic, group.pinned != nil else { return nil }
        return group
    }

    private var automaticTitle: String {
        guard let group = pinnedGroup else { return String(localized: "Restore Automatic Selection") }
        return String(localized: "Restore Automatic Selection in \(group.name)")
    }

    private var testTitle: String {
        guard let group = app.latencyGroup else { return String(localized: "Test Latency") }
        return app.session.measurements[group.name] == nil
            ? String(localized: "Test All Nodes in \(group.name)") : String(localized: "Stop Testing \(group.name)")
    }

    private var guide: URL {
        let isChinese = Bundle.main.preferredLocalizations.first?.hasPrefix("zh") == true
        return URL(string: "https://github.com/fastproxy/fastway/blob/main/docs/guide\(isChinese ? ".zh-CN" : "").md")!
    }
}
