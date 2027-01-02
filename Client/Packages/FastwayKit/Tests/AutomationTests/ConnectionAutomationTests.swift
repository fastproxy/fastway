import Automation
import Domain
import Fixtures
import Session
import Testing

struct ConnectionAutomationTests {
    @Test func launchConnectsOnlyForAnExplicitRequestAfterRecovery() async {
        let engine = FixtureEngine()
        let session = SessionStore(engine: engine)
        let automation = ConnectionAutomation(session: session)
        await automation.start(arguments: ["Fastway"])
        await automation.start(arguments: ["Fastway", "--connect", "other"])
        #expect(!engine.isRunning)
        await automation.start(arguments: ["Fastway", "--connect"])
        #expect(engine.isRunning && session.phase == .connected)
        await automation.start(arguments: ["Fastway", "--connect"])
        #expect(session.phase == .connected)
        _ = await session.disconnect()?.value
    }

    @Test func launchDoesNotConnectWithoutAProfileOrAfterFailedRecovery() async {
        for scenario in [FixtureScenario.firstUse, .recovery] {
            let engine = FixtureEngine(scenario)
            let session = SessionStore(engine: engine)
            await ConnectionAutomation(session: session).start(arguments: ["Fastway", "--connect"])
            #expect(!engine.isRunning)
            #expect(session.phase == (scenario == .firstUse ? .disconnected : .needsRecovery))
        }
    }

    @Test func turningOffCancelsAPendingAuthorization() async throws {
        let engine = FixtureEngine()
        engine.preferredTransport = .tunnel
        engine.tunnelNeedsAuthorization = true
        engine.authorizationDelay = .milliseconds(60)
        let store = SessionStore(engine: engine)
        let automation = ConnectionAutomation(session: store)
        await #expect(throws: AutomationError.client(.tunnelAuthorizationRequired)) { try await automation.connect() }
        store.authorizeTunnel()
        try await automation.disconnect()
        try await Task.sleep(for: .milliseconds(120))
        #expect(store.authorization == nil && store.phase == .disconnected && !engine.isRunning)
    }
}
