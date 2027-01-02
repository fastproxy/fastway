import AppKit
import Domain
import Fixtures
@testable import MenuBarFeature
import Session
import Testing

struct ConnectionMenuTests {
    @Test func existingProfilesKeepManagementAndCancelableImportInTheMenu() async throws {
        let suite = UUID().uuidString
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        defaults.set(false, forKey: "showsMenuBarItem")
        let preferences = Preferences(defaults: defaults)
        let engine = FixtureEngine()
        engine.savedProviders.append("another")
        engine.importDelay = .seconds(30)
        let session = SessionStore(engine: engine)
        await session.start()
        var commands: [String] = []
        let actions = MenuBarActions(
            openMain: {}, pages: [], companyTitle: { "" }, openNodes: { _ in }, openSettings: {},
            openSubscriptions: { commands.append("manage") }, addSubscription: {},
            importProfile: { commands.append("import") }, showUpdate: {}
        )
        let controller = StatusItemController(
            session: session, preferences: preferences,
            updates: UpdateStore(service: OfflineUpdates(), version: nil, defaults: defaults), actions: actions
        )
        let menu = NSMenu()
        controller.populate(menu)
        try invoke(#require(menu.item(withTitle: tr("Manage Subscriptions…"))))
        let item = try #require(menu.item(withTitle: tr("Import Configuration…")))
        #expect(item.isEnabled)
        try invoke(item)
        #expect(commands == ["manage", "import"])
        let speed = preferences.showsMenuBarRate
        try invoke(#require(menu.item(withTitle: tr("Show Download Speed"))))
        #expect(preferences.showsMenuBarRate != speed)

        let task = try #require(session.importProfile(URL(filePath: "/tmp/replacement.yaml")) { _ in true })
        controller.populate(menu)
        #expect(menu.item(withTitle: tr("Import Configuration…")) == nil)
        try invoke(#require(menu.item(withTitle: tr("Cancel Import"))))
        #expect(await task.value == nil)
        #expect(session.profileName == "example.yaml" && !session.isImporting)
        _ = await session.connect()?.value
        controller.populate(menu)
        #expect(menu.item(withTitle: tr("Import Configuration…"))?.isEnabled == false)
        _ = await session.disconnect()?.value
    }

    @Test func subscriptionCommandsRespectTheProfile() async {
        let firstUse = SessionStore(engine: FixtureEngine(.firstUse))
        await firstUse.start()
        #expect(SubscriptionCommand(session: firstUse) == .add)

        let expandable = SessionStore(engine: FixtureEngine())
        await expandable.start()
        #expect(SubscriptionCommand(session: expandable) == .add)

        let engine = FixtureEngine()
        engine.subscriptionGroup = nil
        let fixed = SessionStore(engine: engine)
        await fixed.start()
        #expect(SubscriptionCommand(session: fixed) == .edit)

        engine.savedProviders.append("another")
        let multiple = SessionStore(engine: engine)
        await multiple.start()
        #expect(SubscriptionCommand(session: multiple) == nil)

        let standby = SessionStore(engine: FixtureEngine(.standby))
        await standby.start()
        #expect(SubscriptionCommand(session: standby) == nil)
    }

    @Test func statusMenuOpensTheCompanyPageAndSelectsInTheRequestedGroup() async throws {
        let defaults = try #require(UserDefaults(suiteName: UUID().uuidString))
        defaults.setVolatileDomain(["showsMenuBarItem": false], forName: UserDefaults.argumentDomain)
        let preferences = Preferences(defaults: defaults)
        try #require(!preferences.displaysMenuBarItem)
        let session = SessionStore(engine: FixtureEngine())
        await session.start()
        var opened = false
        let page = MenuBarPage(title: "Company", symbol: "building.2", isCompanyVPN: true) { opened = true }
        let actions = MenuBarActions(
            openMain: {}, pages: [page], companyTitle: { "Signing in" }, openNodes: { _ in }, openSettings: {},
            openSubscriptions: {}, addSubscription: {}, importProfile: {}, showUpdate: {}
        )
        let updates = UpdateStore(service: OfflineUpdates(), version: nil, defaults: defaults)
        let controller = StatusItemController(session: session, preferences: preferences, updates: updates, actions: actions)
        let menu = NSMenu()
        controller.populate(menu)
        try invoke(#require(menu.item(withTitle: "Company")))
        #expect(opened)
        _ = await session.connect()?.value
        controller.populate(menu)
        #expect(menu.item(withTitle: "Signing in")?.isEnabled == true)
        let group = try #require(session.catalog.group(named: "OpenAI"))
        let node = try #require(group.nodes.first { $0.isAvailable && $0.name != group.pinned })
        let submenu = try #require(menu.item(withTitle: group.name)?.submenu)
        let item = try #require(submenu.items.first { $0.title.contains(node.label.name) })
        try invoke(item)
        let deadline = ContinuousClock.now + .seconds(3)
        while session.catalog.group(named: group.name)?.pinned != node.name, ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(10))
        }
        #expect(session.catalog.group(named: group.name)?.pinned == node.name)
        #expect(session.catalog.group(named: "AUTO")?.pinned == nil)
        _ = await session.disconnect()?.value
    }

    @Test func disconnectCanCancelRecoveryButCannotStopAnotherSession() async throws {
        let engine = FixtureEngine()
        engine.preferredTransport = .tunnel
        engine.recoveryDelay = .seconds(30)
        let session = SessionStore(engine: engine, pollInterval: .milliseconds(10))
        await session.start()
        _ = await session.connect()?.value
        try #require(session.phase == .connected)
        let disconnect = StatusItemController.connectionItem(session: session)
        #expect(disconnect.isEnabled && disconnect.state == .on)
        #expect(SubscriptionCommand(session: session) == nil)

        engine.health = .tunnelLost
        let deadline = ContinuousClock.now + .seconds(3)
        while session.phase != .recoveringTunnel, ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(10))
        }
        try #require(session.phase == .recoveringTunnel)
        let cancel = StatusItemController.connectionItem(session: session)
        try invoke(disconnect)
        await session.settled()
        #expect(session.phase == .disconnected && !engine.isRunning)
        try invoke(cancel)
        #expect(session.phase == .disconnected)

        engine.health = .healthy
        _ = await session.connect()?.value
        try #require(session.phase == .connected)
        try invoke(disconnect)
        #expect(session.phase == .connected && engine.isRunning)
        _ = await session.disconnect()?.value
    }

    private func invoke(_ item: NSMenuItem) throws {
        let target = try #require(item.target as? NSObject)
        let action = try #require(item.action)
        _ = target.perform(action)
    }
}

private struct OfflineUpdates: UpdateService {
    func latestRelease() async throws(UpdateError) -> AppRelease { throw .unreachable }
}
