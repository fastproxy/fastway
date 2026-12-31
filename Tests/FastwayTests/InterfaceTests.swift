import AppKit
import Testing
@testable import Fastway
import FastwayCore

struct InterfaceTests {
    @Test @MainActor
    func adaptivePolicyShowsBulkAndExcludedPathsWithoutHidingPins() throws {
        let json = Data("""
        [
          {"name":"Auto","kind":"adaptive","current":"A","bulkCurrent":"B","nodes":[
            {"name":"A","kind":"fastway-mtls","network":"h2","tested":true,"available":true},
            {"name":"B","kind":"fastway-mtls","network":"h3","tested":true,"available":true},
            {"name":"C","kind":"fastway-mtls","network":"tuic","tested":true,"available":true,"excluded":true}
          ]},
          {"name":"Down","kind":"adaptive","current":"REJECT","nodes":[]},
          {"name":"Pinned","kind":"adaptive","current":"C","fixed":"C","nodes":[]},
          {"name":"Legacy","kind":"url-test","nodes":[]}
        ]
        """.utf8)
        let groups = try JSONDecoder().decode([EngineSnapshot.Group].self, from: json)
        #expect(groups.map(\.adaptiveUnavailable) == [false, true, false, false])
        #expect(groups.map(\.selectionLabel) == ["自适应", "暂无可用线路", "手动固定", "自动选择"])
        let nodes = groups[0].nodes
        #expect(nodes.map { groups[0].badge(for: $0) } == ["主线", "大流量", "暂时排除"])
        #expect(groups[2].badge(for: nodes[2]) == "已固定")
        #expect(nodes[2].available)
        #expect(nodes[1].protocolName == "H3 · mTLS")
        #expect(nodes[2].protocolName == "TUIC · mTLS")
        #expect(NodesPage.filtered(nodes, query: "TUIC", order: 0).map(\.name) == ["C"])
    }

    @Test @MainActor
    func udpAvailabilityAndMeasuredDownloadsAreSeparateFromDelay() throws {
        let data = Data("""
        [
          {"nodeId":1,"name":"a","kind":"hysteria2","network":"quic","delay":7,"tested":true,"available":true},
          {"nodeId":2,"name":"b","kind":"vmess","network":"ws","delay":15,"tested":true,"available":true,"udp":true},
          {"nodeId":3,"name":"c","kind":"socks5","tested":false,"available":true,"udp":true}
        ]
        """.utf8)
        let nodes = try JSONDecoder().decode([EngineSnapshot.Node].self, from: data)
        #expect(nodes[0].packetLabel == "network: quic")
        #expect(nodes[1].packetLabel == "ws · UDP 转发")
        #expect(NodesPage.filtered(nodes, query: "UDP 转发", order: 0).map(\.name) == ["b", "c"])
        let measurements: [UInt64: AppModel.Download] = [1: .measured(0.2), 2: .measured(0.4), 3: .failed]
        #expect(NodesPage.filtered(nodes, query: "", order: 3, downloads: measurements).map(\.name) == ["b", "a", "c"])
        #expect(NodesPage.filtered(nodes, query: "", order: 1, downloads: measurements).map(\.name) == ["a", "b", "c"])
        #expect(measurements[2]?.text == "0.40 MB/s")
        let alert = NodesPage.downloadConfirmation("node")
        #expect(alert.informativeText.contains("speed.cloudflare.com"))
        #expect(alert.informativeText.contains("1 MiB"))
        #expect(alert.buttons.map(\.title) == ["测试下载", "取消"])
    }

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

    @Test @MainActor
    func configuredNetworkAndProtocolRemainDistinct() throws {
        let data = Data("""
        [
          {"name":"A","kind":"fastway-mtls","network":"h2","tested":false,"available":true},
          {"name":"B","kind":"fastway-mtls","network":"hysteria2","tested":false,"available":true},
          {"name":"C","kind":"fastway-mtls","tested":false,"available":true},
          {"name":"D","kind":"vless","network":"grpc","tested":false,"available":true},
          {"name":"E","kind":"h2-connect","tested":false,"available":true}
        ]
        """.utf8)
        let nodes = try JSONDecoder().decode([EngineSnapshot.Node].self, from: data)
        #expect(nodes[0].protocolName == "H2 · mTLS")
        #expect(nodes[0].networkLabel == "network: h2")
        #expect(nodes[0].protocolSummary.contains("HTTP/2"))
        #expect(nodes[0].protocolHelp == "type: fastway-mtls\nnetwork: h2")
        #expect(nodes[1].protocolName == "Hysteria 2 · mTLS")
        #expect(nodes[1].networkLabel == "network: hysteria2")
        #expect(nodes[2].networkLabel == nil)
        #expect(nodes[2].protocolSummary == "Fastway mTLS")
        #expect(nodes[0].configuredTransport == "type: fastway-mtls  ·  network: h2")
        #expect(nodes[2].configuredTransport == nil)
        #expect(nodes[3].protocolSummary == "VLESS")
        #expect(nodes[3].configuredTransport == "type: vless  ·  network: grpc")
        #expect(nodes[4].networkLabel == nil)
        #expect(nodes[4].protocolName == "H2 CONNECT")
        for (query, expected) in [("network: h2", ["A"]), ("HTTP/2", ["A"]), ("H2 · mTLS", ["A"]),
                                  ("HY2", ["B"]), ("Hysteria 2", ["B"]), ("mtls", ["A", "B", "C"]), ("gRPC", ["D"])] {
            #expect(NodesPage.filtered(nodes, query: query, order: 0).map(\.name) == expected)
        }
    }

    @Test @MainActor
    func privacyProfilesShowTheirPinnedTransport() throws {
        let data = Data("""
        [
          {"name":"A","kind":"fastway-mtls","network":"fwp-wg","udp":true,"tested":false,"available":true},
          {"name":"B","kind":"fastway-mtls","network":"fwp-h3","udp":true,"tested":false,"available":true},
          {"name":"C","kind":"fastway-mtls","network":"h2","tested":false,"available":true}
        ]
        """.utf8)
        let nodes = try JSONDecoder().decode([EngineSnapshot.Node].self, from: data)
        #expect(nodes.map(\.isPrivacyMode) == [true, true, false])
        #expect(nodes[0].protocolName == "fwp-wg · 高性能隐私 · WireGuard")
        #expect(nodes[1].protocolName == "fwp-h3 · HTTP/3 隐私 · MASQUE")
        #expect(nodes[0].matchesProtocol("WireGuard"))
        #expect(nodes[1].matchesProtocol("masque"))
        #expect(nodes[0].configuredTransport == "type: fastway-mtls  ·  network: fwp-wg")
        #expect(nodes[1].packetLabel == "fwp-h3 · UDP 转发")
    }

    @Test @MainActor
    func recentQualitySeparatesPrimaryStagesFromFinalOutcomes() throws {
        _ = NSApplication.shared
        let row = QualityRow()
        func show(_ extra: [String: Int]) throws {
            let fields = ["successes": 7, "failures": 1, "standbyRecoveries": 5, "preconnectHits": 3,
                          "medianDialMs": 42].merging(extra) { _, new in new }
            let data = try JSONSerialization.data(withJSONObject: fields)
            row.update(try JSONDecoder().decode(EngineSnapshot.Quality.self, from: data))
        }
        try show(["tcpFailures": 1, "tlsFailures": 2, "connectFailures": 3, "backoffWaits": 4])
        #expect(row.summary.stringValue == "成功 7/13 · 42 ms")
        #expect(!row.detail.isHidden)
        #expect(row.detail.stringValue == "主线失败  TCP 1 · TLS 2 · CONNECT 3  ·  退避等待 4 次")
        let help = try #require(row.summary.toolTip)
        #expect(help.contains("最近 16 次"))
        #expect(help.contains("最终失败 1 次"))
        #expect(help.contains("含备用接替成功"))
        #expect(help.contains("认证后"))
        #expect(help.contains("网关连接目标"))
        #expect(help.contains("退避而等待 4 次"))
        #expect(row.summary.accessibilityHelp() == help)
        #expect(row.detail.accessibilityHelp() == help)
        #expect(row.detail.toolTip == help)

        try show(["successes": 4, "failures": 60, "preconnectHits": 0, "standbyRecoveries": 0,
                  "tcpFailures": 20, "tlsFailures": 20, "connectFailures": 20, "backoffWaits": 63])
        row.view.setFrameSize(NSSize(width: 333, height: 34))
        row.view.layoutSubtreeIfNeeded()
        for field in [row.summary, row.detail] {
            #expect(field.frame.width >= field.intrinsicContentSize.width)
            #expect(field.frame.height >= field.intrinsicContentSize.height)
        }

        try show(["tcpFailures": 0, "tlsFailures": 0, "quicFailures": 1, "connectFailures": 2])
        #expect(row.detail.stringValue == "主线失败  QUIC 1 · 目标连接 2")
        #expect(row.detail.toolTip?.contains("会话建立与认证") == true)
        try show(["tcpFailures": 1, "tlsFailures": 2, "quicFailures": 3, "connectFailures": 4])
        #expect(row.detail.stringValue == "主线失败  TCP 1 · TLS 2 · QUIC 3 · 目标连接 4")
        try show(["quicFailures": 0, "connectFailures": 0])
        #expect(row.detail.isHidden)

        try show(["backoffWaits": 2])
        #expect(row.detail.stringValue == "退避等待 2 次")
        try show(["failures": 0, "standbyRecoveries": 0,
                  "tcpFailures": 0, "tlsFailures": 0, "connectFailures": 0, "backoffWaits": 0])
        #expect(row.detail.isHidden)
        #expect(row.summary.toolTip?.contains("TCP 0 · TLS 0 · CONNECT 0") == true)
        #expect(row.summary.toolTip?.contains("退避而等待 0 次") == true)
        try show([:])
        #expect(row.summary.stringValue == "成功 7/13 · 42 ms")
        #expect(row.detail.isHidden)
        #expect(row.summary.toolTip?.contains("退避") == false)
        #expect(row.summary.toolTip?.contains("TCP") == false)
        row.update(nil)
        #expect(row.view.isHidden)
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
