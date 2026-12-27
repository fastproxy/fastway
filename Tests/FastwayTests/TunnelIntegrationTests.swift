import Darwin
import Foundation
import SystemConfiguration
import Testing
@testable import FastwayCore

// Opt in from an interactive macOS login. Uses a separate engine and restores
// routes by closing that engine. Existing Fastway sessions keep their ports.
@Test(.enabled(if: ProcessInfo.processInfo.environment["FASTWAY_LIVE_TUN_TEST"] == "1"))
@MainActor
func tunnelCarriesUnproxiedRequestsAndRestoresRoutes() async throws {
    let env = ProcessInfo.processInfo.environment
    let binary = URL(fileURLWithPath: try #require(env["FASTWAY_CORE_EXECUTABLE"]))
    let profile = try ProfileStore.applicationSupport()
    let tmp = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    try FileManager.default.createDirectory(at: tmp, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
    defer { try? FileManager.default.removeItem(at: tmp) }
    try FileManager.default.copyItem(at: profile.directory.appendingPathComponent("subscriptions"), to: tmp.appendingPathComponent("subscriptions"))
    let tunnel = try TunnelSession()
    func captureAndDefaultRoutes() throws -> [String] {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/usr/sbin/netstat")
        process.arguments = ["-rn"]
        let out = Pipe()
        process.standardOutput = out
        try process.run()
        let data = out.fileHandleForReading.readDataToEndOfFile()
        process.waitUntilExit()
        try #require(process.terminationStatus == 0)
        return String(decoding: data, as: UTF8.self).split(separator: "\n").filter {
            guard let prefix = $0.split(whereSeparator: \.isWhitespace).first else { return false }
            return prefix == "default" || prefix.hasSuffix("/1")
        }.map { $0.split(separator: " ").prefix(4).joined(separator: " ") }.sorted()
    }
    let originalRoutes = try captureAndDefaultRoutes()
    let input = Pipe()
    let output = Pipe()
    let core = Process()
    core.executableURL = binary
    core.arguments = ["--config", profile.profileURL.path, "--asset-dir", profile.assetDirectory.path, "--state-dir", tmp.appendingPathComponent("subscriptions").path, "--proxy-port", "0", "--control-port", "0", "--supervised"]
    core.standardInput = input
    core.standardOutput = output
    core.standardError = FileHandle.nullDevice
    core.environment = env.merging(tunnel.environment) { _, new in new }.merging(["FASTWAY_CONTROL_TOKEN": UUID().uuidString]) { _, new in new }
    try core.run()
    defer { if core.isRunning { core.terminate() } }
    let data = output.fileHandleForReading.availableData
    struct Ready: Decodable { let proxyPort: UInt16 }
    let port = try JSONDecoder().decode(Ready.self, from: data).proxyPort
    let endpoint = URL(string: "https://chatgpt.com/backend-api/codex/responses")!
    func check(_ port: UInt16?) async throws {
        let curl = Process()
        curl.executableURL = URL(fileURLWithPath: "/usr/bin/curl")
        var args = ["-q","-sS","--http1.1","--connect-timeout","5","--max-time","8","-o","/dev/null","-w","%{http_code}","-H","Connection: Upgrade","-H","Upgrade: websocket","-H","Sec-WebSocket-Version: 13","-H","Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ=="]
        args += port.map { ["--proxy","http://127.0.0.1:\($0)","--noproxy",""] } ?? ["--noproxy","*"]
        curl.arguments = args + [endpoint.absoluteString]
        let response = Pipe()
        curl.standardOutput = response
        try curl.run()
        curl.waitUntilExit()
        let code = String(decoding: response.fileHandleForReading.readDataToEndOfFile(), as: UTF8.self)
        try #require(curl.terminationStatus == 0 && code == "401", "Expected authenticated endpoint to require credentials, received \(code)")
    }
    try await check(port)
    try await tunnel.start(program: binary.deletingLastPathComponent().appendingPathComponent("fastway-tunnel"), pid: core.processIdentifier, port: port)
    try #require(tunnel.healthy)
    let sessionRoutes = try captureAndDefaultRoutes().filter { !originalRoutes.contains($0) && $0.contains("/1 ") }
    #expect(sessionRoutes.count == 4)
    #expect(Set(sessionRoutes.compactMap { $0.split(separator: " ").last }).count == 1)
    let store = try #require(SCDynamicStoreCreate(nil, "FastwayTest" as CFString, nil, nil))
    let dnsKey = "State:/Network/Service/Fastway-\(core.processIdentifier)/DNS" as CFString
    #expect(SCDynamicStoreCopyValue(store, dnsKey) != nil)
    // The watchdog bounds the live test even if a client request hangs.
    let pid = core.processIdentifier
    let watchdog = Task { try await Task.sleep(for: .seconds(15)); if core.isRunning { kill(pid, SIGKILL) } }
    defer { watchdog.cancel() }
    try await tunnel.verifyConnectivity(endpoints: ProxyConnectivity.endpoints)
    try await check(nil)
    kill(pid, SIGKILL)
    core.waitUntilExit()
    let deadline = ContinuousClock.now + .seconds(5)
    while ContinuousClock.now < deadline {
        if !tunnel.healthy, SCDynamicStoreCopyValue(store, dnsKey) == nil, try captureAndDefaultRoutes() == originalRoutes { break }
        try await Task.sleep(for: .milliseconds(100))
    }
    #expect(try captureAndDefaultRoutes() == originalRoutes)
    #expect(SCDynamicStoreCopyValue(store, dnsKey) == nil)
    #expect(!tunnel.healthy)
}

@Test(.enabled(if: ProcessInfo.processInfo.environment["FASTWAY_LIVE_SWITCH_TEST"] == "1"))
@MainActor
func switchingTransportKeepsTheRunningProxy() async throws {
    let source = try ProfileStore.applicationSupport()
    let tmp = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    try FileManager.default.createDirectory(at: tmp, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
    defer { try? FileManager.default.removeItem(at: tmp) }
    for name in ["subscriptions", "profile.json", "profile.yaml"] {
        try FileManager.default.copyItem(at: source.directory.appendingPathComponent(name), to: tmp.appendingPathComponent(name))
    }
    // Use a separate local listener, leaving the user's system proxy settings alone.
    let session = EngineSession(store: ProfileStore(directory: tmp), managesSystemProxy: false)
    defer { try? session.stop() }
    let (client, original) = try await session.start()
    #expect(!session.usesTunnel)
    try #require(await ProxyConnectivity.check(port: original.proxyPort))
    if ProcessInfo.processInfo.environment["FASTWAY_EXPECT_SWITCH_FAILURE"] == "1" {
        await #expect(throws: (any Error).self) { try await session.setTunnelEnabled(true) }
    } else {
        try await session.setTunnelEnabled(true)
        #expect(session.usesTunnel)
        #expect(!session.tunnelFailed)
        #expect(try await client.snapshot().proxyPort == original.proxyPort)
        try #require(await ProxyConnectivity.check(port: original.proxyPort))
        try await session.setTunnelEnabled(false)
    }
    #expect(!session.usesTunnel)
    let restored = try await client.snapshot()
    #expect(restored.proxyPort == original.proxyPort)
    #expect(restored.mode == original.mode)
    #expect(await ProxyConnectivity.check(port: original.proxyPort))
}

// Run with no other active tunnel. This exercises the same cold-start path as
// the app, including the privileged helper and the real connectivity check.
@Test(.enabled(if: ProcessInfo.processInfo.environment["FASTWAY_VERIFY_TUN_ONLY"] == "1"))
@MainActor
func coldTunnelLeavesSystemProxyUntouched() async throws {
    let source = try ProfileStore.applicationSupport()
    let tmp = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    try FileManager.default.createDirectory(at: tmp, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
    defer { try? FileManager.default.removeItem(at: tmp) }
    for name in ["subscriptions", "profile.json", "profile.yaml"] {
        try FileManager.default.copyItem(at: source.directory.appendingPathComponent(name), to: tmp.appendingPathComponent(name))
    }
    let defaults = UserDefaults.standard
    let key = EngineSession.tunnelPreference
    let previous = defaults.object(forKey: key)
    defaults.set(true, forKey: key)
    defer {
        if let previous { defaults.set(previous, forKey: key) } else { defaults.removeObject(forKey: key) }
    }
    func proxySettings() -> NSDictionary {
        let proxies = SCDynamicStoreCopyProxies(nil) as? [String: Any] ?? [:]
        return proxies.filter { !$0.key.hasPrefix("__") } as NSDictionary
    }
    let baseline = proxySettings()
    let journal = tmp.appendingPathComponent("proxy-recovery.plist")
    let session = EngineSession(store: ProfileStore(directory: tmp))
    defer { try? session.stop() }
    _ = try await session.start()
    #expect(session.usesTunnel)
    #expect(!session.tunnelFailed)
    #expect(proxySettings() == baseline)
    #expect(!FileManager.default.fileExists(atPath: journal.path))
    try session.stop()
    #expect(proxySettings() == baseline)
}

// Can run alongside an existing VPN. Install once, then repeat the same
// preflight used by the app and authenticate to the live service twice.
@Test(.enabled(if: ProcessInfo.processInfo.environment["FASTWAY_VERIFY_TUN_SERVICE"] == "1"))
func installedServiceIsReusable() async throws {
    let core = try #require(ProcessInfo.processInfo.environment["FASTWAY_CORE_EXECUTABLE"])
    let helper = URL(fileURLWithPath: core).deletingLastPathComponent().appendingPathComponent("fastway-tunnel")
    for _ in 0..<2 {
        try await TunnelService.ensureInstalled(program: helper)
        let check = Process()
        check.executableURL = helper
        check.arguments = ["--check-service"]
        try check.run()
        check.waitUntilExit()
        try #require(check.terminationStatus == 0)
    }
}
