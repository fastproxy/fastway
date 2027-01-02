import Domain
import Fixtures
import Foundation
import Session
import Testing

struct TransportTests {
    private func connected(_ transport: Transport = .tunnel) async throws -> (FixtureEngine, SessionStore) {
        let engine = FixtureEngine()
        engine.preferredTransport = transport
        engine.connectDelay = .milliseconds(1)
        let store = SessionStore(engine: engine, pollInterval: .milliseconds(5))
        await store.start()
        let task = try #require(store.connect())
        try #require(await task.value == nil)
        try #require(store.transport == transport)
        return (engine, store)
    }

    private func eventually(_ condition: () -> Bool) async throws {
        let deadline = ContinuousClock.now + .seconds(3)
        while !condition(), ContinuousClock.now < deadline { try await Task.sleep(for: .milliseconds(2)) }
        try #require(condition())
    }

    @Test(arguments: [true, false])
    func failedProxyRestoreRequiresCleanupEvenWithRunningCore(quitting: Bool) async throws {
        let (engine, store) = try await connected(.systemProxy)
        engine.disconnectFailure = .networkPermissionDenied
        if quitting {
            #expect(throws: ClientError.networkPermissionDenied) { try store.prepareForQuit() }
        } else {
            let task = try #require(store.disconnect())
            #expect(await task.value == .networkPermissionDenied)
        }
        #expect(engine.isRunning && engine.requiresCleanup)
        #expect(store.phase == .needsRecovery)
        #expect(store.notice == .recoveryFailed(.networkPermissionDenied))
        #expect(store.proxyPort == nil)
        #expect(!store.canChangeTransport)
        engine.disconnectFailure = nil
        store.toggleConnection()
        try await eventually { store.phase == .disconnected }
        #expect(!engine.requiresCleanup)
    }

    @Test func cancellingAuthorizationKeepsTheOriginalProxyAndPreference() async throws {
        let (engine, store) = try await connected(.systemProxy)
        defer { try? store.prepareForQuit() }
        let port = store.proxyPort
        engine.transportFailure = .tunnelAuthorizationCancelled
        let task = try #require(store.setTransport(.tunnel))
        #expect(store.phase == .switchingTransport)
        #expect(!store.canChangeTransport)
        #expect(await task.value == .tunnelAuthorizationCancelled)
        #expect(store.phase == .connected)
        #expect(store.transport == .systemProxy)
        #expect(engine.preferredTransport == .systemProxy)
        #expect(store.proxyPort == port)
        #expect(engine.isRunning)
    }

    @Test func failedSwitchCannotKeepALostTunnelOnline() async throws {
        let (engine, store) = try await connected()
        engine.transportFailure = .networkPermissionDenied
        let refused = try #require(store.setTransport(.systemProxy))
        #expect(await refused.value == .networkPermissionDenied)
        #expect(store.phase == .connected && engine.activeTransport == .tunnel)
        let lost = try #require(store.setTransport(.systemProxy))
        engine.health = .tunnelLost
        #expect(await lost.value == .networkPermissionDenied)
        #expect(store.phase == .disconnected && !engine.requiresCleanup)
        #expect(engine.preferredTransport == .tunnel && store.notice == .tunnelLost(.routeMissing))
        #expect(engine.tunnelEvents == [.stopped(.routeMissing)])
    }

    @Test func withdrawalTimeoutStopsTheSessionInsteadOfClaimingSuccess() async throws {
        let (engine, store) = try await connected()
        engine.transportFailure = .tunnelWithdrawalTimeout
        let task = try #require(store.setTransport(.systemProxy))
        #expect(await task.value == .tunnelWithdrawalTimeout)
        #expect(store.phase == .disconnected)
        #expect(engine.preferredTransport == .tunnel)
        #expect(!engine.isRunning && !engine.requiresCleanup)
    }

    @Test func recoveryKeepsTheSessionAndSharesAttemptsAcrossBriefOutages() async throws {
        let (engine, store) = try await connected()
        let port = try #require(store.proxyPort)
        let started = try #require(store.connectedSince)
        let group = try #require(store.catalog.defaultGroup)
        let node = try #require(group.nodes.last)
        _ = await store.select(node: node.name, in: group.name)?.value
        _ = await store.setMode(.global)?.value
        var reported: [SessionNotice] = []
        store.onUnexpectedDisconnect = { reported.append($0) }
        engine.tunnelRecoveryFailures = [.retryable(nil)]
        for attempts in [2, 3] {
            engine.health = .tunnelLost
            try await eventually { engine.tunnelRecoveryAttempts == attempts && store.phase == .connected }
            #expect(store.connectedSince == started)
            #expect(store.proxyPort == port)
            #expect(store.mode == .global)
            #expect(store.catalog.defaultGroup?.pinned == node.name)
            #expect(store.transport == .tunnel)
            #expect(reported.isEmpty)
        }
        engine.health = .tunnelLost
        try await eventually { store.phase == .disconnected }
        #expect(engine.tunnelRecoveryAttempts == 3)
        #expect(reported.count == 1)
        #expect(!engine.requiresCleanup)
    }

    @Test(arguments: [0, 1, 3])
    func disabledRecoveryMissingServiceAndRepeatedFailuresStopSafely(attempts: Int) async throws {
        let (engine, store) = try await connected()
        store.automaticallyRecoverTunnel = attempts > 0
        engine.tunnelRecoveryFailures = attempts == 1 ? [.unavailable(nil)] : [.retryable(.routeMissing), .retryable(.routeMissing), .retryable(.probeFailed)]
        engine.health = .tunnelLost
        try await eventually { store.phase == .disconnected }
        #expect(engine.tunnelRecoveryAttempts == attempts)
        #expect(engine.preferredTransport == .tunnel)
        #expect(!engine.isRunning && !engine.requiresCleanup)
    }

    @Test func recoveryStopsImmediatelyIfTheCoreExitsWhileWaiting() async throws {
        let (engine, store) = try await connected()
        engine.recoveryDelay = .seconds(30)
        engine.health = .tunnelLost
        try await eventually { store.phase == .recoveringTunnel && engine.tunnelRecoveryAttempts == 1 }
        engine.health = .engineExited
        try await eventually { store.phase == .disconnected }
        #expect(!engine.requiresCleanup && store.notice == .engineExited)
        #expect(engine.tunnelRecoveryAttempts == 1)
    }

    @Test(arguments: [true, false])
    func userCanCancelRecoveryOrQuitButCannotSwitchMidRecovery(quitting: Bool) async throws {
        let (engine, store) = try await connected()
        engine.recoveryDelay = .seconds(30)
        engine.health = .tunnelLost
        try await eventually { store.phase == .recoveringTunnel && engine.tunnelRecoveryAttempts == 1 }
        #expect(!store.isBusy && store.canToggleConnection)
        #expect(store.setTransport(.systemProxy) == nil)
        #expect(engine.preferredTransport == .tunnel)
        if quitting {
            try store.prepareForQuit()
        } else {
            store.toggleConnection()
            try await eventually { store.phase == .disconnected }
        }
        #expect(!engine.isRunning && !engine.requiresCleanup)
        #expect(engine.tunnelRecoveryAttempts == 1)
    }

    @Test func firstTunnelConnectionWaitsForAuthorizationThenConnects() async throws {
        let engine = FixtureEngine()
        engine.preferredTransport = .tunnel
        engine.tunnelNeedsAuthorization = true
        let store = SessionStore(engine: engine, pollInterval: .milliseconds(5))
        await store.start()
        defer { try? store.prepareForQuit() }
        var requests = 0
        store.onAuthorizationRequired = { requests += 1 }
        let refused = try #require(store.connect())
        #expect(await refused.value == .tunnelAuthorizationRequired)
        #expect(store.authorization == .explaining && store.phase == .disconnected && store.notice == nil)
        #expect(!engine.isRunning && requests == 1)

        engine.authorizationFailure = .tunnelAuthorizationCancelled
        store.authorizeTunnel()
        #expect(store.authorization == .waiting)
        try await eventually { store.authorization == .failed(.tunnelAuthorizationCancelled) }
        #expect(!engine.isRunning && store.notice == nil)

        engine.authorizationFailure = nil
        store.authorizeTunnel()
        try await eventually { store.phase == .connected }
        #expect(store.authorization == nil && store.transport == .tunnel)
    }

    @Test func authorizingWhileConnectedKeepsTheProxyUntilTheSwitch() async throws {
        let (engine, store) = try await connected(.systemProxy)
        defer { try? store.prepareForQuit() }
        engine.tunnelNeedsAuthorization = true
        engine.authorizationDelay = .milliseconds(80)
        let refused = try #require(store.setTransport(.tunnel))
        #expect(await refused.value == .tunnelAuthorizationRequired)
        store.authorizeTunnel()
        #expect(store.phase == .connected && store.transport == .systemProxy)
        store.cancelAuthorization()
        try await Task.sleep(for: .milliseconds(120))
        #expect(store.authorization == nil && store.transport == .systemProxy && engine.activeTransport == .systemProxy)

        engine.tunnelNeedsAuthorization = true
        _ = store.setTransport(.tunnel)
        store.authorizeTunnel()
        try await eventually { store.transport == .tunnel && store.phase == .connected }
        #expect(engine.preferredTransport == .tunnel)
    }

    @Test func choosingTheSystemProxyInsteadOfAuthorizingConnects() async throws {
        let engine = FixtureEngine()
        engine.preferredTransport = .tunnel
        engine.tunnelNeedsAuthorization = true
        let store = SessionStore(engine: engine, pollInterval: .milliseconds(5))
        await store.start()
        defer { try? store.prepareForQuit() }
        _ = store.connect()
        store.connectWithSystemProxy()
        try await eventually { store.phase == .connected }
        #expect(store.authorization == nil && store.transport == .systemProxy)
    }

    @Test func unresponsiveServiceOffersARepair() async throws {
        let engine = FixtureEngine()
        engine.preferredTransport = .tunnel
        engine.connectFailure = .tunnelFailed(.serviceUnavailable)
        engine.connectDelay = .milliseconds(1)
        let store = SessionStore(engine: engine, pollInterval: .milliseconds(5))
        await store.start()
        defer { try? store.prepareForQuit() }
        let task = try #require(store.connect())
        #expect(await task.value == .tunnelFailed(.serviceUnavailable))
        #expect(store.authorization == .failed(.tunnelFailed(.serviceUnavailable)))
        engine.connectFailure = nil
        store.authorizeTunnel()
        try await eventually { store.phase == .connected }
        #expect(store.transport == .tunnel && store.authorization == nil && store.notice == nil)
    }

    @Test func switchingToAnUnresponsiveServiceOffersARepair() async throws {
        let engine = FixtureEngine()
        engine.connectDelay = .milliseconds(1)
        let store = SessionStore(engine: engine, pollInterval: .milliseconds(5))
        await store.start()
        defer { try? store.prepareForQuit() }
        #expect(await store.connect()?.value == nil)
        engine.transportFailure = .tunnelFailed(.serviceUnavailable)
        let task = try #require(store.setTransport(.tunnel))
        #expect(await task.value == .tunnelFailed(.serviceUnavailable))
        #expect(store.phase == .connected && store.transport == .systemProxy)
        #expect(store.authorization == .failed(.tunnelFailed(.serviceUnavailable)))
        engine.transportFailure = nil
        store.authorizeTunnel()
        try await eventually { store.phase == .connected && store.transport == .tunnel }
        #expect(store.authorization == nil && store.operationNotice == nil)
    }

    @Test func connectingWaitsForACancelledInstallationToReleaseTheProfile() async throws {
        let engine = FixtureEngine()
        engine.preferredTransport = .tunnel
        engine.tunnelNeedsAuthorization = true
        engine.authorizationDelay = .seconds(30)
        engine.authorizationTeardown = .milliseconds(60)
        let store = SessionStore(engine: engine, pollInterval: .milliseconds(5))
        await store.start()
        defer { try? store.prepareForQuit() }
        _ = store.connect()
        store.authorizeTunnel()
        try await eventually { engine.isAuthorizing }
        #expect(!store.canEditProfile && store.canChangeTransport)
        store.setTransport(.systemProxy)
        let task = try #require(store.connect())
        #expect(await task.value == nil)
        #expect(store.phase == .connected && store.transport == .systemProxy)
    }

    @Test(arguments: [EngineHealth.engineExited, .recoveryLost, .tunnelLost])
    func aTunnelSessionThatEndsIsRecordedOnce(health: EngineHealth) async throws {
        let (engine, store) = try await connected()
        engine.tunnelRecoveryFailures = [.unavailable(.serviceUnavailable)]
        engine.health = health
        try await eventually { store.phase == .disconnected }
        let fault: TunnelFault = switch health {
        case .engineExited: .coreExited
        case .recoveryLost: .recoveryHelperExited
        default: .serviceUnavailable
        }
        #expect(engine.tunnelEvents == [.stopped(fault)])
    }

}
