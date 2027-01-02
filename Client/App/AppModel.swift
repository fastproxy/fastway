import AppIntents
import AppKit
import CompanyVPNFeature
import Domain
import Engine
import MenuBarFeature
import NodesFeature
import Observation
import RulesFeature
import Session
import SettingsFeature
import SwiftUI
import TrafficFeature
import Updates

enum MainPage: String, CaseIterable {
    case overview, traffic, nodes, rules, privateServer, companyVPN

    var title: String {
        switch self {
        case .overview: String(localized: "Overview")
        case .traffic: String(localized: "Traffic")
        case .nodes: String(localized: "Nodes")
        case .rules: String(localized: "Rules")
        case .privateServer: String(localized: "Private Server")
        case .companyVPN: String(localized: "Company VPN")
        }
    }

    var symbol: String {
        switch self {
        case .overview: "gauge.with.dots.needle.50percent"
        case .traffic: "chart.xyaxis.line"
        case .nodes: "point.3.connected.trianglepath.dotted"
        case .rules: "arrow.triangle.branch"
        case .privateServer: "lock.shield"
        case .companyVPN: "building.2"
        }
    }

    var shortcut: KeyEquivalent {
        switch self {
        case .overview: "1"
        case .traffic: "2"
        case .nodes: "3"
        case .rules: "4"
        case .privateServer: "5"
        case .companyVPN: "6"
        }
    }
}

@Observable
final class AppModel {
    let session: SessionStore
    let preferences: Preferences
    let updates: UpdateStore
    let automation: SystemAutomation
    let presence: AppPresence
    private let isIsolated: Bool
    var page = MainPage.overview
    var settingsPane = SettingsPane.general
    var nodeGroup: String?
    var editor: SubscriptionEditor?
    var isImporting = false
    var importCandidate: URL?
    var isSearching = false
    let trafficDisplay = TrafficDisplay()
    let nodesDisplay = NodesDisplay()
    let rulesDisplay = RulesDisplay()

    @ObservationIgnored var openWindow: OpenWindowAction?
    @ObservationIgnored var openSettings: OpenSettingsAction?
    @ObservationIgnored private var statusItem: StatusItemController?
    @ObservationIgnored private let notifier = DisconnectNotifier()

    init() throws {
        let engine = try Self.makeEngine()
        isIsolated = !engine.supportsTransportChanges
        if !isIsolated { Self.migratePreferences() }
        session = SessionStore(engine: engine)
        preferences = Preferences()
        updates = UpdateStore(
            service: GitHubUpdates(),
            version: (Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String).flatMap(AppVersion.init)
        )
        presence = AppPresence(preferences: preferences)
        automation = SystemAutomation(session: session)
        AppDependencyManager.shared.add(dependency: self)
    }

    func start() {
        statusItem = StatusItemController(session: session, preferences: preferences, updates: updates, actions: MenuBarActions(
            openMain: { [weak self] in self?.showMain() },
            pages: MainPage.allCases.map { page in
                MenuBarPage(title: page.title, symbol: page.symbol, isCompanyVPN: page == .companyVPN) { [weak self] in
                    self?.showMain(page)
                }
            },
            companyTitle: { [session] in
                session.companyVPNSettings != nil || session.companyVPNActive ? session.companyVPNStatus.displayTitle : nil
            },
            openNodes: { [weak self] in self?.showNodes(group: $0) },
            openSettings: { [weak self] in self?.showSettings() },
            openSubscriptions: { [weak self] in self?.showSettings(.subscription) },
            addSubscription: { [weak self] in self?.addSubscription() },
            importProfile: { [weak self] in self?.importProfile() },
            showUpdate: { [weak self] in self?.showSettings(.advanced) }
        ))
        session.onUnexpectedDisconnect = { [weak self] notice in
            guard let self, preferences.notifiesOnDisconnect else { return }
            notifier.post(notice)
        }
        session.onAuthorizationRequired = { [weak self] in self?.showMain() }
        observeAppearance()
        presence.start()
        automation.start(isolated: isIsolated)
        if !isIsolated { updates.start() }
    }

    func showMain(_ page: MainPage? = nil) {
        if let page, self.page != page { self.page = page }
        presence.prepareForWindow()
        NSApp.activate()
        if let key = NSApp.keyWindow, key.identifier?.rawValue == SceneID.main, key.isVisible, !key.isMiniaturized { return }
        openWindow?(id: SceneID.main)
    }

    func showNodes(group: String) {
        nodeGroup = group
        showMain(.nodes)
    }

    func showSettings(_ pane: SettingsPane? = nil) {
        if let pane { settingsPane = pane }
        presence.prepareForWindow()
        NSApp.activate()
        openSettings?()
    }

    func checkForUpdates() {
        showSettings(.advanced)
        updates.check()
    }

    func quit() {
        guard presence.staysInMenuBar else { return NSApp.terminate(nil) }
        retireToMenuBar()
    }

    func retireToMenuBar() {
        guard NSApp.modalWindow == nil else { return NSSound.beep() }
        session.cancelAuthorization()
        editor = nil
        isImporting = false
        presence.retire()
    }

    var subscriptionCommand: SubscriptionCommand? { SubscriptionCommand(session: session) }

    func addSubscription() {
        guard let command = subscriptionCommand else { return }
        showMain()
        switch command {
        case .add: editor = SubscriptionEditor(minutes: session.defaultRefreshMinutes)
        case .edit: editor = SubscriptionEditor(subscription: session.onlySubscription, minutes: session.defaultRefreshMinutes)
        }
    }

    func importProfile() {
        guard session.canEditProfile else { return }
        showMain()
        isImporting = true
    }

    func find() {
        showMain()
        isSearching = true
    }

    var latencyGroup: ProxyGroup? { session.catalog.group(named: nodeGroup) ?? session.catalog.defaultGroup }

    var showsConnectionPlaceholder: Bool {
        guard !session.phase.isOnline else { return false }
        switch page {
        case .overview, .companyVPN: return false
        case .nodes: return latencyGroup == nil
        case .traffic, .rules, .privateServer: return true
        }
    }

    var canFind: Bool {
        guard !showsConnectionPlaceholder else { return false }
        switch page {
        case .nodes: return latencyGroup != nil
        case .rules: return !session.rules.isEmpty
        default: return false
        }
    }

    func testLatency() {
        guard let group = latencyGroup else { return }
        if session.measurements[group.name] == nil {
            showMain(.nodes)
            session.measure(group: group.name)
        } else {
            session.cancelMeasurement(group: group.name)
        }
    }

    var refreshableProviders: [String] {
        let names = session.phase == .connected ? session.catalog.providers.map(\.name) : session.subscriptions.map(\.name)
        return names.filter(session.canRefresh)
    }

    func refreshSubscriptions() {
        if session.phase == .connected {
            for provider in refreshableProviders { session.refresh(provider: provider) }
        } else {
            session.refreshSavedSubscriptions()
        }
    }

    private func observeAppearance() {
        withObservationTracking {
            NSApp.appearance = switch preferences.appearance {
            case .system: nil
            case .light: NSAppearance(named: .aqua)
            case .dark: NSAppearance(named: .darkAqua)
            }
        } onChange: { [weak self] in
            Task { @MainActor in self?.observeAppearance() }
        }
    }

    private static func migratePreferences() {
        guard Bundle.main.bundleIdentifier == "com.aiomni.fastway" else { return }
        let defaults = UserDefaults.standard
        if defaults.object(forKey: "showsMenuBarRate") == nil, let speed = defaults.object(forKey: "showMenuSpeed") as? Bool {
            defaults.set(speed, forKey: "showsMenuBarRate")
        }
        guard let preview = defaults.persistentDomain(forName: "com.aiomni.fastway.client") else { return }
        let keys = [
            "appearance", "runMode", "showsMenuBarItem", "showsMenuBarRate", "notifiesOnDisconnect", "checksForUpdates",
            "nodes.showsInspector", "Fastway.UseTUN", "Fastway.AutomaticallyRecoverTUN"
        ]
        for key in keys where defaults.object(forKey: key) == nil {
            if let value = preview[key] { defaults.set(value, forKey: key) }
        }
    }

    private static func makeEngine() throws -> EngineAdapter {
        let environment = ProcessInfo.processInfo.environment
        #if DEBUG
        if let path = environment["FASTWAY_ISOLATED_DIRECTORY"], path.hasPrefix("/") {
            return EngineAdapter(isolatedDirectory: URL(fileURLWithPath: path, isDirectory: true))
        }
        #endif
        guard environment["FASTWAY_FIXTURE"] == nil, environment["FASTWAY_ISOLATED_DIRECTORY"] == nil else {
            throw CocoaError(.featureUnsupported)
        }
        return try EngineAdapter()
    }
}
