import Domain
@testable import Engine
@testable import FastwayCore
import Foundation
import Session
import SystemConfiguration
import Testing

private final class TestDevice: TunnelTransport {
    let network = TunnelNetwork(interface: "lo0", servers: ["127.0.0.1"], gateways: ["127.0.0.1"], service: "test")
    var issue: TunnelIssue?
    var failure: TunnelIssue?
    var stopped = false
    var pid: Int32?
    var allowsInstallation: Bool?

    func start(program: URL, pid: Int32, port: UInt16, allowInstallation: Bool) async throws {
        self.pid = pid
        allowsInstallation = allowInstallation
    }

    func verifyConnectivity(endpoints: [URL]) async throws {
        if let failure { throw failure }
    }

    func releaseLease() { stopped = true }
    func stop() async throws { releaseLease() }
}

@Suite(.enabled(if: ProcessInfo.processInfo.environment["FASTWAY_CORE_EXECUTABLE"] != nil))
struct TransportIntegrationTests {
    @Test func switchingAndRecoveringKeepTheSameCoreAndRespectTheOriginalTransport() async throws {
        let baseline = try #require(SCDynamicStoreCopyProxies(nil) as NSDictionary?)
        let folder = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: folder) }
        let defaults = try #require(UserDefaults(suiteName: folder.lastPathComponent))
        defer { defaults.removePersistentDomain(forName: folder.lastPathComponent) }
        defaults.set(false, forKey: EngineSession.tunnelPreference)
        let failed = TestDevice(), original = TestDevice(), replacement = TestDevice()
        failed.failure = .probeFailed
        var devices = [failed, original, replacement]
        let core = EngineSession(store: ProfileStore(directory: folder), managesSystemProxy: false, makeTunnel: {
            guard !devices.isEmpty else { throw TunnelIssue.serviceUnavailable }
            return devices.removeFirst()
        })
        let engine = EngineAdapter(session: core, defaults: defaults)
        let source = folder.appending(path: "local.yml")
        try """
        proxies:
          - {name: A, type: http, server: 127.0.0.1, port: 1}
          - {name: B, type: http, server: 127.0.0.1, port: 2}
        proxy-groups:
          - {name: Local, type: select, proxies: [A, B]}
        rules:
          - MATCH,Local
        """.write(to: source, atomically: true, encoding: .utf8)
        try await engine.importProfile(source)
        let store = SessionStore(engine: engine, pollInterval: .milliseconds(25))
        await store.start()
        defer { try? store.prepareForQuit() }
        let start = try #require(store.connect())
        try #require(await start.value == nil)
        let port = try #require(store.proxyPort)
        _ = await store.select(node: "B", in: "Local")?.value
        _ = await store.setMode(.global)?.value
        let refused = try #require(store.setTransport(.tunnel))
        #expect(await refused.value != nil)
        #expect(failed.stopped && engine.isRunning)
        #expect(store.transport == .systemProxy && engine.preferredTransport == .systemProxy)

        let enable = try #require(store.setTransport(.tunnel))
        try #require(await enable.value == nil)
        #expect(original.allowsInstallation == true)
        #expect(store.transport == .tunnel && engine.preferredTransport == .tunnel)
        original.issue = .routeMissing
        let deadline = ContinuousClock.now + .seconds(12)
        while (replacement.pid == nil || store.phase != .connected), ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(25))
        }
        try #require(replacement.pid != nil && replacement.pid == original.pid)
        #expect(original.stopped && replacement.allowsInstallation == false)
        #expect(store.recoveryAttempt == 1)
        let disable = try #require(store.setTransport(.systemProxy))
        try #require(await disable.value == nil)
        let snapshot = try await engine.snapshot()
        #expect(replacement.stopped)
        #expect(store.transport == .systemProxy && engine.preferredTransport == .systemProxy)
        #expect(snapshot.proxyPort == port && snapshot.mode == .global)
        #expect(snapshot.catalog.group(named: "Local")?.pinned == "B")
        let stop = try #require(store.disconnect())
        #expect(await stop.value == nil)
        #expect(!engine.isRunning && !engine.requiresCleanup)
        #expect((SCDynamicStoreCopyProxies(nil) as NSDictionary?)?.isEqual(baseline) == true)
    }
}
