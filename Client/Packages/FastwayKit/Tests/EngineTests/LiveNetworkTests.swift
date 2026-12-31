import Domain
@testable import Engine
import FastwayCore
import Foundation
import Session
import SystemConfiguration
import Testing

nonisolated private enum LiveMode: String, Sendable {
    case preflight, systemProxy, tunnel, switching
}

nonisolated private let requestedMode = LiveMode(rawValue: ProcessInfo.processInfo.environment["FASTWAY_ISOLATED_MAC_TEST"] ?? "")

@Suite(.enabled(if: requestedMode != nil, "Requires a dedicated Mac and explicit network-change authorization"))
struct LiveNetworkTests {
    @Test func verifiesNetworkOwnershipAndRestoration() async throws {
        let mode = try #require(requestedMode)
        let binary = try #require(ProcessInfo.processInfo.environment["FASTWAY_CORE_EXECUTABLE"])
        let directory = URL(fileURLWithPath: binary).deletingLastPathComponent()
        for tool in ["fastway-core", "FastwayRecovery", "fastway-tunnel"] {
            try #require(FileManager.default.isExecutableFile(atPath: directory.appending(path: tool).path))
        }
        let baseline = try NetworkState()
        try #require(baseline.isIdle, "Stop other proxies, VPNs and tunnels before this test.")
        guard mode != .preflight else { return }
        let temp = FileManager.default.temporaryDirectory.appending(path: "FastwayNetwork-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: temp, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
        let defaults = try #require(UserDefaults(suiteName: temp.lastPathComponent))
        let profile = ProfileStore(directory: temp)
        let engine = EngineAdapter(session: EngineSession(store: profile), defaults: defaults)
        defer {
            defaults.removePersistentDomain(forName: temp.lastPathComponent)
            if !engine.requiresCleanup && !FileManager.default.fileExists(atPath: temp.appending(path: "proxy-recovery.plist").path) {
                try? FileManager.default.removeItem(at: temp)
            } else {
                Issue.record("Recovery pending. Retained the test directory at \(temp.path).")
            }
        }
        engine.preferredTransport = mode == .systemProxy ? .systemProxy : .tunnel
        engine.automaticallyRecoverTunnel = false
        let file = temp.appending(path: "local.yml")
        try """
        mode: rule
        proxies:
          - {name: Local, type: http, server: 127.0.0.1, port: 1}
        proxy-groups:
          - {name: Test, type: select, proxies: [Local]}
        rules:
          - MATCH,DIRECT
        """.write(to: file, atomically: true, encoding: .utf8)
        try await engine.importProfile(file)
        let store = SessionStore(engine: engine)
        await store.start()
        var failure: (any Error)?
        do {
            if mode != .systemProxy, engine.tunnelNeedsAuthorization { try await engine.authorizeTunnel() }
            let launch = try #require(store.connect())
            if let error = await launch.value { throw error }
            let port = try #require(store.proxyPort)
            try await waitForNetwork { active in
                mode == .systemProxy
                    ? active.ownsProxy(port) && active.sameRoutesAndDNS(as: baseline)
                    : active.ownsTunnel && active.sameProxy(as: baseline)
            }
            try #require(engine.health == .healthy)
            if mode == .switching {
                for transport in [Transport.systemProxy, .tunnel] {
                    let change = try #require(store.setTransport(transport))
                    if let error = await change.value { throw error }
                    try #require(store.transport == transport && engine.health == .healthy)
                    let snapshot = try await engine.snapshot()
                    try #require(snapshot.proxyPort == port && snapshot.mode == .rule)
                    try await waitForNetwork { state in
                        transport == .tunnel ? state.ownsTunnel : state.ownsProxy(port) && state.sameRoutesAndDNS(as: baseline)
                    }
                }
            }
        } catch {
            failure = error
        }
        if let stop = store.disconnect(), let error = await stop.value { failure = error }
        if engine.requiresCleanup { try store.prepareForQuit() }
        try await waitForNetwork { $0.sameProxy(as: baseline) && $0.sameRoutesAndDNS(as: baseline) }
        #expect(!engine.isRunning && !engine.requiresCleanup)
        if let failure { throw failure }
    }

    private func waitForNetwork(_ check: (NetworkState) -> Bool) async throws {
        let deadline = ContinuousClock.now + .seconds(10)
        repeat {
            if check(try NetworkState()) { return }
            try await Task.sleep(for: .milliseconds(200))
        } while ContinuousClock.now < deadline
        Issue.record("Network state did not converge within 10 seconds.")
        throw ClientError.proxyOverridden
    }
}

private struct NetworkState: CustomStringConvertible, CustomDebugStringConvertible {
    nonisolated var description: String { "NetworkState(redacted)" }
    nonisolated var debugDescription: String { description }

    private let proxy: NSDictionary
    private let routes: [String]
    private let tunnelDNS: [String]
    private let dns: NSDictionary

    init() throws {
        guard let store = SCDynamicStoreCreate(nil, "FastwayTransportTest" as CFString, nil, nil),
              let proxy = SCDynamicStoreCopyProxies(store) as NSDictionary?,
              let keys = SCDynamicStoreCopyKeyList(store, "State:/Network/Service/Fastway-.*/DNS" as CFString) as? [String],
              let dns = SCDynamicStoreCopyValue(store, "State:/Network/Global/DNS" as CFString) as? NSDictionary
        else { throw ClientError.noNetworkService }
        self.proxy = proxy
        self.dns = dns
        tunnelDNS = keys.sorted()
        let command = Process()
        let out = Pipe()
        command.executableURL = URL(fileURLWithPath: "/usr/sbin/netstat")
        command.arguments = ["-rn"]
        command.standardOutput = out
        try command.run()
        let bytes = out.fileHandleForReading.readDataToEndOfFile()
        command.waitUntilExit()
        guard command.terminationStatus == 0 else { throw ClientError.noNetworkService }
        routes = String(decoding: bytes, as: UTF8.self).split(separator: "\n").compactMap { line in
            let fields = line.split(whereSeparator: \.isWhitespace)
            guard let prefix = fields.first, prefix == "default" || prefix.hasSuffix("/1") else { return nil }
            if prefix == "default", fields.count >= 4, fields[1].hasPrefix("fe80::%utun"),
               fields[2].contains("I"), fields[3].hasPrefix("utun") { return nil }
            return fields.prefix(4).joined(separator: " ")
        }.sorted()
    }

    var isIdle: Bool {
        let flags = ["HTTPEnable", "HTTPSEnable", "SOCKSEnable", "ProxyAutoConfigEnable", "ProxyAutoDiscoveryEnable"]
        return flags.allSatisfy { proxy[$0] as? Int != 1 } && tunnelDNS.isEmpty &&
            routes.contains { $0.hasPrefix("default ") && !$0.contains("utun") } &&
            !routes.contains { $0.contains("/1 ") || $0.contains("utun") }
    }

    func sameProxy(as other: Self) -> Bool { proxy.isEqual(other.proxy) }
    func sameRoutesAndDNS(as other: Self) -> Bool {
        dns.isEqual(other.dns) && routes == other.routes && tunnelDNS == other.tunnelDNS
    }

    func ownsProxy(_ port: Int) -> Bool {
        ["HTTP", "HTTPS", "SOCKS"].allSatisfy {
            proxy[$0 + "Enable"] as? Int == 1 && proxy[$0 + "Proxy"] as? String == "127.0.0.1" && proxy[$0 + "Port"] as? Int == port
        }
    }

    var ownsTunnel: Bool {
        let capture = routes.filter { $0.contains("/1 ") }
        let interfaces = Set(capture.compactMap { $0.split(separator: " ").last })
        return tunnelDNS.count == 1 && capture.count == 4 && interfaces.count == 1 && interfaces.first?.hasPrefix("utun") == true
    }
}
