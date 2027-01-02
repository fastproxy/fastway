import Domain
import Engine
import Foundation
import Testing

@Suite(.enabled(
    if: ProcessInfo.processInfo.environment["FASTWAY_CORE_EXECUTABLE"] != nil,
    "Set FASTWAY_CORE_EXECUTABLE to exercise the real engine"
))
struct LoopbackTests {
    @Test func savedCompanyRoutesStayBlockedWithoutVPNLogin() async throws {
        let folder = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: folder) }
        let output = Pipe()
        let node = try Self.python("""
        import socket
        with socket.socket() as listener:
            listener.bind(('127.0.0.1', 0))
            listener.listen()
            print(listener.getsockname()[1], flush=True)
            with listener.accept()[0] as peer:
                line = peer.makefile('rb').readline()
                assert line.startswith(b'CONNECT public.test:443 '), line
                peer.sendall(b'HTTP/1.1 200 OK\\r\\n\\r\\n')
        """, output: output)
        defer { if node.isRunning { node.terminate() } }
        let line = await Task.detached { output.fileHandleForReading.availableData }.value
        let port = try #require(UInt16(String(decoding: line, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)))
        let source = folder.appending(path: "local.yaml")
        try """
        proxies: [{name: Local, type: http, server: 127.0.0.1, port: \(port)}]
        proxy-groups: [{name: Manual, type: select, proxies: [Local]}]
        rules: ["MATCH,Manual"]
        """.write(to: source, atomically: true, encoding: .utf8)
        let engine = EngineAdapter(isolatedDirectory: folder.appending(path: "data"))
        try await engine.importProfile(source)
        let settings = engine.dataDirectory.appending(path: "company-vpn.json")
        try Data("{".utf8).write(to: settings)
        await #expect(throws: ClientError.companyVPNConfiguration) { _ = try await engine.connect() }
        #expect(!engine.isRunning && !engine.requiresCleanup)

        let company = CompanyVPNSettings(
            gateway: "https://127.0.0.1:1", username: "", group: "", ca: "/synthetic/ca.pem",
            certificate: "/synthetic/client.p12", routes: ["corp.test", "10.55.0.0/24"]
        )
        try engine.saveCompanyVPN(company)
        let initial = try await engine.connect()
        defer { try? engine.disconnect() }
        #expect(try engine.companyVPNSettings() == company)
        #expect(throws: CompanyVPNIssue.busy) { try engine.saveCompanyVPN(nil) }
        #expect(throws: CompanyVPNIssue.passwords) { try engine.connectCompanyVPN(keyPassword: " ", password: "") }
        _ = try await engine.snapshot()
        #expect(engine.canConnectCompanyVPN && engine.companyVPNStatus == .disconnected)
        let client = try Self.python("""
        import http.client
        for host, expected in [('wiki.corp.test', 403), ('10.55.0.8', 403), ('public.test', 200)]:
            connection = http.client.HTTPConnection('127.0.0.1', \(initial.proxyPort), timeout=5)
            connection.request('CONNECT', host + ':443')
            response = connection.getresponse()
            assert response.status == expected, (host, response.status)
            connection.close()
        """)
        await Task.detached { client.waitUntilExit() }.value
        try #require(client.terminationStatus == 0)
        await Task.detached { node.waitUntilExit() }.value
        #expect(node.terminationStatus == 0)
    }

    @Test func mixedPortEnforcesRulesAndReportsTransferredBytes() async throws {
        let folder = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: folder) }
        let engine = EngineAdapter(isolatedDirectory: folder.appending(path: "data"))
        let source = folder.appending(path: "local.yaml")
        try """
        mode: rule
        proxies:
          - {name: Local, type: socks5, server: 127.0.0.1, port: 9}
        proxy-groups:
          - {name: AUTO, type: select, proxies: [Local]}
        rules:
          - IP-CIDR,127.0.0.1/32,DIRECT,no-resolve
          - MATCH,REJECT
        """.write(to: source, atomically: true, encoding: .utf8)
        try await engine.importProfile(source)
        let initial = try await engine.connect()
        defer { try? engine.disconnect() }

        let client = try Self.python("""
        import http.client, http.server, threading
        class Origin(http.server.BaseHTTPRequestHandler):
            def do_POST(self):
                data = self.rfile.read(int(self.headers['Content-Length']))
                self.send_response(200)
                self.send_header('Content-Length', str(len(data)))
                self.end_headers()
                self.wfile.write(data)

        with http.server.ThreadingHTTPServer(('127.0.0.1', 0), Origin) as server:
            threading.Thread(target=server.serve_forever, daemon=True).start()
            payload = b'x' * 16384
            for host, expected in [('127.0.0.2', 403), ('127.0.0.1', 200)]:
                connection = http.client.HTTPConnection('127.0.0.1', \(initial.proxyPort), timeout=5)
                connection.request('POST', f'http://{host}:{server.server_port}/echo', payload)
                response = connection.getresponse()
                assert response.status == expected, (host, response.status)
                assert response.read() == (payload if expected == 200 else b'')
                connection.close()
        """)
        await Task.detached { client.waitUntilExit() }.value
        try #require(client.terminationStatus == 0)
        let updated = try await engine.snapshot()
        #expect(updated.counters.uploaded >= initial.counters.uploaded + 16_384)
        #expect(updated.counters.downloaded >= initial.counters.downloaded + 16_384)
        #expect(updated.rules == initial.rules)
    }

    @Test func offlineRefreshFetchesTheSubscriptionAndPersistsTheCatalog() async throws {
        let folder = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: folder) }
        let output = Pipe()
        let server = try Self.python("""
        import http.server
        class Subscription(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                self.send_response(200)
                self.send_header('subscription-userinfo', 'upload=10; download=20; total=1024')
                self.end_headers()
                self.wfile.write(b'proxies: [{name: Local, type: http, server: 127.0.0.1, port: 9}]')

        with http.server.HTTPServer(('127.0.0.1', 0), Subscription) as server:
            print(server.server_port, flush=True)
            server.serve_forever()
        """, output: output)
        defer { if server.isRunning { server.terminate() } }
        let line = await Task.detached { output.fileHandleForReading.availableData }.value
        let port = try #require(UInt16(String(decoding: line, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)))
        let address = "http://127.0.0.1:\(port)/subscription"
        let engine = EngineAdapter(isolatedDirectory: folder)
        try await engine.changeSubscription(.add(address: address, minutes: 15))
        let settings = try await engine.subscriptions()
        let provider = try #require(settings.first)
        #expect(provider.address == address)
        #expect(provider.refreshMinutes == 15)

        let refreshed = try await engine.refreshSavedCatalog(provider: provider.name)
        #expect(refreshed.defaultGroup?.nodes.map(\.name) == ["Local"])
        #expect(refreshed.providers.first?.usage?.used == 30)
        #expect(refreshed.providers.first?.usage?.total == 1024)
        let reopened = EngineAdapter(isolatedDirectory: folder)
        #expect(try await reopened.savedCatalog().defaultGroup == refreshed.defaultGroup)
        #expect(!engine.isRunning && !engine.requiresCleanup)
    }

    private static func python(_ script: String, output: Pipe? = nil) throws -> Process {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/usr/bin/python3")
        process.arguments = ["-I", "-u", "-c", "import signal\nsignal.alarm(30)\n" + script]
        process.standardOutput = output
        try process.run()
        return process
    }
}
