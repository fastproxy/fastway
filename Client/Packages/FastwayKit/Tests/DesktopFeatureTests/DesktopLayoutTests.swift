import AppKit
import CompanyVPNFeature
import DesignSystem
import Domain
import Fixtures
import NodesFeature
import OverviewFeature
import PrivateServerFeature
import RulesFeature
import Session
import SettingsFeature
import SwiftUI
import Testing
import TrafficFeature

struct DesktopLayoutTests {
    private struct OfflineUpdates: UpdateService {
        func latestRelease() async throws(UpdateError) -> AppRelease { throw .notPublished }
    }

    private func render<Content: View>(
        _ name: String, width: CGFloat = 760, height: CGFloat = 580, @ViewBuilder content: () -> Content
    ) async throws {
        _ = NSApplication.shared
        let controller = NSHostingController(rootView: content())
        let proposed = NSSize(width: width, height: height)
        let size = controller.sizeThatFits(in: proposed)
        #expect(size.width <= width + 1, "\(name) exceeds its available width")
        #expect(size.height <= height + 1, "\(name) exceeds its available height")
        guard let path = ProcessInfo.processInfo.environment["FASTWAY_RENDER_DESKTOP"] else { return }

        let folder = URL(filePath: path, directoryHint: .isDirectory)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        let window = NSWindow(contentRect: .init(origin: .zero, size: proposed), styleMask: .borderless,
                              backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        if ProcessInfo.processInfo.environment["FASTWAY_RENDER_DARK"] == "1" {
            window.appearance = NSAppearance(named: .darkAqua)
        }
        window.contentViewController = controller
        defer { window.close() }
        window.setContentSize(proposed)
        let view = controller.view
        view.layoutSubtreeIfNeeded()
        try await Task.sleep(for: .milliseconds(180))
        view.layoutSubtreeIfNeeded()
        let rep = try #require(view.bitmapImageRepForCachingDisplay(in: view.bounds))
        view.cacheDisplay(in: view.bounds, to: rep)
        let png = try #require(rep.representation(using: .png, properties: [:]))
        try png.write(to: folder.appending(path: name + ".png"))
    }

    @Test func pagesFitTheSmallestDetailPane() async throws {
        let engine = FixtureEngine(.longNames)
        let session = SessionStore(engine: engine, pollInterval: .seconds(60))
        await session.start()
        _ = await session.connect()?.value
        defer { try? session.prepareForQuit() }
        try #require(session.phase == .connected)
        session.traffic.reset()
        let start = ContinuousClock.now
        var down: UInt64 = 8_500_000_000
        for second in 1...60 {
            down += UInt64(800_000 + (second * 742_109) % 4_000_000)
            session.traffic.record(
                TrafficCounters(uploaded: UInt64(700_000_000 + second * 150_000), downloaded: down, activeConnections: 17),
                at: start + .seconds(second), date: .now.addingTimeInterval(Double(second - 60))
            )
        }
        let actions = OverviewActions(
            addSubscription: {}, importProfile: {}, showNodes: { _ in }, openNetworkSettings: {}, refreshSubscriptions: {}
        )
        try await render("overview") { OverviewPage(session: session, actions: actions).stagePage(fadesBandsAtTop: false) }
        try await render("traffic") { TrafficPage(session: session, display: TrafficDisplay()).stagePage() }
        try await render("nodes") {
            NodesPage(session: session, display: NodesDisplay(), group: .constant(nil), isSearching: .constant(false)).stagePage()
        }
        try await render("rules") {
            RulesPage(session: session, display: RulesDisplay(), isSearching: .constant(false)).stagePage()
        }
        try await render("company") { CompanyVPNPage(session: session).stagePage() }
        let initial = SessionStore(engine: FixtureEngine(.firstUse))
        await initial.start()
        try await render("first-use") { OverviewPage(session: initial, actions: actions).stagePage(fadesBandsAtTop: false) }
        try await render("company-edit") { CompanyVPNPage(session: initial).stagePage() }

        let paired = SessionStore(engine: FixtureEngine(.privateServer), pollInterval: .seconds(60))
        await paired.start()
        _ = await paired.connect()?.value
        defer { try? paired.prepareForQuit() }
        let server = try #require(paired.privateServer)
        server.refresh()
        let deadline = ContinuousClock.now + .seconds(2)
        while server.status == nil, ContinuousClock.now < deadline { try await Task.sleep(for: .milliseconds(10)) }
        try #require(server.status != nil)
        try await render("private") { PrivateServerPage(session: paired, showNodes: { _ in }).stagePage() }
    }

    @Test func settingsAndSubscriptionDraftStayWithinTheirWindows() async throws {
        let suite = UUID().uuidString
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let engine = FixtureEngine()
        let session = SessionStore(engine: engine)
        await session.start()
        let preferences = Preferences(defaults: defaults)
        let updates = UpdateStore(service: OfflineUpdates(), version: nil, defaults: defaults)
        let releases = try #require(URL(string: "https://example.invalid/"))
        for pane in SettingsPane.allCases {
            try await render("settings-" + pane.rawValue, width: 720, height: pane == .subscription ? 580 : 410) {
                SettingsView(session: session, preferences: preferences, updates: updates, releases: releases, pane: .constant(pane))
            }
        }
        try await render("editor", width: 460, height: 340) {
            SubscriptionSheet(session: session, editor: SubscriptionEditor(minutes: 60))
        }
        engine.savedProviders += ["Other / Premium IEPL Dedicated Line | International and Streaming"]
        let multiple = SessionStore(engine: engine)
        await multiple.start()
        try await render("subscriptions", width: 720, height: 580) {
            SettingsView(session: multiple, preferences: preferences, updates: updates, releases: releases, pane: .constant(.subscription))
        }
        #expect(session.canEditProfile)
    }
}
