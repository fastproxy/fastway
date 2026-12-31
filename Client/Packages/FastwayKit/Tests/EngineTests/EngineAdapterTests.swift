import Domain
import Engine
import Foundation
import Testing
import Session

nonisolated private let core = ProcessInfo.processInfo.environment["FASTWAY_CORE_EXECUTABLE"]

@Suite(.enabled(if: core != nil, "Set FASTWAY_CORE_EXECUTABLE to exercise the real engine"))
struct EngineAdapterTests {
    private static let profile = """
    mode: rule
    proxies:
      - {name: "🇯🇵 Loopback", type: socks5, server: 127.0.0.1, port: 9}
      - {name: Spare, type: socks5, server: 127.0.0.1, port: 9}
    proxy-groups:
      - {name: AUTO, type: select, proxies: ["🇯🇵 Loopback", Spare]}
    rules:
      - IP-CIDR,10.0.0.0/8,DIRECT,no-resolve
      - MATCH,AUTO
    """

    @Test func savedNodeSurvivesRelaunchUntilReplacedOrForgotten() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        let source = root.appending(path: "test.yaml")
        try Data(Self.profile.utf8).write(to: source)
        let folder = root.appending(path: "state")
        let engine = EngineAdapter(isolatedDirectory: folder)
        try await engine.importProfile(source)
        let store = SessionStore(engine: engine)
        await store.start()
        defer { try? store.prepareForQuit() }
        #expect(!store.canChangeTransport)
        let start = try #require(store.connect())
        #expect(await start.value == nil)
        let choose = try #require(store.select(node: "Spare", in: "AUTO"))
        #expect(await choose.value == nil)
        #expect(store.catalog.defaultGroup?.canRemember == true)
        let save = try #require(store.remember(node: "Spare", in: "AUTO", enabled: true))
        #expect(await save.value == nil)
        #expect(store.hasRememberedSelections)
        #expect(store.rememberedGroups == ["AUTO"])
        let stop = try #require(store.disconnect())
        #expect(await stop.value == nil)

        let reopened = EngineAdapter(isolatedDirectory: folder)
        defer { try? reopened.disconnect() }
        let snapshot = try await reopened.connect()
        #expect(snapshot.catalog.defaultGroup?.pinned == "Spare")
        #expect(reopened.rememberedGroups == ["AUTO"])
        try await reopened.select(node: "🇯🇵 Loopback", in: "AUTO")
        #expect(!reopened.hasRememberedSelections)
        _ = try await reopened.snapshot()
        try await reopened.remember(node: "🇯🇵 Loopback", in: "AUTO", enabled: true)
        try reopened.disconnect()
        #expect(reopened.hasRememberedSelections)
        try reopened.clearRememberedSelections()
        #expect(!reopened.hasRememberedSelections)
    }

    @Test func aLoopbackProfileRunsThroughTheRealEngine() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "fastway-client-\(UUID().uuidString)")
        defer { try? FileManager.default.removeItem(at: root) }
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        let source = root.appending(path: "loopback.yaml")
        try Data(Self.profile.utf8).write(to: source)
        let engine = EngineAdapter(isolatedDirectory: root.appending(path: "data"), defaults: try #require(UserDefaults(suiteName: root.lastPathComponent)))

        await #expect(throws: ClientError.missingProfile) { _ = try await engine.connect() }
        try await engine.importProfile(source)
        #expect(engine.profileName == "loopback.yaml")
        #expect(try await engine.savedCatalog().defaultGroup?.nodes.count == 2)

        let first = try await engine.connect()
        defer { try? engine.disconnect() }
        #expect(first.rules.count == 2)
        #expect(first.catalog.defaultGroup?.currentNode?.label == NodeLabel("🇯🇵 Loopback"))
        try await engine.select(node: "Spare", in: "AUTO")
        try await engine.setMode(.global)
        let second = try await engine.snapshot()
        #expect(second.mode == .global)
        #expect(second.catalog.defaultGroup?.current == "Spare")
        #expect(second.rules == first.rules)

        let other = EngineAdapter(isolatedDirectory: root.appending(path: "data"))
        await #expect(throws: ClientError.anotherInstanceRunning) { _ = try await other.connect() }
        try engine.disconnect()
        #expect(!engine.isRunning)
        #expect(!engine.requiresCleanup)
    }
}
