import Automation
import Domain
import Fixtures
import Session
import Testing

struct ConnectionAutomationTests {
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
