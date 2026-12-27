import AppKit
import Testing
@testable import Fastway
import FastwayCore

struct InterfaceTests {
    @Test @MainActor
    func nodeProtocolsUseReadableNamesAndKeepShortAliasesSearchable() throws {
        let json = Data("""
        [
          {"name":"one","kind":"hysteria2","tested":false,"available":true},
          {"name":"two","kind":"ss","tested":false,"available":true},
          {"name":"three","kind":"tuic","protocolVersion":4,"tested":false,"available":true},
          {"name":"four","kind":"tuic","protocolVersion":5,"tested":false,"available":true},
          {"name":"five","kind":"snell","protocolVersion":5,"tested":false,"available":true}
        ]
        """.utf8)
        let nodes = try JSONDecoder().decode([EngineSnapshot.Node].self, from: json)
        #expect(nodes.map(\.protocolName) == ["Hysteria 2", "Shadowsocks", "TUIC v4", "TUIC v5", "Snell v5"])
        for query in ["Hysteria 2", "hy2", "HYSTERIA2"] {
            #expect(NodesPage.filtered(nodes, query: query, order: 0).map(\.name) == ["one"])
        }
        for query in ["Shadowsocks", "SS"] {
            #expect(NodesPage.filtered(nodes, query: query, order: 0).map(\.name) == ["two"])
        }
        #expect(NodesPage.filtered(nodes, query: "tuic v5", order: 0).map(\.name) == ["four"])
    }

    @Test
    func serviceRoutesIncludeOptionalWebsiteAndTransport() throws {
        let json = Data("""
        [
          {"name":"Legacy","kind":"url-test","current":"A","nodes":[]},
          {"name":"Split","kind":"url-test","current":"A","website":"B","multiplexed":true,"nodes":[]},
          {"name":"Shared","kind":"url-test","current":"A","website":"A","multiplexed":false,"nodes":[]},
          {"name":"Pinned","kind":"url-test","current":"B","fixed":"B","nodes":[]}
        ]
        """.utf8)
        let groups = try JSONDecoder().decode([EngineSnapshot.Group].self, from: json)
        #expect(groups.map(\.usesSeparateWebsite) == [false, true, false, false])
        #expect(groups.map(\.multiplexed) == [nil, true, false, nil])
    }

    @Test
    func nestedConditionsKeepTheirCommasAndOriginalText() {
        let raw = "AND,((DOMAIN-SUFFIX,example.net),(DST-PORT,443)),Work, no-resolve"
        let rule = RuleLine(number: 381, raw: raw)
        #expect(rule.kind == "AND")
        #expect(rule.condition == "((DOMAIN-SUFFIX,example.net),(DST-PORT,443))")
        #expect(rule.target == "Work")
        #expect(rule.number == 381)
        #expect(rule.noResolve)
        #expect(rule.raw == raw)
        #expect(rule.matches(query: "example.net", kind: "AND", target: "Work"))
        #expect(!rule.matches(query: "example.net", kind: nil, target: "DIRECT"))
        let fallback = RuleLine(number: 382, raw: "MATCH,DIRECT")
        #expect(fallback.condition.isEmpty && fallback.target == "DIRECT")
    }

    @Test @MainActor
    func sortingAndSearchingPreserveIdentityAndStableTies() throws {
        let data = Data("""
        [
          {"nodeId":4,"name":"🇸🇬 SG 10","kind":"trojan","tested":true,"available":true,"delay":46},
          {"nodeId":2,"name":"🇸🇬 SG 2","kind":"ss","tested":false,"available":true},
          {"nodeId":3,"name":"🇯🇵 东京","kind":"trojan","tested":true,"available":true,"delay":24},
          {"nodeId":1,"name":"Tokyo","kind":"ss","tested":true,"available":true,"delay":46}
        ]
        """.utf8)
        let nodes = try JSONDecoder().decode([EngineSnapshot.Node].self, from: data)
        #expect(NodesPage.filtered(nodes, query: "", order: 0) == nodes)
        #expect(NodesPage.filtered(nodes, query: "", order: 1).map(\.nodeId) == [3, 4, 1, 2])
        #expect(NodesPage.filtered(nodes, query: "TROJAN", order: 1).map(\.nodeId) == [3, 4])
        #expect(NodesPage.filtered(nodes, query: "sg", order: 2).map(\.nodeId) == [2, 4])
        #expect(NodeLabel(nodes[2].name).region == "JP")
        #expect(NodeLabel(nodes[2].name).name == "东京")
        #expect(NodeLabel("新加坡 [B]").title == "新加坡 [B]")
        #expect(nodes[2].name == "🇯🇵 东京")
    }

    @Test @MainActor
    func largeRulesCanBeFilteredAndViewedWithoutReplacingOriginalIndexes() async throws {
        _ = NSApplication.shared
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: directory) }
        let store = ProfileStore(directory: directory)
        let data = try JSONSerialization.data(withJSONObject: [
            "proxies": [["name": "Local", "type": "http", "server": "127.0.0.1", "port": 1]],
            "proxy-groups": [["name": "Group", "type": "select", "proxies": ["Local"]]],
            "rules": (1...20_000).map { "DOMAIN,node-\($0).example,Group" } + ["MATCH,DIRECT"]
        ] as [String: Any])
        try store.importProfile(data: data, selectedURL: directory.appendingPathComponent("test.json"))
        let model = AppModel(session: EngineSession(store: store, managesSystemProxy: false))
        defer { try? model.finishForQuit() }
        let page = RulesPage(model: model)
        func controls(_ view: NSView) -> [NSView] { [view] + view.subviews.flatMap(controls) }
        let views = controls(page.view)
        let table = try #require(views.compactMap { $0 as? DataTable }.first)
        let search = try #require(views.compactMap { $0 as? NSSearchField }.first)
        let raw = try #require(views.compactMap { $0 as? NSTextView }.first { !$0.isFieldEditor })
        let display = try #require(views.compactMap { $0 as? NSSegmentedControl }.first)
        model.toggleConnection()
        let deadline = ContinuousClock.now + .seconds(12)
        while model.connection == .connecting, ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(25))
        }
        try #require(model.connection == .connected)
        page.update()
        while table.numberOfRows == 0, ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(25))
        }
        #expect(table.numberOfRows == 20_001)
        #expect(raw.string.isEmpty)
        search.stringValue = "NODE-18461.EXAMPLE"
        page.controlTextDidChange(Notification(name: NSControl.textDidChangeNotification, object: search))
        #expect(table.numberOfRows == 1)
        let match = try #require(table.view(atColumn: 0, row: 0, makeIfNecessary: true))
        #expect(controls(match).compactMap { $0 as? NSTextField }.contains { $0.stringValue == "18461" })
        display.selectedSegment = 1
        #expect(display.sendAction(display.action, to: display.target))
        #expect(raw.string == "DOMAIN,node-18461.example,Group")
        let target = try #require(views.compactMap { $0 as? NSPopUpButton }.first { $0.itemTitles.contains("DIRECT") })
        target.selectItem(withTitle: "DIRECT")
        #expect(target.sendAction(target.action, to: target.target))
        #expect(raw.string.isEmpty)
        search.stringValue = ""
        page.controlTextDidChange(Notification(name: NSControl.textDidChangeNotification, object: search))
        #expect(raw.string == "MATCH,DIRECT")
        #expect(table.numberOfRows == 1)
    }
}
