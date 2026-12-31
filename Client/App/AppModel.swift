import AppIntents
import AppKit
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
    case overview, traffic, nodes, rules, privateServer

    var title: String {
        switch self {
        case .overview: String(localized: "Overview")
        case .traffic: String(localized: "Traffic")
        case .nodes: String(localized: "Nodes")
        case .rules: String(localized: "Rules")
        case .privateServer: String(localized: "Private Server")
        }
    }

    var symbol: String {
        switch self {
        case .overview: "gauge.with.dots.needle.50percent"
        case .traffic: "chart.xyaxis.line"
        case .nodes: "point.3.connected.trianglepath.dotted"
        case .rules: "arrow.triangle.branch"
        case .privateServer: "lock.shield"
        }
    }

    var shortcut: KeyEquivalent {
        switch self {
        case .overview: "1"
        case .traffic: "2"
        case .nodes: "3"
        case .rules: "4"
        case .privateServer: "5"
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
            openNodes: { [weak self] in self?.showNodes(group: $0) },
            openSettings: { [weak self] in self?.showSettings() },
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
        if !isIsolated {
            automation.start()
            updates.start()
        }
        Task { await session.start() }
    }

    func showMain(_ page: MainPage? = nil) {
        if let page { self.page = page }
        if let key = NSApp.keyWindow, key.identifier?.rawValue == SceneID.main { return }
        presence.prepareForWindow()
        NSApp.activate()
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

    var canEditSubscription: Bool { session.canEditProfile && !session.usesStandbyProfile }

    func addSubscription() {
        guard canEditSubscription else { return }
        showMain()
        editor = SubscriptionEditor(subscription: session.onlySubscription, minutes: session.defaultRefreshMinutes)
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
        case .overview: return false
        case .nodes: return latencyGroup == nil
        case .traffic, .rules, .privateServer: return true
        }
    }

    var canFind: Bool {
        switch page {
        case .nodes: latencyGroup != nil
        case .rules: !session.rules.isEmpty
        default: false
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

    private static func makeEngine() throws -> EngineAdapter {
        let environment = ProcessInfo.processInfo.environment
        #if DEBUG
        if let path = environment["FASTWAY_ISOLATED_DIRECTORY"], path.hasPrefix("/") {
            return EngineAdapter(isolatedDirectory: URL(filePath: path, directoryHint: .isDirectory))
        }
        #endif
        guard environment["FASTWAY_FIXTURE"] == nil, environment["FASTWAY_ISOLATED_DIRECTORY"] == nil else {
            throw CocoaError(.featureUnsupported)
        }
        return try EngineAdapter()
    }
}
