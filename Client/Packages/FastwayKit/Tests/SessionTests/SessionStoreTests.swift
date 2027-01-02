import Domain
import FastwayRules
import Fixtures
import Foundation
import Session
import Testing

struct SessionStoreTests {
    private func makeStore(_ engine: FixtureEngine) -> SessionStore {
        engine.connectDelay = .milliseconds(1)
        return SessionStore(engine: engine, pollInterval: .milliseconds(5))
    }

    private func eventually(_ condition: () -> Bool) async throws {
        let deadline = ContinuousClock.now + .seconds(3)
        while !condition(), ContinuousClock.now < deadline { try await Task.sleep(for: .milliseconds(2)) }
        try #require(condition())
    }

    @Test func connectingPublishesTheSnapshotAndDisconnectingClearsIt() async throws {
        let store = makeStore(FixtureEngine())
        await store.start()
        store.connect()
        #expect(store.phase == .connecting)
        #expect(!store.canEditProfile)
        try await eventually { store.traffic.samples.count > 2 }
        #expect(store.phase == .connected)
        #expect(store.proxyPort == 7890)
        #expect(store.rules.count == 17)
        store.disconnect()
        try await eventually { store.phase == .disconnected }
        #expect(store.traffic.samples.isEmpty)
        #expect(store.proxyPort == nil)
        #expect(store.notice == nil)
    }

    @Test func aFailedConnectionStaysDisconnectedAndKeepsTheReason() async throws {
        let store = makeStore(FixtureEngine(.failed))
        await store.start()
        store.connect()
        try await eventually { store.phase == .disconnected }
        #expect(store.notice == .connectionFailed(.proxyUnreachable))
        #expect(store.canToggleConnection)
        #expect(store.catalog.defaultGroup?.nodes.isEmpty == false)
    }

    @Test func offlineRefreshKeepsConnectionFailureAndReportsItsOwnResult() async throws {
        let store = makeStore(FixtureEngine(.failed))
        await store.start()
        _ = await store.connect()?.value
        let action = store.connectionActionTitle
        let title = store.connectionTitle
        #expect(store.notice?.failedProxyCheck == true)
        #expect(title != store.phase.title)
        #expect(action != ConnectionPhase.disconnected.actionTitle(notice: nil))
        let task = try #require(store.refresh(provider: "example"))
        #expect(await task.value == nil)
        #expect(store.operationNotice == .subscriptionRefreshed)
        #expect(store.connectionTitle == title)
        #expect(store.connectionActionTitle == action)
        store.dismissOperationNotice()
        #expect(store.notice == .connectionFailed(.proxyUnreachable))
        #expect(!SessionNotice.connectionFailed(.networkPermissionDenied).failedProxyCheck)
    }

    @Test func offlineRefreshUsesAllSavedProvidersEvenWithAPartialCatalog() async throws {
        let engine = FixtureEngine()
        engine.savedProviders = ["example", "second", "third"]
        let store = makeStore(engine)
        await store.start()
        #expect(store.catalog.providers.map(\.name) == ["example"])
        let task = try #require(store.refreshSavedSubscriptions())
        #expect(store.refreshingProviders == Set(engine.savedProviders))
        #expect(!store.canToggleConnection)
        #expect(!store.canEditProfile)
        #expect(store.refreshSavedSubscriptions() == nil)
        #expect(store.refresh(provider: "third") == nil)
        #expect(await task.value == nil)
        #expect(engine.savedRefreshRequests == engine.savedProviders)
        #expect(store.operationNotice == .subscriptionRefreshed)
        #expect(store.refreshingProviders.isEmpty)
        #expect(store.canEditProfile)
    }

    @Test func offlineRefreshContinuesAfterFailureAndKeepsTheFirstError() async throws {
        let engine = FixtureEngine()
        engine.savedProviders = ["example", "second", "third"]
        engine.savedRefreshFailures = ["example": .subscriptionRefreshFailed, "second": .proxyUnreachable]
        let store = makeStore(engine)
        await store.start()
        let task = try #require(store.refreshSavedSubscriptions())
        #expect(await task.value == .subscriptionRefreshFailed)
        #expect(engine.savedRefreshRequests == engine.savedProviders)
        #expect(store.operationNotice == .refreshFailed(provider: "example", error: .subscriptionRefreshFailed))
        #expect(store.refreshingProviders.isEmpty)
        #expect(store.canRefresh(provider: "example"))
        engine.savedRefreshFailures.removeAll()
        let retry = try #require(store.refresh(provider: "example"))
        #expect(await retry.value == nil)
        #expect(engine.savedRefreshRequests == engine.savedProviders + ["example"])
        #expect(store.operationNotice == .subscriptionRefreshed)
    }

    @Test func onlineRefreshFailureHasProviderAndDoesNotReportConnectionFailure() async throws {
        let store = SessionStore(engine: FixtureEngine(.longNames))
        await store.start()
        _ = await store.connect()?.value
        let task = try #require(store.refresh(provider: "example"))
        #expect(store.refreshingProviders == ["example"])
        #expect(await task.value == .proxyUnreachable)
        #expect(store.phase == .connected)
        #expect(store.notice == nil)
        #expect(store.operationNotice == .refreshFailed(provider: "example", error: .proxyUnreachable))
        #expect(store.operationNotice?.technicalDetail != ClientError.proxyUnreachable.message)
        #expect(store.refreshingProviders.isEmpty)
        _ = await store.disconnect()?.value
        #expect(store.operationNotice == nil)
    }

    @Test func presentationDistinguishesOfflineStatesAndStandby() async {
        let reasons: [SessionNotice?] = [nil, .connectionFailed(.proxyUnreachable), .engineExited]
        #expect(Set(reasons.map { ConnectionPhase.disconnected.actionTitle(notice: $0) }).count == 3)
        #expect(Set(reasons.map { ConnectionPhase.disconnected.statusTitle(notice: $0, standby: nil) }).count == 3)
        let store = makeStore(FixtureEngine(.standby))
        _ = await store.connect()?.value
        #expect(store.connectionTitle.contains("4"))
        #expect(store.connectionActionTitle == ConnectionPhase.connected.actionTitle(notice: nil))
        _ = await store.disconnect()?.value
    }

    @Test func remainingMeterAndAmountShareADirection() {
        let usage = SubscriptionUsage(used: 184, total: 500, expires: nil)
        #expect(usage.remaining == 316)
        #expect(usage.remainingFraction == 0.632)
        #expect(SubscriptionUsage(used: 9, total: 8, expires: nil).remainingFraction == 0)
        #expect(SubscriptionUsage(used: 0, total: 0, expires: nil).remainingFraction == 0)
    }

    @Test(arguments: [
        (EngineHealth.engineExited, SessionNotice.engineExited), (.recoveryLost, .recoveryLost), (.tunnelLost, .tunnelLost(.routeMissing))
    ])
    func losingTheEngineRestoresTheNetworkAndReportsOnce(health: EngineHealth, notice: SessionNotice) async throws {
        let engine = FixtureEngine()
        let store = makeStore(engine)
        var reported: [SessionNotice] = []
        store.onUnexpectedDisconnect = { reported.append($0) }
        store.connect()
        try await eventually { store.phase == .connected }
        engine.health = health
        try await eventually { store.phase == .disconnected }
        #expect(!engine.requiresCleanup)
        #expect(reported == [notice])
        #expect(store.notice == notice)
    }

    @Test func threeMissedResponsesEndTheConnection() async throws {
        let engine = FixtureEngine()
        let store = makeStore(engine)
        store.connect()
        try await eventually { store.phase == .connected }
        engine.snapshotFailure = .requestFailed(500)
        try await eventually { store.phase == .disconnected }
        #expect(store.notice == .engineUnresponsive)
    }

    @Test func aFailedRestoreIsRetriedFromRecovery() async throws {
        let engine = FixtureEngine()
        let store = makeStore(engine)
        store.connect()
        try await eventually { store.phase == .connected }
        engine.disconnectFailure = .networkPermissionDenied
        engine.health = .engineExited
        try await eventually { store.phase == .needsRecovery }
        #expect(!store.canEditProfile)
        #expect(throws: ClientError.networkPermissionDenied) { try store.prepareForQuit() }
        engine.disconnectFailure = nil
        store.toggleConnection()
        try await eventually { store.phase == .disconnected }
        #expect(!engine.requiresCleanup)
    }

    @Test func anOverriddenProxyWarnsWithoutDisconnecting() async throws {
        let engine = FixtureEngine()
        let store = makeStore(engine)
        store.connect()
        try await eventually { store.phase == .connected }
        engine.health = .proxyOverridden
        try await eventually { store.notice == .proxyOverridden }
        #expect(store.phase == .connected)
        engine.health = .healthy
        try await eventually { store.notice == nil }
    }

    @Test func aNetworkChangeClearsPrivateMeasurementsOnce() async throws {
        let engine = FixtureEngine(.privateServer)
        let store = makeStore(engine)
        store.connect()
        try await eventually { store.privateServer != nil }
        #expect(engine.privateRequests.isEmpty)
        engine.identity = ["en1", "service", "198.51.100.1", "198.51.100.10"]
        try await eventually { !engine.privateRequests.isEmpty }
        try await Task.sleep(for: .milliseconds(40))
        #expect(engine.privateRequests == [.resetHistory])
    }

    @Test func cancellingAnImportKeepsTheCurrentConfiguration() async throws {
        let engine = FixtureEngine()
        engine.importDelay = .seconds(30)
        let store = makeStore(engine)
        await store.start()
        var asked = false
        let task = try #require(store.importProfile(URL(filePath: "/tmp/replacement.yaml")) { _ in
            asked = true
            return true
        })
        #expect(store.isImporting && !store.canEditProfile)
        store.cancelImport()
        #expect(await task.value == nil)
        #expect(!asked && !store.isImporting && store.canEditProfile)
        #expect(store.profileName == "example.yaml" && store.operationNotice == nil)
    }

    @Test(arguments: [true, false])
    func launchReadCannotReplaceAnImportedProfileOrItsNotice(failed: Bool) async throws {
        let engine = FixtureEngine()
        var pending: CheckedContinuation<Void, Never>?
        engine.beforeReturningSubscriptions = {
            await withCheckedContinuation { pending = $0 }
            if failed { throw ClientError.subscriptionUnreadable }
        }
        let store = makeStore(engine)
        let starting = Task { await store.start() }
        defer { pending?.resume() }
        try await eventually { pending != nil }
        engine.beforeReturningSubscriptions = nil
        engine.savedProviders = ["replacement"]
        let edit = try #require(store.importProfile(URL(filePath: "/tmp/updated.yaml")) { _ in true })
        #expect(await edit.value == nil)
        pending?.resume()
        pending = nil
        await starting.value
        #expect(store.subscriptions.map(\.name) == ["replacement"])
        #expect(store.operationNotice == .profileImported)
    }

    @Test func switchingTransportAndRemovingNodesInvalidateDownloads() async throws {
        let engine = FixtureEngine()
        let store = makeStore(engine)
        await store.start()
        _ = await store.connect()?.value
        defer { try? store.prepareForQuit() }
        let nodes = try #require(store.catalog.defaultGroup?.nodes.filter(\.canTestDownload))
        let first = try #require(nodes.first?.engineID)
        _ = await store.measureDownload(node: nodes[0], in: "AUTO")?.value
        engine.downloadDelay = .seconds(30)
        let old = try #require(store.measureDownload(node: nodes[1], in: "AUTO"))
        _ = await store.setTransport(.tunnel)?.value
        #expect(old.isCancelled && store.downloads.isEmpty)
        #expect(await old.value == nil)
        engine.downloadDelay = .zero
        _ = await store.measureDownload(node: nodes[0], in: "AUTO")?.value
        _ = await store.measureDownload(node: nodes[1], in: "AUTO")?.value
        #expect(store.downloads.count == 2)
        engine.removedNodeIDs = [first]
        try await eventually { store.downloads[first] == nil }
        #expect(store.downloads.count == 1)
        #expect(store.measureDownload(node: nodes[0], in: "AUTO") == nil)
        engine.downloadDelay = .seconds(30)
        let removing = try #require(store.measureDownload(node: nodes[2], in: "AUTO"))
        engine.removedNodeIDs.insert(try #require(nodes[2].engineID))
        try await eventually { removing.isCancelled }
        #expect(await removing.value == nil)
        #expect(!store.isTestingDownload && store.downloads.count == 1)
    }

    @Test func onlyOneDownloadRunsAndDisconnectingDropsItsResult() async throws {
        let engine = FixtureEngine()
        let store = makeStore(engine)
        await store.start()
        let offline = try #require(store.catalog.defaultGroup?.nodes.first)
        #expect(store.measureDownload(node: offline, in: "AUTO") == nil)
        _ = await store.connect()?.value
        let nodes = try #require(store.catalog.defaultGroup?.nodes.filter(\.canTestDownload))
        let first = try #require(nodes.first?.engineID)
        let running = try #require(store.measureDownload(node: nodes[0], in: "AUTO"))
        #expect(store.downloads[first] == .testing)
        #expect(store.measureDownload(node: nodes[1], in: "AUTO") == nil)
        #expect(await running.value == nil)
        #expect(store.downloads[first] == .measured(bytesPerSecond: engine.downloadRate))
        engine.downloadFailure = .proxyUnreachable
        let failing = try #require(store.measureDownload(node: nodes[1], in: "AUTO"))
        _ = await failing.value
        #expect(nodes[1].engineID.flatMap { store.downloads[$0] } == .failed)
        let abandoned = try #require(store.measureDownload(node: nodes[0], in: "AUTO"))
        _ = await store.disconnect()?.value
        _ = await abandoned.value
        #expect(store.downloads.isEmpty)
    }
}

struct TrafficMeterTests {
    @Test func ratesUseElapsedTimeAndIgnoreCounterResets() {
        let meter = TrafficMeter()
        let start = ContinuousClock.now
        func counters(_ down: UInt64, _ up: UInt64) -> TrafficCounters {
            TrafficCounters(uploaded: up, downloaded: down, activeConnections: 1)
        }
        meter.record(counters(1_000, 0), at: start)
        meter.record(counters(3_000, 300), at: start + .milliseconds(20))
        #expect(meter.samples.isEmpty)
        meter.record(counters(5_000, 600), at: start + .seconds(2))
        #expect(meter.download == 2_000)
        #expect(meter.upload == 300)
        meter.record(counters(10, 0), at: start + .seconds(3))
        #expect(meter.samples.count == 1)
        meter.record(counters(110, 50), at: start + .seconds(4))
        #expect(meter.download == 100)
    }
}

struct RuleIndexTests {
    @Test func parsingKeepsOrderFlagsAndLogicalConditions() {
        let index = RuleIndex([
            "DOMAIN-SUFFIX,example.com,AUTO", "IP-CIDR,10.0.0.0/8,DIRECT,no-resolve",
            "AND,((DOMAIN,a.example),(NETWORK,UDP)),REJECT", "MATCH,AUTO"
        ])
        #expect(index.rules.map(\.target) == ["AUTO", "DIRECT", "REJECT", "AUTO"])
        #expect(index.rules[1].skipsResolution)
        #expect(index.rules[2].condition == "((DOMAIN,a.example),(NETWORK,UDP))")
        #expect(index.rules[3].isFinal)
        #expect((index.proxyCount, index.directCount, index.rejectCount) == (2, 1, 1))
        #expect(index.filtered(query: "EXAMPLE", kind: nil, target: "AUTO").map(\.number) == [1])
    }
}
