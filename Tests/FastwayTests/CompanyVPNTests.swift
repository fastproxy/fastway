import Foundation
import Darwin
import Testing
@testable import FastwayCore

private func configuration(gateway: String = "https://127.0.0.1:1/team", username: String = "tester",
                           ca: String = "/synthetic/ca.pem", certificate: String = "/synthetic/client.p12",
                           routes: [String] = ["corp.example", "10.42.0.0/16"]) -> CompanyVPNConfiguration {
    CompanyVPNConfiguration(gateway: gateway, username: username, group: "Team", ca: ca,
                            certificate: certificate, routes: routes)
}

struct CompanyVPNTests {
    private func importProfile(in store: ProfileStore) throws {
        let profile = Data("""
        proxies: [{name: mock, type: http, server: 127.0.0.1, port: 1}]
        proxy-groups: [{name: Manual, type: select, proxies: [mock]}]
        rules: ["MATCH,Manual"]
        """.utf8)
        try store.importProfile(data: profile, selectedURL: store.directory.appendingPathComponent("test.yaml"))
    }

    private func update(_ state: String, _ revision: Int, since prior: EngineSnapshot) throws -> EngineSnapshot {
        let data = Data("""
        {"mode":"rule","proxyPort":1,"catalogRevision":\(prior.catalogRevision),"rulesRevision":\(prior.rulesRevision),
         "activeCount":0,"uploadTotal":0,"downloadTotal":0,"companyVPN":"\(state)","companyVPNRevision":\(revision)}
        """.utf8)
        return try EngineSnapshot.decode(data, since: prior)
    }

    @Test @MainActor
    func corruptCompanyConfigurationStopsStartupUntilExplicitRemoval() async throws {
        let store = ProfileStore(directory: FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString))
        defer { try? FileManager.default.removeItem(at: store.directory) }
        let session = EngineSession(store: store, managesSystemProxy: false)
        defer { try? session.stop() }
        try importProfile(in: store)
        try Data("{".utf8).write(to: store.companyVPNURL)
        do {
            _ = try await session.start()
            Issue.record("Corrupt company routes must block startup")
        } catch FastwayError.companyVPN {}
        #expect(!session.isRunning && !session.requiresCleanup)
        try store.saveCompanyVPN(nil)
        let (_, snapshot) = try await session.start()
        #expect(snapshot.companyVPN == nil && snapshot.companyVPNRevision == nil)
    }
    @Test
    func profileEditsPreservePrivateCompanySettingsAndRespectTheSessionLock() throws {
        let store = ProfileStore(directory: FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString))
        defer { try? FileManager.default.removeItem(at: store.directory) }
        #expect(try store.companyVPN() == nil)
        try store.saveCompanyVPN(configuration())
        let attributes = try FileManager.default.attributesOfItem(atPath: store.companyVPNURL.path)
        #expect(attributes[.posixPermissions] as? Int == 0o600)
        let fields = try #require(JSONSerialization.jsonObject(with: Data(contentsOf: store.companyVPNURL)) as? [String: Any])
        #expect(Set(fields.keys) == ["gateway", "username", "group", "ca", "certificate", "routes"])
        try store.updateSubscription(data: Data("rules: [MATCH]".utf8), minutes: 60)
        try store.importProfile(data: Data("rules: []".utf8), selectedURL: store.directory.appendingPathComponent("test.yaml"))
        #expect(try store.companyVPN() == configuration())
        try withExtendedLifetime(store.lock()) {
            #expect(throws: FastwayError.self) { try store.saveCompanyVPN(nil) }
            #expect(throws: FastwayError.self) { try store.saveCompanyVPN(configuration(username: "other")) }
        }
        #expect(try store.companyVPN() == configuration())
        try Data("{".utf8).write(to: store.companyVPNURL)
        #expect(throws: FastwayError.self) { try store.companyVPN() }
        try store.saveCompanyVPN(nil)
        #expect(try store.companyVPN() == nil)
    }

    @Test
    func invalidEndpointsAndAmbiguousRoutesAreRejected() throws {
        for address in ["http://corp.example", "https://", "https://vpn.example:", "https://vpn.example:0",
                        "https://user:pass@vpn.example", "https://vpn.example#link", "https://vpn.example/?query",
                        "https://vpn.example/a b", "https://vpn.example\nuser=x", "https://vpn%2eexample"] {
            #expect(throws: FastwayError.self) { try configuration(gateway: address).validate() }
        }
        for route in ["", "example", "host.CORP", "host..corp", "host.corp.", "*.corp", "-host.corp",
                      "test.123", "test.1-2", "test.测试", "1.2.3.4", "10.0.0.1/8", "10.0.0.0/08",
                      "10.0.0.0/0", "1.02.3.4/32", "::1/128", "1.2.3.4/33", "192.0.2.0\0junk/24"] {
            #expect(throws: FastwayError.self) { try configuration(routes: [route]).validate() }
        }
        let longName = String(repeating: "a", count: 63) + ".example"
        for routes in [[], Array(repeating: "a.b", count: 65), Array(repeating: longName, count: 64)] {
            #expect(throws: FastwayError.self) { try configuration(routes: routes).validate() }
        }
        for invalid in [configuration(username: "bad\rvalue"), configuration(ca: "ca.pem"), configuration(ca: "/file.txt"),
                        configuration(certificate: "/client.pem"), configuration(certificate: "/client\0.p12")] {
            #expect(throws: FastwayError.self) { try invalid.validate() }
        }
        try configuration(ca: "/test/ca.CRT", certificate: "/test/app.PFX",
                          routes: ["team-a.corp", "0.0.0.0/1", "192.0.2.1/32"]).validate()
        #expect(try configuration().encodedRoutes() == #"["corp.example","10.42.0.0/16"]"#)
    }

    @Test @MainActor
    func supervisedCommandsRequireSupportAndIgnoreStaleStatus() throws {
        let pipe = Pipe()
        let control = try CompanyVPNControl(configuration: configuration(), writer: pipe.fileHandleForWriting)
        let base = Data("""
        {"mode":"rule","proxyPort":1,"catalogRevision":1,"rulesRevision":1,"rules":[],
         "groups":[],"providers":[],"unsupportedCount":0,"activeCount":0,"uploadTotal":0,"downloadTotal":0}
        """.utf8)
        let unsupported = try EngineSnapshot.decode(base, since: nil)
        func snapshot(_ state: String, _ revision: Int) throws -> EngineSnapshot {
            try update(state, revision, since: unsupported)
        }
        #expect(throws: FastwayError.self) { try control.requireSupport(unsupported) }
        let initial = try snapshot("disconnected", 0)
        try control.requireSupport(initial)
        for invalid in ["invalid\nline", "invalid\0line", "invalid\rline", String(repeating: "测", count: 171)] {
            #expect(throws: FastwayError.self) { try control.connect(keyPassword: "", password: invalid) }
            #expect(throws: FastwayError.self) { try control.connect(keyPassword: invalid, password: "") }
        }
        #expect(throws: FastwayError.self) { try control.connect(keyPassword: " leading", password: "") }
        try control.connect(keyPassword: "test-key", password: "test-password")
        control.observe(initial)
        #expect(control.status == .connecting)
        #expect(throws: FastwayError.self) { try control.connect(keyPassword: "", password: "") }
        let connected = try snapshot("connected", 1)
        control.observe(connected)
        #expect(control.status == .connected)
        control.observe(try snapshot("connectedNoDNS", 1))
        #expect(control.status == .connectedNoDNS && control.status.active)
        try control.disconnect()
        control.observe(connected)
        #expect(control.status == .stopping)
        control.observe(try snapshot("disconnected", 2))
        #expect(!control.status.active)
        try pipe.fileHandleForWriting.close()
        let wire = pipe.fileHandleForReading.readDataToEndOfFile()
        let commands = try wire.split(separator: 10).map { try JSONDecoder().decode([String: String].self, from: $0) }
        #expect(wire.last == 10)
        try #require(commands.count == 2)
        #expect(commands[0]["command"] == "connect")
        #expect(commands[0]["password"] == "test-password")
        #expect(commands[0]["keyPassword"] == "test-key")
        #expect(commands[0]["routes"] == nil)
        #expect(commands[1] == ["command": "disconnect"])
    }

    @Test @MainActor
    func closedPipeReportsAnErrorWithoutKillingTheApp() throws {
        let pipe = Pipe()
        let control = try CompanyVPNControl(configuration: configuration(), writer: pipe.fileHandleForWriting)
        try pipe.fileHandleForReading.close()
        var writer = pollfd(fd: pipe.fileHandleForWriting.fileDescriptor, events: Int16(POLLHUP | POLLERR), revents: 0)
        let ready = poll(&writer, 1, 1000)
        try #require(ready == 1 && writer.revents & writer.events != 0)
        #expect(throws: FastwayError.self) { try control.connect(keyPassword: "", password: "") }
        #expect(control.status == .disconnected)
    }

}
