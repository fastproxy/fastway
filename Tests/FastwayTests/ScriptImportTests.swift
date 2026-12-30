import AppKit
import Testing
@testable import Fastway
@testable import FastwayCore

@Suite(.serialized)
@MainActor
struct ScriptImportTests {
    private let profile = """
    proxies:
      - {name: local, type: http, server: 127.0.0.1, port: 1}
    proxy-groups:
      - {name: test, type: select, proxies: [local]}
    rules:
      - MATCH,DIRECT
    """
    private let javascript = """
    function main(config, profileName) {
      if (profileName !== "本地.yaml") throw Error(profileName)
      config.rules = ["MATCH,test"]
      return config
    }
    """

    private func folder() throws -> URL {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("FastwayScript-\(UUID())")
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true,
                                                attributes: [.posixPermissions: 0o700])
        return root
    }

    @Test func helperUsesDataOnlyAndAcceptsUnicode() async throws {
        let source = """
        const main = (profile, name) => {
          for (const key of ["fetch", "process", "require", "XMLHttpRequest", "ObjC", "WebAssembly", "readFile"]) {
            if (typeof globalThis[key] !== "undefined") throw Error(key)
          }
          console.log(name)
          return { value: profile.key, name }
        }
        """
        let name = "配置 ' 测试 🌈"
        let result = try await ProfileImport.transform(Data(#"{"key":"✓"}"#.utf8), name: name, source: Data(source.utf8))
        #expect(try JSONDecoder().decode([String: String].self, from: result) == ["name": name, "value": "✓"])
    }

    @Test func helperRejectsMalformedCodeWrongTypesAndLeaksNoExceptions() async throws {
        for script in [
            "function main(", "function other(){}", "function main(){ throw Error('synthetic-private') }",
            "function main(){ return [] }", "function main(){ return null }", "async function main(p){ return p }",
            "function main(p){ p.loop = p; return p }",
            "function main(p){ p.long = 'a'.repeat(21 * 1024 * 1024); return p }",
            "function main(){ return {} }\0throw Error('synthetic-private')"
        ] {
            do {
                _ = try await ProfileImport.transform(Data("{}".utf8), name: "test", source: Data(script.utf8))
                Issue.record("Invalid script completed")
            } catch FastwayError.invalidProfile(let message) {
                #expect(!message.contains("synthetic-private"))
            }
        }
    }

    @Test func helperStopsRunawayScriptsAndHonorsCancellation() async throws {
        let loop = Data("function main(){ while(true){} }".utf8)
        let task = Task { try await ProfileImport.transform(Data("{}".utf8), name: "test", source: loop) }
        try await Task.sleep(for: .milliseconds(150))
        task.cancel()
        do {
            _ = try await task.value
            Issue.record("Cancellation returned output")
        } catch is CancellationError {}
        do {
            _ = try await ProfileImport.transform(Data("{}".utf8), name: "test", source: loop)
            Issue.record("Unbounded loop returned output")
        } catch FastwayError.invalidProfile(let detail) {
            #expect(detail.contains("超时"))
        }
    }

    @Test func scriptOptInAndConfirmation() throws {
        _ = NSApplication.shared
        let option = AppController.scriptOption()
        #expect(option.state == .off)
        option.performClick(nil)
        #expect(option.state == .on)
        #expect(AppController.scriptOption().state == .off)
        let preview = try JSONDecoder().decode(ImportPreview.self, from:
            Data(#"{"warnings":["skipped"],"proxies":3,"groups":2,"rules":1}"#.utf8))
        let confirmation = AppController.confirmation(preview, scripted: true)
        #expect(confirmation.informativeText.contains("skipped"))
        #expect(confirmation.informativeText.contains("3 个节点"))
        #expect(confirmation.informativeText.contains("不会再次运行脚本"))
        #expect(confirmation.buttons.map(\.title) == ["导入", "取消"])
    }

    @Test func snapshotRequiresExplicitOptInAndRetainsSourceDirectory() async throws {
        let root = try folder()
        defer { try? FileManager.default.removeItem(at: root) }
        let yaml = root.appendingPathComponent("本地.yaml")
        let script = root.appendingPathComponent("main.js")
        let store = ProfileStore(directory: root.appendingPathComponent("store"))
        let session = EngineSession(store: store, managesSystemProxy: false)
        try Data(profile.utf8).write(to: yaml)
        try Data(javascript.utf8).write(to: script)
        try await session.importProfile(yaml)
        #expect(try Data(contentsOf: store.profileURL) == Data(profile.utf8))
        var confirmed = false
        try await session.importProfile(yaml, script: script) { preview in
            confirmed = true
            #expect(preview.proxies == 1)
            #expect(preview.groups == 1)
            #expect(preview.rules == 1)
            #expect(throws: FastwayError.self) { try store.importProfile(data: Data(), selectedURL: yaml) }
            return true
        }
        #expect(confirmed)
        #expect(store.assetDirectory.path == root.path)
        #expect(store.name == yaml.lastPathComponent)
        let transformed = try String(contentsOf: store.profileURL, encoding: .utf8)
        #expect(transformed.contains("MATCH,test"))
        #expect(!transformed.contains("function main"))
        #expect(try Data(contentsOf: yaml) == Data(profile.utf8))
        try FileManager.default.removeItem(at: script)
        let json = root.appendingPathComponent("fixture.json")
        try Data(transformed.utf8).write(to: json)
        try Data("function main(p) { p.rules = ['MATCH,REJECT']; return p }".utf8).write(to: script)
        try await session.importProfile(json, script: script)
        #expect(try String(contentsOf: store.profileURL, encoding: .utf8).contains("MATCH,REJECT"))
    }

    @Test func guideExampleKeepsOriginalOrderAfterOneLocalVpnException() async throws {
        let root = try folder()
        defer { try? FileManager.default.removeItem(at: root) }
        let examples = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .deletingLastPathComponent().deletingLastPathComponent().appendingPathComponent("examples")
        let file = examples.appendingPathComponent("clash-rules.example.yaml")
        let script = examples.appendingPathComponent("clash-rules.example.js")
        let store = ProfileStore(directory: root.appendingPathComponent("store"))
        let session = EngineSession(store: store, managesSystemProxy: false)
        try await session.importProfile(file, script: script) { preview in
            #expect(preview.rules == 6)
            #expect(preview.warnings.contains { $0.contains("1 条规则指向 DIRECT") })
            return true
        }
        let json = try JSONSerialization.jsonObject(with: Data(contentsOf: store.profileURL))
        let profile = try #require(json as? [String: Any])
        #expect(profile["rules"] as? [String] == [
            "AND,((PROCESS-NAME,ExampleVPN),(DOMAIN-SUFFIX,corp.test)),DIRECT",
            "PROCESS-NAME,ExampleVPN,REJECT", "RULE-SET,internal,REJECT",
            "GEOIP,private,REJECT,no-resolve", "NETWORK,udp,Default", "MATCH,Default",
        ])
    }

    @Test func failedOrDeclinedScriptsNeverChangeProfileOrMetadata() async throws {
        let root = try folder()
        defer { try? FileManager.default.removeItem(at: root) }
        let yaml = root.appendingPathComponent("本地.yaml")
        let script = root.appendingPathComponent("main.js")
        let store = ProfileStore(directory: root.appendingPathComponent("store"))
        let session = EngineSession(store: store, managesSystemProxy: false)
        try Data(profile.utf8).write(to: yaml)
        try store.importProfile(data: Data(profile.utf8), selectedURL: root.appendingPathComponent("previous.yaml"))
        try Data(javascript.utf8).write(to: script)
        do {
            try await session.importProfile(yaml, script: script) { _ in false }
            Issue.record("Declined script committed")
        } catch is CancellationError {}
        for source in [
            "function main(){ throw Error('synthetic-private') }",
            "function main(p){ p.proxies[0].type = 'fastway-mtls'; return p }",
            "function main(p){ p.rules = ['DOMAIN,synthetic-private.invalid']; return p }",
            String(repeating: " ", count: 1_048_577)
        ] {
            try Data(source.utf8).write(to: script)
            do {
                try await session.importProfile(yaml, script: script)
                Issue.record("Invalid script committed")
            } catch FastwayError.invalidProfile(let detail) {
                #expect(!detail.contains("synthetic-private"))
            }
        }
        let remote = try #require(URL(string: "https://example.invalid/main.js"))
        await #expect(throws: FastwayError.self) { try await session.importProfile(yaml, script: remote) }
        #expect(store.name == "previous.yaml")
        #expect(try Data(contentsOf: store.profileURL) == Data(profile.utf8))
        let files = try FileManager.default.contentsOfDirectory(atPath: store.directory.path)
        #expect(!files.contains { $0.hasPrefix("import-") })
    }

    @Test func cancelFromStatusMenuPreservesPreviousProfile() async throws {
        _ = NSApplication.shared
        let root = try folder()
        defer { try? FileManager.default.removeItem(at: root) }
        let yaml = root.appendingPathComponent("本地.yaml")
        let script = root.appendingPathComponent("main.js")
        try Data(profile.utf8).write(to: yaml)
        try Data("function main(){ while(true){} }".utf8).write(to: script)
        let store = ProfileStore(directory: root.appendingPathComponent("store"))
        try store.importProfile(data: Data(profile.utf8), selectedURL: root.appendingPathComponent("previous.yaml"))
        let model = AppModel(session: EngineSession(store: store, managesSystemProxy: false))
        let controller = AppController(model: model)
        model.importProfile(yaml, script: script)
        let menu = NSMenu()
        controller.populateStatusMenu(menu)
        let cancel = try #require(menu.item(withTitle: "取消导入"))
        menu.performActionForItem(at: menu.index(of: cancel))
        let deadline = ContinuousClock.now + .seconds(4)
        while model.profileBusy && ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(20))
        }
        #expect(model.canChangeProfile)
        #expect(model.message == nil)
        #expect(store.name == "previous.yaml")
        #expect(try Data(contentsOf: store.profileURL) == Data(profile.utf8))
    }

    @Test func fileProvidersUseTheSelectedDirectoryAndCannotBeReplaced() async throws {
        let root = try folder()
        defer { try? FileManager.default.removeItem(at: root) }
        let yaml = root.appendingPathComponent("本地.yaml")
        let script = root.appendingPathComponent("main.js")
        let store = ProfileStore(directory: root.appendingPathComponent("store"))
        let session = EngineSession(store: store, managesSystemProxy: false)
        let contents = """
        proxy-providers:
          fromfile: {type: file, path: proxies.yaml}
        proxy-groups:
          - {name: test, type: select, use: [fromfile]}
        rules:
          - MATCH,DIRECT
        """
        try Data(contents.utf8).write(to: yaml)
        try Data(javascript.utf8).write(to: script)
        await #expect(throws: FastwayError.self) { try await session.importProfile(yaml) }
        let proxies = "proxies: [{name: local, type: http, server: 127.0.0.1, port: 1}]"
        for name in ["proxies.yaml", "alternate.yaml"] {
            try Data(proxies.utf8).write(to: root.appendingPathComponent(name))
        }
        try await session.importProfile(yaml) { preview in
            #expect(!preview.warnings.isEmpty)
            return true
        }
        try await session.importProfile(yaml, script: script)
        let saved = try Data(contentsOf: store.profileURL)
        for change in [
            "p['proxy-providers'].fromfile.path = 'alternate.yaml'",
            "p['proxy-providers'].fromfile = {type:'http',url:'https://example.invalid/feed'}",
            "p['proxy-groups'][0].url = 'https://example.invalid/probe'"
        ] {
            try Data("function main(p) { \(change); return p }".utf8).write(to: script)
            await #expect(throws: FastwayError.self) { try await session.importProfile(yaml, script: script) }
            #expect(try Data(contentsOf: store.profileURL) == saved)
        }
    }

    @Test func relativeRuleSetSurvivesPlainAndScriptedImports() async throws {
        let root = try folder()
        defer { try? FileManager.default.removeItem(at: root) }
        let yaml = root.appendingPathComponent("本地.yaml")
        let script = root.appendingPathComponent("main.js")
        let store = ProfileStore(directory: root.appendingPathComponent("store"))
        let session = EngineSession(store: store, managesSystemProxy: false)
        let contents = profile.replacingOccurrences(of: "rules:", with: """
        rule-providers:
          fromfile: {type: file, behavior: domain, path: rules.yaml}
        rules:
          - RULE-SET,fromfile,test
        """)
        try Data(contents.utf8).write(to: yaml)
        try Data("payload: [synthetic.invalid]".utf8).write(to: root.appendingPathComponent("rules.yaml"))
        try await session.importProfile(yaml)
        try Data("function main(p) { p.rules[1] = 'MATCH,REJECT'; return p }".utf8).write(to: script)
        try await session.importProfile(yaml, script: script)
        #expect(store.assetDirectory.path == root.path)
        let transformed = try String(contentsOf: store.profileURL, encoding: .utf8)
        #expect(transformed.contains("RULE-SET,fromfile,test"))
        #expect(transformed.contains("MATCH,REJECT"))
        try Data("function main(p) { p['rule-providers'].fromfile.path = '../other.yaml'; return p }".utf8).write(to: script)
        await #expect(throws: FastwayError.self) { try await session.importProfile(yaml, script: script) }
        #expect(try Data(contentsOf: store.profileURL) == Data(transformed.utf8))
    }

    @Test func importErrorIdentifiesRuleWithoutItsValues() async throws {
        let root = try folder()
        defer { try? FileManager.default.removeItem(at: root) }
        let yaml = root.appendingPathComponent("synthetic-private.yaml")
        let store = ProfileStore(directory: root.appendingPathComponent("store"))
        let session = EngineSession(store: store, managesSystemProxy: false)
        let broken = profile.replacingOccurrences(of: "MATCH,DIRECT", with: "DOMAIN,synthetic-private.invalid")
        try Data(broken.utf8).write(to: yaml)
        do {
            try await session.importProfile(yaml)
            Issue.record("Invalid rule accepted")
        } catch FastwayError.invalidProfile(let detail) {
            #expect(detail.contains("1"))
            #expect(detail.contains("规则"))
            #expect(!detail.contains("synthetic-private"))
        }
        #expect(store.name == nil)
    }
}
