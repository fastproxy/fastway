import Domain
@testable import Engine
import FastwayCore
import Foundation
import Session
import Testing

@Suite(.enabled(
    if: ProcessInfo.processInfo.environment["FASTWAY_CORE_EXECUTABLE"] != nil,
    "Set FASTWAY_CORE_EXECUTABLE to verify imports with the real engine"
))
struct ProfileImportTests {
    @Test func warningsAndCancellationDoNotReplaceTheSavedProfile() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }

        let store = ProfileStore(directory: root.appending(path: "data"))
        let engine = EngineAdapter(isolatedDirectory: store.directory)
        let source = root.appending(path: "profile.yml")
        let original = """
        mode: rule
        proxies:
          - {name: Local, type: socks5, server: 127.0.0.1, port: 9}
        proxy-groups:
          - {name: AUTO, type: select, proxies: [Local]}
        rules:
          - MATCH,AUTO
        """
        let candidate = root.appending(path: "replacement.yaml")
        try original.write(to: source, atomically: true, encoding: .utf8)
        try ("allow-lan: true\n" + original).write(to: candidate, atomically: true, encoding: .utf8)

        await #expect(throws: CancellationError.self) { try await engine.importProfile(candidate) }
        #expect(!FileManager.default.fileExists(atPath: store.profileURL.path))
        try await engine.importProfile(source)
        let saved = try Data(contentsOf: store.profileURL)
        let session = SessionStore(engine: engine)
        var preview: ProfileImportPreview?
        let task = session.importProfile(candidate) { result in
            preview = result
            return false
        }
        let pending = try #require(task)
        _ = await pending.value
        let reviewed = try #require(preview)
        #expect(reviewed.replacing == source.lastPathComponent)
        #expect(reviewed.nodes == 1)
        #expect(reviewed.groups == 1)
        #expect(reviewed.rules == 1)
        #expect(reviewed.warnings.contains { $0.contains("allow-lan") })
        #expect(session.canEditProfile)
        #expect(session.operationNotice == nil)
        #expect(session.profileName == source.lastPathComponent)
        #expect(try Data(contentsOf: store.profileURL) == saved)

        try await engine.importProfile(candidate, script: nil) { $0 == reviewed }
        #expect(engine.profileName == candidate.lastPathComponent)
        #expect(try Data(contentsOf: store.profileURL) == Data(contentsOf: candidate))
    }

    @Test func rejectionsNameTheProblemAndAddingNeverReplacesTheOnlySubscription() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }
        let store = ProfileStore(directory: root.appending(path: "data"))
        let engine = EngineAdapter(isolatedDirectory: store.directory)
        let source = root.appending(path: "profile.yaml")
        let proxies = "proxies:\n  - {name: Local, type: socks5, server: 127.0.0.1, port: 9}\n"

        try (proxies + "rules:\n  - MATCH,Missing\n").write(to: source, atomically: true, encoding: .utf8)
        await #expect(throws: ClientError.profileRejected(.invalidRule(1))) { try await engine.importProfile(source) }
        #expect(engine.profileName == nil)

        let provider = """
        proxy-providers:
          example: {type: http, url: "http://127.0.0.1:9/nodes.yaml", interval: 3600}
        proxy-groups:
          - {name: AUTO, type: select, use: [example], proxies: [Local]}
        rules:
          - MATCH,AUTO
        """
        try (proxies + provider).write(to: source, atomically: true, encoding: .utf8)
        try await engine.importProfile(source, script: nil) { _ in true }
        let saved = try Data(contentsOf: store.profileURL)
        #expect(try await engine.subscriptions().first?.addGroup == nil)
        await #expect(throws: ClientError.subscriptionEditFailed) {
            try await engine.changeSubscription(.add(address: "http://127.0.0.1:9/other.yaml", minutes: 60))
        }
        #expect(try Data(contentsOf: store.profileURL) == saved)
    }

    @Test func addingNeverReplacesASubscriptionFromTheSameServer() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }
        let store = ProfileStore(directory: root.appending(path: "data"))
        let engine = EngineAdapter(isolatedDirectory: store.directory)
        let source = root.appending(path: "profile.yaml")
        try """
        proxy-providers:
          plan-a: {type: http, url: "https://a.example/a", interval: 3600}
          plan-b: {type: http, url: "http://127.0.0.1:9/b", interval: 3600}
        proxy-groups:
          - {name: AUTO, type: select, use: [plan-a, plan-b]}
        rules:
          - MATCH,AUTO
        """.write(to: source, atomically: true, encoding: .utf8)
        try await engine.importProfile(source, script: nil) { _ in true }
        try await engine.changeSubscription(.add(address: "https://a.example/c", minutes: 60))
        let addresses = try await engine.subscriptions().map(\.address)
        #expect(addresses.sorted() == ["http://127.0.0.1:9/b", "https://a.example/a", "https://a.example/c"])
    }
}

struct DiagnosticsTests {
    @Test func everyMappedReasonStillExistsInTheEngineSources() throws {
        let repository = URL(filePath: #filePath).pathComponents.dropLast(6).joined(separator: "/")
        let files = ["Core/src/import.rs", "Sources/FastwayCore", "Sources/FastwayScript"].flatMap { path -> [URL] in
            let url = URL(filePath: repository).appending(path: path)
            guard path.hasSuffix(".rs") == false else { return [url] }
            return (try? FileManager.default.contentsOfDirectory(at: url, includingPropertiesForKeys: nil)) ?? []
        }
        let source = files.compactMap { try? String(contentsOf: $0, encoding: .utf8) }.joined()
        #expect(ProfileIssue.known.keys.filter { !source.contains($0) } == [])
        #expect(TunnelFault.known.keys.filter { !source.contains($0) } == [])
    }

    @Test func reasonsKeepTheirPositionAndUnknownTextStaysAvailable() {
        #expect(ProfileIssue(reason: "第 12 条规则无效。请检查规则类型、参数和目标策略。") == .invalidRule(12))
        #expect(ProfileIssue(reason: "第 3 行格式或字段值无效。请检查缩进、引号和字段类型。") == .invalidLine(3))
        #expect(ProfileIssue(reason: "第 4 条规则找不到 RULE-SET 对应的 rule-providers 名称。") == .missingRuleSet(rule: 4))
        #expect(ProfileIssue(reason: "新的原因").technicalDetail == "新的原因")
        #expect(TunnelFault(detail: "虚拟网卡已建立，HTTPS 检查失败（a.test HTTP 500，b.test -1001）。") == .connectivity("a.test HTTP 500, b.test -1001"))
    }
}
