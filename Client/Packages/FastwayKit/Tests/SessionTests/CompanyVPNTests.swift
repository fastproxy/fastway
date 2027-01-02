import Domain
import Fixtures
import Session
import Testing

struct CompanyVPNTests {
    private func configured(_ transport: Transport = .systemProxy) throws -> (FixtureEngine, SessionStore) {
        let engine = FixtureEngine()
        engine.preferredTransport = transport
        engine.connectDelay = .milliseconds(1)
        let store = SessionStore(engine: engine, pollInterval: .milliseconds(5))
        store.companyVPNDraft.gateway = "https://vpn.example"
        store.companyVPNDraft.ca = "/synthetic/ca.pem"
        store.companyVPNDraft.certificate = "/synthetic/client.p12"
        store.companyVPNDraft.targets = "corp.example， 10.42.0.0/16, 192.0.2.1/32"
        try store.saveCompanyVPN(store.companyVPNDraft.settings)
        #expect(store.companyVPNSettings?.routes == ["corp.example", "10.42.0.0/16", "192.0.2.1/32"])
        return (engine, store)
    }

    private func eventually(_ condition: () -> Bool) async throws {
        let deadline = ContinuousClock.now + .seconds(3)
        while !condition(), ContinuousClock.now < deadline { try await Task.sleep(for: .milliseconds(2)) }
        try #require(condition())
    }

    @Test(arguments: [Transport.systemProxy, .tunnel])
    func loginIsManualAndLocksTransportUntilStopped(_ transport: Transport) async throws {
        let (engine, store) = try configured(transport)
        defer { try? store.prepareForQuit() }
        #expect(throws: CompanyVPNIssue.unavailable) { try store.connectCompanyVPN(keyPassword: "", password: "") }
        let connection = try #require(store.connect())
        #expect(throws: CompanyVPNIssue.busy) { try store.saveCompanyVPN(nil) }
        #expect(await connection.value == nil)
        #expect(engine.companyLoginAttempts == 0)
        #expect(store.canConnectCompanyVPN)
        #expect(throws: CompanyVPNIssue.busy) { try store.saveCompanyVPN(nil) }
        try store.connectCompanyVPN(keyPassword: "", password: "")
        #expect(store.companyVPNStatus == .connecting)
        #expect(!store.canChangeTransport && !store.canConnectCompanyVPN)
        #expect(throws: CompanyVPNIssue.unavailable) { try store.connectCompanyVPN(keyPassword: "", password: "") }
        let other: Transport = transport == .tunnel ? .systemProxy : .tunnel
        for state in [CompanyVPNState.connected, .connectedNoDNS] {
            engine.companyVPNStatus = state
            try await eventually { store.companyVPNStatus == state }
            #expect(store.setTransport(other) == nil)
            #expect(store.transport == transport && engine.preferredTransport == transport)
        }
        try store.disconnectCompanyVPN()
        #expect(store.companyVPNStatus == .stopping)
        #expect(!store.canChangeTransport && !store.canConnectCompanyVPN)
        #expect(store.phase == .connected && engine.isRunning)
        engine.companyVPNStatus = .disconnected
        try await eventually { store.canConnectCompanyVPN && store.canChangeTransport }
        let change = try #require(store.setTransport(other))
        #expect(!store.canConnectCompanyVPN)
        #expect(await change.value == nil)
        #expect(store.transport == other)
        #expect(engine.companyLoginAttempts == 1)
        try store.connectCompanyVPN(keyPassword: "", password: "")
        let stop = try #require(store.disconnect())
        #expect(await stop.value == nil)
        #expect(!store.companyVPNActive && !store.canConnectCompanyVPN)
        #expect(store.companyVPNSettings != nil)
    }

    @Test func lostOwnershipAndFailedLoginNeverRetryOrUnlockAnActiveSession() async throws {
        let (engine, store) = try configured()
        defer { try? store.prepareForQuit() }
        _ = await store.connect()?.value
        engine.health = .proxyOverridden
        #expect(throws: CompanyVPNIssue.unavailable) { try store.connectCompanyVPN(keyPassword: "", password: "") }
        #expect(engine.companyLoginAttempts == 0 && !store.canConnectCompanyVPN)
        engine.health = .healthy
        try await eventually { store.canConnectCompanyVPN }
        engine.companyFailure = .passwords
        #expect(throws: CompanyVPNIssue.passwords) { try store.connectCompanyVPN(keyPassword: "", password: "") }
        #expect(store.canConnectCompanyVPN)
        engine.companyFailure = nil
        for state in [CompanyVPNState.failed, .missing, .invalid, .timeout, .networkChanged] {
            try store.connectCompanyVPN(keyPassword: "", password: "")
            engine.companyVPNStatus = state
            try await eventually { store.companyVPNStatus == state && store.canConnectCompanyVPN }
            #expect(store.canChangeTransport)
        }
        try store.connectCompanyVPN(keyPassword: "", password: "")
        engine.companyFailure = .command
        #expect(throws: CompanyVPNIssue.command) { try store.disconnectCompanyVPN() }
        #expect(!store.canChangeTransport)
        #expect(engine.companyLoginAttempts == 7)
    }

    @Test func tunnelRecoveryRequiresAnotherManualLoginAfterNetworkChange() async throws {
        let (engine, store) = try configured(.tunnel)
        defer { try? store.prepareForQuit() }
        _ = await store.connect()?.value
        try store.connectCompanyVPN(keyPassword: "", password: "")
        engine.companyVPNStatus = .connected
        try await eventually { store.companyVPNStatus == .connected }
        engine.recoveryDelay = .milliseconds(100)
        engine.health = .tunnelLost
        try await eventually { store.phase == .recoveringTunnel }
        #expect(!store.canChangeTransport && !store.canConnectCompanyVPN)
        engine.companyVPNStatus = .networkChanged
        try await eventually { store.phase == .connected && store.companyVPNStatus == .networkChanged }
        #expect(store.canConnectCompanyVPN && store.canChangeTransport)
        #expect(engine.companyLoginAttempts == 1)
    }
}
