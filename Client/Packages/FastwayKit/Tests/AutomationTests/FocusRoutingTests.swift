import Automation
import Domain
import Fixtures
import Session
import Testing

struct FocusRoutingTests {
    private func makeStore() -> SessionStore {
        let engine = FixtureEngine()
        engine.connectDelay = .milliseconds(1)
        return SessionStore(engine: engine, pollInterval: .milliseconds(20))
    }

    private func eventually(_ condition: () -> Bool) async throws {
        let deadline = ContinuousClock.now + .seconds(3)
        while !condition(), ContinuousClock.now < deadline { try await Task.sleep(for: .milliseconds(2)) }
        try #require(condition())
    }

    @Test func aFocusAppliesOnConnectAndRestoresThePreviousMode() async throws {
        let store = makeStore()
        let focus = FocusRouting(session: store)
        await focus.update(.global)
        #expect(!focus.isControllingMode)
        try await ConnectionAutomation(session: store).connect()
        try await eventually { store.mode == .global }
        #expect(focus.isControllingMode)
        await focus.update(.direct)
        #expect(store.mode == .direct)
        await focus.update(nil)
        #expect(store.mode == .rule)
        #expect(!focus.isControllingMode)
    }

    @Test func aManualChangeOutlivesTheFocus() async throws {
        let store = makeStore()
        let focus = FocusRouting(session: store)
        let automation = ConnectionAutomation(session: store)
        try await automation.connect()
        await focus.update(.direct)
        try await automation.setMode(.global)
        #expect(!focus.isControllingMode)
        await focus.update(nil)
        #expect(store.mode == .global)
    }

    @Test func automationCannotReportAnIsolatedTransportChangeAsSuccessful() async throws {
        let engine = FixtureEngine()
        engine.supportsTransportChanges = false
        let store = SessionStore(engine: engine)
        let automation = ConnectionAutomation(session: store)
        await #expect(throws: AutomationError.busy) { try await automation.setTransport(.tunnel) }
        #expect(store.transport == .systemProxy && engine.preferredTransport == .systemProxy)
    }

    @Test func automationReportsWhyItCannotRun() async throws {
        let store = makeStore()
        let automation = ConnectionAutomation(session: store)
        await #expect(throws: AutomationError.notConnected) { try await automation.setMode(.global) }
        try await automation.connect()
        await #expect(throws: AutomationError.unknownNode) { try await automation.select(node: "missing", in: "AUTO") }
        let node = try #require(store.catalog.group(named: "AUTO")?.nodes.last { $0.isAvailable })
        try await automation.select(node: node.name, in: "AUTO")
        #expect(store.catalog.group(named: "AUTO")?.pinned == node.name)
        try await automation.selectAutomatically(in: "AUTO")
        #expect(store.catalog.group(named: "AUTO")?.pinned == nil)
        try await automation.disconnect()
        #expect(store.phase == .disconnected)
    }
}
