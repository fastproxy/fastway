import Foundation
import Testing
@testable import FastwayCore

@MainActor
final class TestTunnel: TunnelTransport {
    let network: TunnelNetwork
    var issue: TunnelIssue?
    var afterProbe: (() async throws -> Void)?
    var allowsInstallation: Bool?
    var corePID: Int32?
    var proxyPort: UInt16?
    var released = false
    var stopped = false
    var stopError: TunnelIssue?

    init(servers: [String] = ["127.0.0.1"]) {
        network = TunnelNetwork(interface: "lo0", servers: servers, gateways: ["127.0.0.1"], service: "loopback")
    }

    func start(program: URL, pid: Int32, port: UInt16, allowInstallation: Bool) async throws {
        allowsInstallation = allowInstallation
        corePID = pid
        proxyPort = port
    }

    func verifyConnectivity(endpoints: [URL]) async throws {
        defer { afterProbe = nil }
        try await afterProbe?()
    }

    func releaseLease() { released = true }

    func stop() async throws {
        releaseLease()
        if let stopError { throw stopError }
        stopped = true
    }
}

@MainActor
struct TunnelTransportTests {
    private func withSession(_ tunnels: [TestTunnel], company: CompanyVPNConfiguration? = nil,
                             _ test: (EngineSession, EngineClient) async throws -> Void) async throws {
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: folder) }
        let profile = folder.appendingPathComponent("fixture.yaml")
        try """
        proxies:
          - {name: A, type: http, server: 127.0.0.1, port: 1}
          - {name: B, type: http, server: 127.0.0.1, port: 2}
        proxy-groups:
          - {name: G, type: select, proxies: [A, B]}
        rules:
          - MATCH,G
        """.write(to: profile, atomically: true, encoding: .utf8)
        let store = ProfileStore(directory: folder.appendingPathComponent("store"))
        var candidates = tunnels.makeIterator()
        let session = EngineSession(store: store, managesSystemProxy: false, makeTunnel: {
            let candidate = candidates.next()
            return try #require(candidate)
        })
        defer { try? session.stop() }
        try await session.importProfile(profile)
        if let company { try store.saveCompanyVPN(company) }
        let (client, _) = try await session.start()
        try await test(session, client)
    }

    @Test
    func companyVPNKeepsHealthyTUNThroughRecoveryAndDisconnect() async throws {
        let tunnel = TestTunnel()
        let replacement = TestTunnel()
        let company = CompanyVPNConfiguration(gateway: "https://127.0.0.1:1", username: "", group: "",
                                                ca: "/synthetic/ca.pem", certificate: "/synthetic/client.p12",
                                                routes: ["corp.example"])
        try await withSession([tunnel, replacement], company: company) { session, client in
            let control = try #require(session.companyVPN)
            tunnel.afterProbe = {
                #expect(!session.canConnectCompanyVPN)
                #expect(throws: FastwayError.self) { try session.connectCompanyVPN(keyPassword: "", password: "") }
            }
            try await session.setTunnelEnabled(true)
            tunnel.issue = .dnsMissing
            #expect(!session.canConnectCompanyVPN)
            #expect(throws: FastwayError.self) { try session.connectCompanyVPN(keyPassword: "", password: "") }
            tunnel.issue = nil
            #expect(session.canConnectCompanyVPN)
            let initial = try await client.snapshot()
            #expect(initial.companyVPN == .disconnected)
            #expect(initial.companyVPNRevision == 0)
            try session.connectCompanyVPN(keyPassword: "", password: "")
            control.observe(initial)
            #expect(control.status == .connecting && session.usesTunnel)
            await #expect(throws: FastwayError.self) { try await session.setTunnelEnabled(false) }
            #expect(!tunnel.stopped)

            tunnel.issue = .routeMissing
            replacement.afterProbe = {
                #expect(!session.canConnectCompanyVPN)
                #expect(throws: FastwayError.self) { try session.connectCompanyVPN(keyPassword: "", password: "") }
            }
            try await session.recoverTunnel(after: .zero)
            #expect(tunnel.stopped && replacement.corePID == tunnel.corePID)
            #expect(replacement.allowsInstallation == false)
            let recovered = try await client.snapshot()
            #expect(recovered.catalogRevision == initial.catalogRevision)
            #expect(recovered.proxyPort == initial.proxyPort)
            try session.disconnectCompanyVPN()
            #expect(control.status == .stopping)
            await #expect(throws: FastwayError.self) { try await session.setTunnelEnabled(false) }
            let deadline = ContinuousClock.now + .seconds(5)
            while control.status.active && ContinuousClock.now < deadline {
                control.observe(try await client.snapshot(since: initial))
                try await Task.sleep(for: .milliseconds(25))
            }
            #expect(control.status == .disconnected)
            #expect(session.usesTunnel && session.isRunning && !replacement.stopped)
            #expect(try await client.snapshot().companyVPNRevision == 2)
            try await session.setTunnelEnabled(false)
            #expect(replacement.stopped && !session.usesTunnel)
            #expect(session.canConnectCompanyVPN)
        }
    }

    @Test
    func failedProxyRestoreStillEndsCompanyLogin() async throws {
        let company = CompanyVPNConfiguration(gateway: "https://127.0.0.1:1", username: "", group: "",
                                              ca: "/synthetic/ca.pem", certificate: "/synthetic/client.p12",
                                              routes: ["corp.example"])
        try await withSession([], company: company) { session, client in
            try session.connectCompanyVPN(keyPassword: "", password: "")
            #expect(throws: FastwayError.self) {
                try session.stop { throw FastwayError.networkPermission }
            }
            #expect(session.isRunning && session.requiresCleanup)
            let deadline = ContinuousClock.now + .seconds(3)
            var snapshot = try await client.snapshot()
            while snapshot.companyVPN != .disconnected || snapshot.companyVPNRevision != 2 {
                guard ContinuousClock.now < deadline else {
                    Issue.record("The VPN stop command did not complete while proxy recovery was pending")
                    return
                }
                try await Task.sleep(for: .milliseconds(20))
                snapshot = try await client.snapshot(since: snapshot)
            }
        }
    }

    @Test
    func stopReleasesPendingLeaseAndRejectsLateProbe() async throws {
        let tunnel = TestTunnel()
        try await withSession([tunnel]) { session, _ in
            tunnel.afterProbe = {
                try session.stop()
                #expect(tunnel.released)
                _ = try await session.start()
            }
            await #expect(throws: CancellationError.self) { try await session.setTunnelEnabled(true) }
            let attached = session.usesTunnel
            let running = session.isRunning
            #expect(!attached)
            #expect(running)
        }
    }

    @Test
    func restoreFailureReleasesCaptureButPreservesProxyOwnership() async throws {
        let tunnel = TestTunnel()
        try await withSession([tunnel]) { session, _ in
            try await session.setTunnelEnabled(true)
            #expect(throws: FastwayError.self) {
                try session.stop {
                    #expect(tunnel.released)
                    throw FastwayError.networkPermission
                }
            }
            #expect(!session.usesTunnel)
            #expect(session.isRunning && session.requiresCleanup)
            #expect(session.store.tunnelEvents.last?.event == .cleanupFailed)
            try session.stop()
            #expect(!session.isRunning && !session.requiresCleanup)
        }
    }

    @Test
    func launcherCodesAreFixedAndUnknownExitsHaveNoDetails() {
        let reasons: [TunnelIssue] = [.networkUnavailable, .routeInstall, .routeRead, .routeMissing, .routeConflict,
                                      .registrationClosed, .deviceRead,
                                      .deviceWrite, .packetLoop, .coreExited, .leaseEnded, .workerSignalled, .workerExited]
        #expect((Int32(18)...30).map(TunnelIssue.init(launcherStatus:)) == reasons)
        #expect(TunnelIssue(launcherStatus: 0) == .helperExited)
        #expect(TunnelIssue(launcherStatus: 255) == .helperExited)
    }

    @Test
    func excludesVirtualResolverEvenWhenGlobalDNSIsStale() {
        #expect(!TunnelSession.isPhysicalResolver("198.18.0.1"))
        #expect(!TunnelSession.isPhysicalResolver("::ffff:c612:1"))
        #expect(TunnelSession.isPhysicalResolver("127.0.0.1"))
        #expect(TunnelSession.isPhysicalResolver("::1"))
    }

    @Test
    func reattachesToExistingCoreAndOnlyRebindsOnNetworkChange() async throws {
        let first = TestTunnel()
        let same = TestTunnel()
        let changed = TestTunnel(servers: ["::1"])
        try await withSession([first, same, changed]) { session, client in
            try await session.setTunnelEnabled(true)
            try await client.choose("B", group: "G")
            try await client.setMode(.global)
            let initial = try await client.snapshot()
            first.issue = .routeMissing
            let issue = session.tunnelIssue
            #expect(issue == .routeMissing)
            try await session.recoverTunnel(after: .zero)
            #expect(first.stopped)
            #expect(first.allowsInstallation == true)
            #expect(same.allowsInstallation == false)
            #expect(same.corePID == first.corePID)
            #expect(same.proxyPort == initial.proxyPort)
            let restored = try await client.snapshot()
            #expect(restored.catalogRevision == initial.catalogRevision)
            same.issue = .gatewayChanged
            try await session.recoverTunnel(after: .zero)
            #expect(same.stopped)
            #expect(changed.allowsInstallation == false)
            #expect(changed.corePID == first.corePID)
            #expect(changed.proxyPort == initial.proxyPort)
            let rebound = try await client.snapshot()
            #expect(rebound.catalogRevision == initial.catalogRevision + 1)
            #expect(rebound.mode == .global)
            #expect(rebound.groups.first { $0.name == "G" }?.fixed == "B")
            try await session.setTunnelEnabled(false)
            #expect(changed.stopped)
            let proxy = try await client.snapshot()
            #expect(proxy.proxyPort == initial.proxyPort)
        }
    }

    @Test
    func uncertainEgressRequiresNewPutEvenAfterReturningToOriginalNetwork() async throws {
        let first = TestTunnel()
        let invalid = TestTunnel(servers: [])
        let last = TestTunnel()
        try await withSession([first, invalid, last]) { session, client in
            try await session.setTunnelEnabled(true)
            first.issue = .gatewayChanged
            let initial = try await client.snapshot()
            await #expect(throws: TunnelIssue.controllerFailed) { try await session.recoverTunnel(after: .zero) }
            #expect(invalid.corePID == nil)
            let refused = try await client.snapshot()
            #expect(refused.catalogRevision == initial.catalogRevision)
            try await session.recoverTunnel(after: .zero)
            let retried = try await client.snapshot()
            #expect(retried.catalogRevision == initial.catalogRevision + 1)
            #expect(last.corePID == first.corePID)
        }
    }

    @Test
    func waitsForWithdrawalAndCleansUpFailedProbesBeforeRetry() async throws {
        let first = TestTunnel()
        let failed = TestTunnel()
        let lost = TestTunnel()
        let last = TestTunnel()
        try await withSession([first, failed, lost, last]) { session, client in
            try await session.setTunnelEnabled(true)
            first.issue = .helperExited
            let initial = try await client.snapshot()
            first.stopError = .withdrawalTimeout
            await #expect(throws: TunnelIssue.withdrawalTimeout) { try await session.recoverTunnel(after: .zero) }
            #expect(failed.corePID == nil)
            first.stopError = nil
            failed.afterProbe = { throw FastwayError.tunnelStart("synthetic probe detail") }
            await #expect(throws: TunnelIssue.probeFailed) { try await session.recoverTunnel(after: .zero) }
            #expect(failed.stopped)
            lost.afterProbe = { lost.issue = .deviceRead }
            await #expect(throws: TunnelIssue.deviceRead) { try await session.recoverTunnel(after: .zero) }
            #expect(lost.stopped)
            try await session.recoverTunnel(after: .zero)
            #expect(last.corePID == first.corePID)
            let restored = try await client.snapshot()
            #expect(restored.catalogRevision == initial.catalogRevision)
            try session.stop()
            #expect(last.released)
        }
    }

    @Test
    func lateRecoveryCannotReplaceAnotherSession() async throws {
        let first = TestTunnel()
        let stale = TestTunnel()
        let current = TestTunnel()
        try await withSession([first, stale, current]) { session, _ in
            try await session.setTunnelEnabled(true)
            first.issue = .packetLoop
            stale.afterProbe = {
                try session.stop()
                #expect(stale.released)
                _ = try await session.start()
                try await session.setTunnelEnabled(true)
            }
            await #expect(throws: CancellationError.self) { try await session.recoverTunnel(after: .zero) }
            #expect(current.corePID != nil)
            #expect(!current.released)
            try session.stop()
            #expect(current.released)
        }
    }

    @Test
    func cancellingAProbeReleasesItsLeaseAndKeepsTheOriginalFailure() async throws {
        let first = TestTunnel()
        let cancelled = TestTunnel()
        let next = TestTunnel()
        try await withSession([first, cancelled, next]) { session, _ in
            try await session.setTunnelEnabled(true)
            first.issue = .deviceWrite
            cancelled.afterProbe = { withUnsafeCurrentTask { $0?.cancel() } }
            let attempt = Task { try await session.recoverTunnel(after: .zero) }
            await #expect(throws: CancellationError.self) { try await attempt.value }
            #expect(cancelled.released)
            let issue = session.tunnelIssue
            #expect(issue == .deviceWrite)
            try await session.recoverTunnel(after: .zero)
            #expect(next.corePID == first.corePID)
        }
    }
}
