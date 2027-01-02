import Foundation
@testable import FastwayCore
import SystemConfiguration
import Testing

private final class TestBundleAnchor: NSObject {}

@Suite(.serialized)
@MainActor
struct SessionTests {
    @Test
    func restoringAPinAfterAnotherProviderAddsTheSameName() async throws {
        let folder = try makeFolder()
        defer { try? FileManager.default.removeItem(at: folder) }
        let store = ProfileStore(directory: folder.appendingPathComponent("store"))
        let session = EngineSession(store: store, managesSystemProxy: false)
        defer { try? session.stop() }
        let profile = folder.appendingPathComponent("fixture.yaml")
        try """
        proxy-providers:
          original: {type: file, path: first.yaml}
          other: {type: file, path: second.yaml}
        proxy-groups: [{name: AUTO, type: adaptive, use: [original, other]}]
        rules: ['MATCH,AUTO']
        """.write(to: profile, atomically: true, encoding: .utf8)
        func write(_ filename: String, _ name: String, _ port: Int) throws {
            try "proxies: [{name: \(name), type: http, server: 127.0.0.1, port: \(port)}]"
                .write(to: folder.appendingPathComponent(filename), atomically: true, encoding: .utf8)
        }
        try write("first.yaml", "shared", 1)
        try write("second.yaml", "other", 2)
        try await session.importProfile(profile)
        let (client, _) = try await session.start()
        try await client.choose("shared", group: "AUTO")
        let before = try await client.snapshot()
        try await session.remember(try #require(before.defaultGroup))
        try session.stop()
        try write("second.yaml", "shared", 2)
        let (_, snapshot) = try await session.start()
        let after = try #require(snapshot.defaultGroup)
        #expect(after.fixed == "shared [original]")
        #expect(session.remembers(after))
    }

    @Test
    func rememberedSelectionRequiresOptInAndMatchingEndpoint() async throws {
        let folder = try makeFolder()
        defer { try? FileManager.default.removeItem(at: folder) }
        let store = ProfileStore(directory: folder.appendingPathComponent("store"))
        let session = EngineSession(store: store, managesSystemProxy: false)
        defer { try? session.stop() }
        let profile = folder.appendingPathComponent("fixture.yaml")
        try """
        proxy-providers:
          local: {type: file, path: nodes.json}
        proxy-groups:
          - {name: G, type: select, use: [local]}
        rules:
          - MATCH,G
        """.write(to: profile, atomically: true, encoding: .utf8)
        func writeNodes(port: Int) throws {
            try """
            {"proxies":[{"name":"A","type":"http","server":"127.0.0.1","port":1},
                        {"name":"B","type":"http","server":"127.0.0.1","port":\(port)}]}
            """.write(to: folder.appendingPathComponent("nodes.json"), atomically: true, encoding: .utf8)
        }
        try writeNodes(port: 2)
        try await session.importProfile(profile)
        let (client, _) = try await session.start()
        try await client.choose("B", group: "G")
        try session.stop()
        let (second, automatic) = try await session.start()
        #expect(automatic.defaultGroup?.fixed == nil)
        try await second.choose("B", group: "G")
        let selected = try await second.snapshot()
        let group = try #require(selected.defaultGroup)
        try await session.remember(group)
        try session.stop()
        let metadata = store.directory.appendingPathComponent("profile.json")
        let attributes = try FileManager.default.attributesOfItem(atPath: metadata.path)
        #expect(attributes[.posixPermissions] as? Int == 0o600)
        #expect(try !String(contentsOf: metadata, encoding: .utf8).contains("127.0.0.1"))
        let reopened = EngineSession(store: store, managesSystemProxy: false)
        defer { try? reopened.stop() }
        let (_, restored) = try await reopened.start()
        #expect(restored.defaultGroup?.fixed == "B")
        #expect(reopened.remembers(group))
        try reopened.stop()
        try writeNodes(port: 3)
        do {
            _ = try await reopened.start()
            Issue.record("A reused name must not restore a different endpoint")
        } catch FastwayError.savedSelectionUnavailable {}
        #expect(!reopened.isRunning && !reopened.requiresCleanup)
        #expect(reopened.hasRememberedSelections)
        try reopened.forgetSelection()
        let (_, cleared) = try await reopened.start()
        #expect(cleared.defaultGroup?.fixed == nil)
        try reopened.stop()
        try Data("{".utf8).write(to: metadata, options: .atomic)
        do {
            _ = try await reopened.start()
            Issue.record("Malformed selection metadata must stop startup")
        } catch FastwayError.invalidProfile {}
        #expect(!reopened.isRunning && !reopened.requiresCleanup)
        try await reopened.importProfile(profile)
        #expect(!reopened.hasRememberedSelections)
    }

    @Test
    func unreachableProxyDoesNotReplaceSystemSettings() async throws {
        let folder = try makeFolder()
        defer { try? FileManager.default.removeItem(at: folder) }
        let profile = folder.appendingPathComponent("bad.yaml")
        try """
        proxies:
          - {name: unavailable, type: http, server: 127.0.0.1, port: 1}
        proxy-groups:
          - {name: AUTO, type: select, proxies: [unavailable]}
        rules:
          - MATCH,AUTO
        """.write(to: profile, atomically: true, encoding: .utf8)
        let session = EngineSession(store: ProfileStore(directory: folder.appendingPathComponent("store")),
                                    connectivityEndpoints: [URL(string: "http://unreachable.invalid/generate_204")!])
        defer { try? session.stop() }
        try await session.importProfile(profile)
        let baseline = try #require(SCDynamicStoreCopyProxies(nil) as NSDictionary?)
        do {
            _ = try await session.start()
            Issue.record("A failing outbound must not enable the system proxy")
        } catch FastwayError.proxyUnreachable {
            #expect(!session.isRunning)
            #expect(!session.requiresCleanup)
            #expect((SCDynamicStoreCopyProxies(nil) as NSDictionary?)?.isEqual(baseline) == true)
        }
    }

    private func serveHTTP(_ handler: String, arguments: [String] = []) throws -> (Process, UInt16) {
        let origin = Process()
        let output = Pipe()
        origin.executableURL = URL(fileURLWithPath: "/usr/bin/python3")
        origin.arguments = ["-u", "-c", """
        import http.server
        \(handler)
        server = http.server.HTTPServer(('127.0.0.1', 0), Handler)
        print(server.server_port, flush=True)
        server.serve_forever()
        """] + arguments
        origin.standardOutput = output
        origin.standardError = FileHandle.nullDevice
        try origin.run()
        var line = Data()
        while let byte = try output.fileHandleForReading.read(upToCount: 1), byte != Data([10]), !byte.isEmpty {
            line.append(byte)
        }
        let port = try #require(String(data: line, encoding: .utf8).flatMap(UInt16.init))
        return (origin, port)
    }

    @Test
    func refreshesSavedSubscriptionWhileDisconnected() async throws {
        let folder = try makeFolder()
        defer { try? FileManager.default.removeItem(at: folder) }
        let started = folder.appendingPathComponent("started")
        let proceed = folder.appendingPathComponent("proceed")
        let (origin, port) = try serveHTTP("""
        import pathlib, sys, time
        class Handler(http.server.BaseHTTPRequestHandler):
            hits = 0
            def do_GET(self):
                Handler.hits += 1
                if Handler.hits == 1:
                    pathlib.Path(sys.argv[1]).touch()
                    deadline = time.monotonic() + 8
                    while not pathlib.Path(sys.argv[2]).exists() and time.monotonic() < deadline: time.sleep(0.01)
                self.send_response(503 if Handler.hits == 3 else 200)
                quota = 'total=10737418240;' if self.path == '/subscription' else ''
                self.send_header('subscription-userinfo', f'upload=0; download={Handler.hits * 1073741824}; {quota} expire=2051222400')
                self.end_headers()
                if Handler.hits == 2:
                    self.wfile.write(b'[Proxy]\\nnode-2 = http, 127.0.0.1, 1\\n'
                                     b'West = hysteria2, 127.0.0.1, 1, password=test\\n'
                                     b'East = tuic-v5, 127.0.0.1, 1, uuid=00aabbcc-ddee-4477-8800-112233445566, password=test\\n'
                                     b'North = anytls, 127.0.0.1, 1, password=test\\n'
                                     b'Unrecognized = unknown, 127.0.0.1, 1')
                else:
                    self.wfile.write(('proxies: [{name: node-%d, type: http, server: 127.0.0.1, port: 1}]' % Handler.hits).encode())
        """, arguments: [started.path, proceed.path])
        defer { origin.terminate() }
        let store = ProfileStore(directory: folder.appendingPathComponent("store"))
        let session = EngineSession(store: store, managesSystemProxy: false)
        let address = "http://127.0.0.1:\(port)/subscription"
        let profile = folder.appendingPathComponent("fixture.yaml")
        try """
        proxy-providers:
          网络订阅: {type: http, url: "\(address)", interval: 900}
        proxy-groups:
          - {name: AUTO, type: select, use: [网络订阅]}
        rules:
          - MATCH,DIRECT
        """.write(to: profile, atomically: true, encoding: .utf8)
        try await session.importProfile(profile)
        let refresh = Task { try await session.subscriptionCatalog(refreshing: "网络订阅") }
        try await wait { FileManager.default.fileExists(atPath: started.path) }
        #expect(throws: FastwayError.self) { _ = try store.lock() }
        try Data().write(to: proceed)
        let first = try await refresh.value
        #expect(first.providers.first?.usage?.download == 1_073_741_824)
        #expect(first.defaultGroup?.nodes.first?.name == "node-1")
        #expect(!session.isRunning && !session.usesTunnel && !session.requiresCleanup)

        let second = try await session.subscriptionCatalog(refreshing: "网络订阅")
        #expect(second.providers.first?.usage?.download == 2_147_483_648)
        #expect(second.providers.first?.skipped == 1)
        #expect(second.defaultGroup?.nodes.first?.name == "node-2")
        #expect(second.defaultGroup?.nodes.map(\.kind) == ["http", "hysteria2", "tuic", "anytls"])
        await #expect(throws: FastwayError.self) { _ = try await session.subscriptionCatalog(refreshing: "网络订阅") }
        #expect(!session.isRunning && !session.usesTunnel && !session.requiresCleanup)

        let reopened = EngineSession(store: store, managesSystemProxy: false)
        defer { try? reopened.stop() }
        let cached = try await reopened.subscriptionCatalog()
        #expect(cached.providers.first?.usage?.download == 2_147_483_648)
        #expect(cached.defaultGroup?.nodes == second.defaultGroup?.nodes)
        #expect(cached.providers.first?.skipped == 1)
        let (_, snapshot) = try await reopened.start()
        #expect(snapshot.defaultGroup?.nodes.map(\.name) == second.defaultGroup?.nodes.map(\.name))
        try reopened.stop()
        try await reopened.setSubscription(address: address + "-new", minutes: 10)
        let updated = try await reopened.subscriptionCatalog(refreshing: "网络订阅")
        #expect(updated.providers.first?.usage?.used == 4_294_967_296)
        #expect(updated.providers.first?.usage?.total == 0)
    }

    @Test
    func connectivityChecksTheProxyRatherThanTheOrigin() async throws {
        let folder = try makeFolder()
        defer { try? FileManager.default.removeItem(at: folder) }
        let (origin, port) = try serveHTTP("""
        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                self.send_response(204); self.end_headers()
            def log_message(self, *args): pass
        """)
        defer { origin.terminate() }
        let endpoint = try #require(URL(string: "http://127.0.0.1:\(port)/generate_204"))
        let session = EngineSession(store: ProfileStore(directory: folder.appendingPathComponent("store")), managesSystemProxy: false)
        defer { try? session.stop() }
        try await session.importProfile(try makeFixture(in: folder))
        let (_, snapshot) = try await session.start()
        #expect(await ProxyConnectivity.check(port: snapshot.proxyPort, endpoints: [endpoint]))
        // The origin remains healthy. A closed proxy must still fail, without a direct fallback.
        try session.stop()
        #expect(!(await ProxyConnectivity.check(port: snapshot.proxyPort, endpoints: [endpoint])))
    }

    @Test(.enabled(if: ProcessInfo.processInfo.environment["FASTWAY_VERIFY_SYSTEM_PROXY"] == "1"))
    func appliesAndRestoresSystemProxy() async throws {
        let folder = try makeFolder()
        defer {
            if !FileManager.default.fileExists(atPath: folder.appendingPathComponent("store/proxy-recovery.plist").path) {
                try? FileManager.default.removeItem(at: folder)
            }
        }
        let session = EngineSession(store: ProfileStore(directory: folder.appendingPathComponent("store")))
        defer { try? session.stop() }
        let baseline = try #require(SCDynamicStoreCopyProxies(nil) as NSDictionary?)
        try await session.importProfile(try makeFixture(in: folder))
        let (_, snapshot) = try await session.start()
        try await wait {
            let settings = SCDynamicStoreCopyProxies(nil) as? [String: Any]
            return (settings?["HTTPPort"] as? Int) == Int(snapshot.proxyPort)
                && (settings?["HTTPSEnable"] as? Int) == 1
        }
        try session.stop()
        try await wait {
            let current = SCDynamicStoreCopyProxies(nil) as NSDictionary?
            return current?.isEqual(baseline) == true
        }
        #expect(!session.requiresCleanup)
    }

    @Test(arguments: [true, false])
    func recoveryHelperDoesNotTouchAnotherSession(disarm: Bool) async throws {
        let folder = try makeFolder()
        defer { try? FileManager.default.removeItem(at: folder) }
        let owner = UUID().uuidString
        let journal = folder.appendingPathComponent("proxy-recovery.plist")
        let newer = try PropertyListSerialization.data(
            fromPropertyList: ["owner": disarm ? owner : UUID().uuidString, "port": 12345, "services": [:]] as [String: Any],
            format: .binary, options: 0
        )
        try newer.write(to: journal)
        let proxy = SystemProxy(directory: folder)
        let helper = Process()
        let input = Pipe()
        let output = Pipe()
        let products = Bundle(for: TestBundleAnchor.self).bundleURL.deletingLastPathComponent()
        helper.executableURL = products.appendingPathComponent("FastwayRecovery")
        helper.arguments = [folder.path, owner]
        helper.standardInput = input
        helper.standardOutput = output
        helper.standardError = FileHandle.nullDevice
        let baseline = try #require(SCDynamicStoreCopyProxies(nil) as NSDictionary?)
        try helper.run()
        defer { if helper.isRunning { helper.terminate() } }
        try input.fileHandleForWriting.write(contentsOf: proxy.recoveryAuthorization())
        var line = Data()
        while let byte = try output.fileHandleForReading.read(upToCount: 1), byte != Data([10]), !byte.isEmpty {
            line.append(byte)
        }
        #expect(line == Data("ready".utf8))
        if disarm { try input.fileHandleForWriting.write(contentsOf: Data("disarm\n".utf8)) }
        try input.fileHandleForWriting.close()
        try await wait { !helper.isRunning }
        #expect(helper.terminationStatus == 0)
        #expect(try Data(contentsOf: journal) == newer)
        #expect((SCDynamicStoreCopyProxies(nil) as NSDictionary?)?.isEqual(baseline) == true)
    }

    private func makeFolder() throws -> URL {
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent("FastwayTest-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: false,
                                                attributes: [.posixPermissions: 0o700])
        return folder
    }

    private func makeFixture(in folder: URL) throws -> URL {
        let profile = folder.appendingPathComponent("fixture.yaml")
        let fixture = """
        proxies:
          - {name: 可选节点, type: http, server: 127.0.0.1, port: 1}
        proxy-groups:
          - {name: 域名策略 · OpenAI / Codex, type: url-test, proxies: [可选节点]}
        rules:
          - MATCH,DIRECT
        """
        try fixture.write(to: profile, atomically: true, encoding: .utf8)
        return profile
    }

    private func wait(_ condition: () -> Bool) async throws {
        let deadline = ContinuousClock.now + .seconds(10)
        while !condition() && ContinuousClock.now < deadline { try await Task.sleep(for: .milliseconds(50)) }
        try #require(condition())
    }
}
