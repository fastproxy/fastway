import Domain
import Engine
import FastwayCore
import Foundation
import Session
import Testing

struct CompanyVPNSettingsTests {
    @Test func localSettingsSurviveProfileChangesAndRejectedEdits() throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let engine = EngineAdapter(isolatedDirectory: root)
        let store = SessionStore(engine: engine)
        #expect(store.companyVPNSettings == nil && !store.companyVPNUnreadable)
        var draft = CompanyVPNDraft(nil)
        draft.gateway = "https://127.0.0.1:1/team"
        draft.ca = "/synthetic/ca.pem"
        draft.certificate = "/synthetic/client.p12"
        draft.username = "tester"
        draft.group = "Team"
        draft.targets = "corp.example， 10.42.0.0/16"
        let saved = draft.settings
        try store.saveCompanyVPN(saved)
        let disk = root.appendingPathComponent("company-vpn.json")
        let attributes = try FileManager.default.attributesOfItem(atPath: disk.path)
        #expect(attributes[.posixPermissions] as? Int == 0o600)
        let fields = try #require(JSONSerialization.jsonObject(with: Data(contentsOf: disk)) as? [String: Any])
        #expect(Set(fields.keys) == ["gateway", "username", "group", "ca", "certificate", "routes"])
        let profile = ProfileStore(directory: root)
        try profile.updateSubscription(data: Data("rules: [MATCH]".utf8), minutes: 60)
        try profile.importProfile(data: Data("rules: []".utf8), selectedURL: root.appendingPathComponent("test.yaml"))
        #expect(try EngineAdapter(isolatedDirectory: root).companyVPNSettings() == saved)

        for (path, value, expected) in [
            (\CompanyVPNDraft.gateway, "http://vpn.example", CompanyVPNIssue.gateway),
            (\.targets, "10.42.0.1/16", .targets),
            (\.targets, "corp.example,", .targets),
            (\.certificate, "/synthetic/client.pem", .certificates),
            (\.username, "name\ninvalid", .invalidCharacters)
        ] {
            draft = CompanyVPNDraft(saved)
            draft[keyPath: path] = value
            #expect(throws: expected) { try store.saveCompanyVPN(draft.settings) }
            #expect(try engine.companyVPNSettings() == saved)
            #expect(store.companyVPNSettings == saved)
        }
        #expect(throws: CompanyVPNIssue.unavailable) { try engine.connectCompanyVPN(keyPassword: "", password: "") }
        try store.saveCompanyVPN(nil)
        #expect(!FileManager.default.fileExists(atPath: disk.path))
        #expect(store.companyVPNSettings == nil && store.companyVPNDraft == CompanyVPNDraft(nil))
    }

    @Test func unreadableSettingsStopConnectionUntilExplicitRemoval() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let profile = ProfileStore(directory: root)
        try profile.importProfile(data: Data("rules: []".utf8), selectedURL: root.appendingPathComponent("test.yaml"))
        let disk = root.appendingPathComponent("company-vpn.json")
        try Data("{".utf8).write(to: disk)
        let engine = EngineAdapter(isolatedDirectory: root)
        let store = SessionStore(engine: engine)
        #expect(store.companyVPNUnreadable)
        await #expect(throws: ClientError.companyVPNConfiguration) { _ = try await engine.connect() }
        #expect(!engine.requiresCleanup && !engine.isRunning)
        #expect(FileManager.default.fileExists(atPath: disk.path))
        try store.saveCompanyVPN(nil)
        #expect(!store.companyVPNUnreadable && store.canEditProfile)
        #expect(try engine.companyVPNSettings() == nil)
    }
}
