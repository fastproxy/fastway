import AppKit
import Testing
@testable import Fastway
@testable import FastwayCore

@MainActor
struct PrivateServerTests {
    private static let sample = """
    {"at":1700000000,"attempts":5,"successes":4,"ttfbMs":240.3,"jitterMs":18.2,
     "downloadMbps":21.57,"uploadMbps":5.30,"reused":3,"failure":"timeout"}
    """

    private func snapshot(mode: String = "default", selected: String = "h2",
                          negotiated: String? = "h2", running: Bool = false,
                          wireGuard: Bool = false, trafficClass: String? = nil) throws -> PrivateTransports {
        let extra = wireGuard ? """
          {"id":"wireguard","label":"WireGuard","udpPort":51111,"multiplexed":true,"attempts":2,"successes":2,
           "reused":1,"history":[\(Self.sample)]},
        """ : ""
        let data = Data("""
        {"mode":"\(mode)","configured":"h2","selected":"\(selected)",
         "negotiated":\(negotiated.map { "\"\($0)\"" } ?? "null"),"running":\(running),
         \(trafficClass.map { "\"trafficClass\":\"\($0)\"," } ?? "")
         "completed":1,"total":3,"rows":[
          {"id":"h2","label":"HTTP/2 CONNECT","multiplexed":true,"attempts":12,"successes":10,
           "reused":9,"history":[\(Self.sample),\(Self.sample)]},
          \(extra)
          {"id":"hysteria2","label":"Hysteria 2","udpPort":9444,"multiplexed":true,"attempts":1,"successes":0,
           "reused":0,"lastFailure":"quic","history":[{"at":1700000001,"attempts":1,"successes":0,"reused":0,"failure":"quic"}]},
          {"id":"http1","label":"HTTP/1.1 CONNECT","multiplexed":false,"attempts":0,"successes":0,"reused":0,"history":[]},
          {"id":"socks4","label":"SOCKS4 (IPv4)","multiplexed":false,"attempts":0,"successes":0,"reused":0,"history":[]}
        ]}
        """.utf8)
        return try JSONDecoder().decode(PrivateTransports.self, from: data)
    }

    @Test
    func policyAndHistoryKeepRealMeasurementsAndMissingObservationsSeparate() throws {
        let view = try snapshot(mode: "manual", selected: "hysteria2", negotiated: nil)
        #expect(view.policy == .init(mode: .manual, transport: "hysteria2"))
        #expect(view.negotiated == nil)
        #expect(view.selectedName == "Hysteria 2")
        #expect(view.selectedRow?.udpPort == 9444)
        #expect(view.rows[0].udpPort == nil)
        #expect(view.rows[0].history.last?.downloadMbps == 21.57)
        #expect(view.rows[1].history.last?.downloadMbps == nil)
        #expect(view.rows[1].lastFailure == "quic")
        #expect(view.rows[2].history.isEmpty)
        let legacy = try snapshot(negotiated: "http1")
        #expect(legacy.selectedName == "HTTP/2 CONNECT")
        #expect(legacy.negotiatedName == "HTTP/1.1 CONNECT")
        #expect(PrivateComparison.percentage(0, of: 0) == "—")
        #expect(PrivateComparison.rows(legacy, order: .download, history: nil).map(\.id) == ["h2", "hysteria2", "http1", "socks4"])
        #expect(try snapshot(mode: "smart", selected: "hysteria2").policy ==
                snapshot(mode: "smart", selected: "h2").policy)
    }

    @Test
    func distinguishesLockedPrivacyProfilesFromSwitchableH2() throws {
        func profile(kind: String = "fastway-mtls", network: String, quality: Bool = true,
                     mode: String = "rule") throws -> EngineSnapshot {
            let qualityField = quality
                ? #""quality":{"successes":0,"failures":0,"standbyRecoveries":0,"preconnectHits":0},"# : ""
            let data = Data("""
            {"mode":"\(mode)","proxyPort":4000,"uploadTotal":0,"downloadTotal":0,"activeCount":0,
             "groups":[{"name":"AUTO","kind":"select","current":"Private","nodes":[
              {"name":"Private","kind":"\(kind)","network":"\(network)","available":true,"tested":false}
             ]}],"providers":[],"unsupportedCount":0,"rules":[],\(qualityField)"catalogRevision":0,"rulesRevision":0}
            """.utf8)
            return try JSONDecoder().decode(EngineSnapshot.self, from: data)
        }
        #expect(try profile(network: "h2").hasPrivateServer)
        #expect(try profile(network: "h2").privacyNode == nil)
        #expect(try !profile(network: "h2", quality: false).hasPrivateServer)
        #expect(try !profile(network: "hysteria2").hasPrivateServer)
        #expect(try !profile(network: "tcp").hasPrivateServer)
        #expect(try !profile(kind: "vless", network: "h2").hasPrivateServer)
        for mode in ["fwp-wg", "fwp-h3"] {
            let fixed = try profile(network: mode)
            #expect(!fixed.hasPrivateServer)
            #expect(fixed.privacyNode?.network == mode)
            #expect(fixed.displayedNode?.network == mode)
            let direct = try profile(network: mode, mode: "direct")
            #expect(direct.displayedNode == nil)
            #expect(direct.privacyNode?.network == mode)
            #expect(try profile(network: mode, quality: false).privacyNode == nil)
        }
    }

    private func wait(_ condition: () -> Bool) async throws {
        let end = ContinuousClock.now + .seconds(3)
        while !condition() && ContinuousClock.now < end { try await Task.sleep(for: .milliseconds(10)) }
        try #require(condition())
    }

    @Test
    func pollingNeverStartsAComparisonOrOverwritesANewerChoice() async throws {
        let before = try snapshot()
        let after = try snapshot(mode: "manual", selected: "hysteria2", negotiated: nil)
        var sent = [PrivateTransports.Request]()
        var delayed: CheckedContinuation<Void, Never>?
        let server = PrivateServerSession { command in
            sent.append(command)
            if sent.count == 2 {
                await withCheckedContinuation { delayed = $0 }
                return before
            }
            return command == .status ? before : after
        }
        server.refresh()
        try await wait { server.snapshot == before }
        server.refresh()
        server.refresh()
        #expect(sent == [.status])
        server.refresh(force: true)
        try await wait { delayed != nil }
        server.send(.select(after.policy))
        server.send(.compare(nil))
        try await wait { server.snapshot == after }
        delayed?.resume()
        try await Task.sleep(for: .milliseconds(10))
        #expect(server.snapshot == after)
        #expect(sent == [.status, .status, .select(after.policy)])
    }

    @Test
    func unavailableControlsStayDisabledAndInvalidSelectionsStayLocal() async throws {
        let current = try snapshot()
        var sent = [PrivateTransports.Request]()
        let server = PrivateServerSession { command in
            sent.append(command)
            if sent.count > 1 { throw FastwayError.controller(404) }
            return current
        }
        server.refresh()
        try await wait { server.snapshot != nil }
        server.send(.select(current.policy))
        server.send(.select(.init(mode: .manual, transport: "missing")))
        server.send(.select(.init(mode: .manual, transport: "wireguard")))
        server.send(.select(.init(mode: .traffic, transport: "h2")))
        server.send(.compare(["h2", "wireguard"]))
        server.send(.compare([]))
        server.send(.compare(["h2", "unknown"]))
        server.send(.compare(["h2", "h2"]))
        server.send(.cancel)
        #expect(server.pending == nil)
        server.refresh(force: true)
        try await wait { server.unavailable }
        #expect(server.snapshot == nil)
        server.refresh(force: true)
        server.send(.compare(nil))
        #expect(server.pending == nil)
        #expect(sent == [.status, .status])
    }

    @Test
    func splitRoutingShowsOnlyNegotiatedTrafficAndHighlightsBothProtocols() throws {
        let split = try snapshot(mode: "traffic", negotiated: nil, wireGuard: true)
        #expect(split.policy.protocol == nil)
        #expect(split.lastTrafficLabel == nil)
        let rows = PrivateComparison.rows(split, order: .download, history: nil)
        #expect(Set(rows.filter(\.selected).map(\.id)) == ["h2", "wireguard"])
        let history = PrivateComparison.rows(split, order: .original, history: split.rows[0])
        #expect(!history.contains { $0.selected })
        for (id, reason, label) in [("h2", "general", "常规访问"), ("h2", "ai", "AI"),
                                    ("wireguard", "video", "视频"), ("wireguard", "download", "下载"),
                                    ("wireguard", "learned", "近期大流量")] {
            let status = try snapshot(mode: "traffic", negotiated: id, wireGuard: true, trafficClass: reason)
            #expect(status.policy == split.policy)
            #expect(status.lastTrafficLabel == label)
        }
        #expect(try snapshot(mode: "traffic", wireGuard: true, trafficClass: "future").lastTrafficLabel == nil)
        #expect(try snapshot(mode: "traffic", negotiated: nil, wireGuard: true, trafficClass: "ai").lastTrafficLabel == nil)
        #expect(try snapshot(mode: "default", wireGuard: true, trafficClass: "ai").lastTrafficLabel == nil)
    }

    @Test
    func wireGuardKeepsTheConfiguredH2AndMeasuresOnlyTheRequestedPair() async throws {
        _ = NSApplication.shared
        let initial = try snapshot(wireGuard: true)
        let manual = try snapshot(mode: "manual", selected: "wireguard", negotiated: nil, wireGuard: true)
        let smart = try snapshot(mode: "smart", selected: "wireguard", negotiated: "wireguard", wireGuard: true)
        let split = try snapshot(mode: "traffic", negotiated: "wireguard", wireGuard: true, trafficClass: "learned")
        #expect(initial.selectedRow?.summary == "HTTP/2 CONNECT · mTLS")
        #expect(manual.selectedRow?.summary == "WireGuard · UDP 51111")
        #expect(smart.policy.protocol == nil)
        #expect(smart.negotiatedName == "WireGuard")
        let nodes = try JSONDecoder().decode([EngineSnapshot.Node].self, from: Data("""
        [{"name":"Private","kind":"fastway-mtls","network":"h2","available":true,"tested":false},
         {"name":"Other","kind":"socks5","available":true,"tested":false}]
        """.utf8))
        for route in [manual.route, split.route] {
            #expect(NodesPage.filtered(nodes, query: "WireGuard", order: 0, transport: route).map(\.name) == ["Private"])
        }
        var sent = [PrivateTransports.Request]()
        let server = PrivateServerSession { command in
            sent.append(command)
            switch command {
            case .status, .select(initial.policy): return initial
            case .select(let policy) where policy == smart.policy: return smart
            case .select(let policy) where policy == split.policy: return split
            default: return manual
            }
        }
        server.refresh()
        try await wait { server.snapshot == initial }
        let page = PrivateServerPage()
        let root = page.view
        root.setFrameSize(NSSize(width: 735, height: 620))
        func controls(_ view: NSView) -> [NSView] { [view] + view.subviews.flatMap(controls) }
        func show() {
            page.update(server: server, connection: .connected, snapshot: nil)
            root.layoutSubtreeIfNeeded()
        }
        func choose(_ title: String, in popup: NSPopUpButton) {
            #expect(popup.itemTitles.contains(title))
            popup.selectItem(withTitle: title)
            #expect(popup.sendAction(popup.action, to: popup.target))
        }
        show()
        let buttons = controls(root).compactMap { $0 as? ActionButton }
        let apply = try #require(buttons.first { $0.title == "应用设置" })
        let compare = try #require(buttons.first { $0.title == "对比 H2 与 WireGuard" })
        let mode = try #require(controls(root).compactMap { $0 as? NSPopUpButton }
            .first { $0.accessibilityLabel() == "协议选择方式" })
        choose("手动指定", in: mode)
        let transport = try #require(controls(root).compactMap { $0 as? NSPopUpButton }
            .first { $0.accessibilityLabel() == "手动协议" })
        choose("WireGuard", in: transport)
        #expect(sent == [.status])
        apply.performClick(nil)
        try await wait { server.snapshot == manual }
        #expect(sent.last == .select(.init(mode: .manual, transport: "wireguard")))
        show()
        let labels = controls(root).compactMap { ($0 as? NSTextField)?.stringValue }
        #expect(labels.contains("network: h2"))
        #expect(labels.contains("WireGuard · UDP 51111 · 公钥认证"))
        #expect(!labels.contains { $0.contains("mTLS") })
        compare.performClick(nil)
        try await wait { server.pending == nil }
        #expect(sent.last == .compare(["h2", "wireguard"]))
        let table = try #require(controls(root).compactMap { $0 as? DataTable }.first)
        #expect(table.selectedRowIndexes == IndexSet([0, 1]))
        show()
        choose("智能选择", in: mode)
        apply.performClick(nil)
        try await wait { server.snapshot == smart }
        #expect(sent.last == .select(smart.policy))
        show()
        choose("按流量分流", in: mode)
        show()
        #expect(sent.last == .select(smart.policy))
        #expect(transport.isHidden)
        apply.performClick(nil)
        try await wait { server.snapshot == split }
        #expect(sent.last == .select(.init(mode: .traffic, transport: "h2")))
        show()
        let fields = controls(root).compactMap { $0 as? NSTextField }.filter { !$0.isHiddenOrHasHiddenAncestor }
        for value in ["H2 + WireGuard", "H2 · mTLS    /    WireGuard · 公钥认证", "最近流量类型", "近期大流量",
                      "新连接 · 按流量分流", "network: h2", "WireGuard", PrivateTransports.Mode.traffic.hint] {
            let field = try #require(fields.first { $0.stringValue == value })
            #expect(field.frame.width + 1 >= field.intrinsicContentSize.width)
        }
        let rule = try #require(fields.first { $0.stringValue.contains("8 MiB") })
        #expect(rule.stringValue.contains("10 分钟"))
        #expect(rule.frame.width + 1 >= rule.intrinsicContentSize.width)
        #expect(!fields.contains { $0.stringValue.contains("30 分钟") })
        #expect(!apply.isEnabled)
        let global = try JSONDecoder().decode(EngineSnapshot.self, from: Data("""
        {"mode":"global","proxyPort":4000,"uploadTotal":0,"downloadTotal":0,"activeCount":0,
         "groups":[],"providers":[],"unsupportedCount":0,"rules":[],"catalogRevision":0,"rulesRevision":0}
        """.utf8))
        page.update(server: server, connection: .connected, snapshot: global)
        #expect(rule.stringValue.contains("全局模式跳过直连规则"))
        #expect(rule.stringValue.contains("规则模式"))
        show()
        #expect(rule.stringValue.contains("8 MiB"))
        choose("默认 H2", in: mode)
        apply.performClick(nil)
        try await wait { server.snapshot == initial }
        show()
        #expect(fields.contains { $0.stringValue == "多路复用" })
        #expect(!fields.contains { $0.stringValue.contains("近期大流量") || $0.stringValue == "H2 + WireGuard" })
    }

    @Test
    func privatePageSwitchesOnlyOnApplyAndShowsMeasuredHistory() async throws {
        _ = NSApplication.shared
        let initial = try snapshot()
        let manual = try snapshot(mode: "manual", selected: "hysteria2", negotiated: nil)
        let running = try snapshot(mode: "manual", selected: "hysteria2", negotiated: nil, running: true)
        var sent = [PrivateTransports.Request]()
        let server = PrivateServerSession { command in
            sent.append(command)
            switch command {
            case .status: return initial
            case .compare: return running
            case .cancel, .select, .resetHistory: return manual
            }
        }
        let page = PrivateServerPage()
        page.view.setFrameSize(NSSize(width: 735, height: 620))
        let root = page.view
        func controls(_ view: NSView) -> [NSView] { [view] + view.subviews.flatMap(controls) }
        func button(_ label: String) throws -> ActionButton {
            try #require(controls(root).compactMap { $0 as? ActionButton }.first { $0.title == label })
        }
        func popup(_ label: String) throws -> NSPopUpButton {
            try #require(controls(root).compactMap { $0 as? NSPopUpButton }.first { $0.accessibilityLabel() == label })
        }
        func choose(_ title: String, in menu: NSPopUpButton) {
            menu.selectItem(withTitle: title)
            #expect(menu.sendAction(menu.action, to: menu.target))
        }
        func show() {
            page.update(server: server, connection: .connected, snapshot: nil)
            root.layoutSubtreeIfNeeded()
        }
        page.update(server: nil, connection: .disconnected, snapshot: nil)
        #expect(try button("全部测速").isHiddenOrHasHiddenAncestor)
        server.refresh()
        try await wait { server.snapshot != nil }
        show()
        let table = try #require(controls(root).compactMap { $0 as? DataTable }.first)
        #expect(table.numberOfRows == 4)
        #expect(table.frame.height >= table.rowHeight * 3)
        let labels = controls(root).compactMap { ($0 as? NSTextField)?.stringValue }
        #expect(labels.contains("network: h2"))
        #expect(labels.contains { $0.contains("speed.cloudflare.com") && $0.contains("SOCKS4") && $0.contains("DNS") })
        #expect(try !button("应用设置").isEnabled)
        let mode = try popup("协议选择方式")
        #expect(mode.numberOfItems == 6)
        #expect(!mode.itemTitles.contains("按流量分流"))
        choose("手动指定", in: mode)
        choose("SOCKS4 (IPv4)", in: try popup("手动协议"))
        #expect(controls(root).compactMap { $0 as? NSTextField }.contains { $0.stringValue.contains("域名连接会失败") })
        choose("Hysteria 2", in: try popup("手动协议"))
        show()
        #expect(sent == [.status])
        try button("应用设置").performClick(nil)
        try await wait { server.snapshot == manual }
        show()
        #expect(sent.last == .select(manual.policy))
        #expect(controls(root).compactMap { $0 as? NSTextField }.contains { $0.stringValue == "等待新连接" })
        table.selectRowIndexes(IndexSet(integer: 0), byExtendingSelection: false)
        let tabs = try #require(controls(root).compactMap { $0 as? NSSegmentedControl }.first)
        tabs.selectedSegment = 1
        #expect(tabs.sendAction(tabs.action, to: tabs.target))
        #expect(table.numberOfRows == 2)
        let sample = try #require(table.view(atColumn: 0, row: 0, makeIfNecessary: true))
        let values = controls(sample).compactMap { ($0 as? NSTextField)?.stringValue }
        #expect(values.contains("21.57"))
        #expect(values.contains("80%"))
        #expect(values.contains("75%"))
        #expect(values.contains("超时"))
        choose("Hysteria 2", in: try popup("历史记录协议"))
        #expect(table.numberOfRows == 1)
        tabs.selectedSegment = 0
        #expect(tabs.sendAction(tabs.action, to: tabs.target))
        #expect(table.selectedRow == 1)
        table.selectRowIndexes(IndexSet(integersIn: 0...1), byExtendingSelection: false)
        try button("测速所选").performClick(nil)
        try await wait { server.snapshot?.running == true }
        #expect(sent.last == .compare(["h2", "hysteria2"]))
        show()
        try button("停止测速").performClick(nil)
        try await wait { server.snapshot?.running == false }
        #expect(sent.last == .cancel)
        show()
        try button("全部测速").performClick(nil)
        try await wait { server.snapshot?.running == true }
        #expect(sent.last == .compare(nil))
        page.update(server: nil, connection: .disconnected, snapshot: nil)
        #expect(table.numberOfRows == 0)
    }

    @Test
    func networkChangeInvalidatesMeasurementsOnceAndPreservesThePin() async throws {
        var requests = [PrivateTransports.Request]()
        let status = try snapshot(mode: "manual", selected: "hysteria2", negotiated: nil)
        let session = PrivateServerSession { command in
            requests.append(command)
            return status
        }
        session.observeNetwork(["first"])
        session.observeNetwork(["first"])
        #expect(requests.isEmpty)
        session.observeNetwork(["second"])
        session.observeNetwork(["second"])
        try await wait { session.pending == nil }
        session.observeNetwork(["second"])
        #expect(requests == [.resetHistory])
        #expect(session.snapshot?.policy == status.policy)
    }

    @Test
    func protectedRequestsUseSessionAPIAndNeverPutIDsInThePath() async throws {
        let origin = Process()
        let output = Pipe()
        origin.executableURL = URL(fileURLWithPath: "/usr/bin/python3")
        let token = UUID().uuidString
        origin.environment = ["CONTROL_TEST": token]
        origin.arguments = ["-IBu", "-c", """
        import http.server, os, json
        base = '/private/transports'
        seq = [('GET',base,None), ('PUT',base,{'mode':'manual','protocol':'hysteria2'})]
        seq += [('PUT',base,{'mode':mode}) for mode in ('default','traffic','smart','fastest','latency','stable')]
        seq += [('POST',base+'/compare',{'protocols':['h2','hysteria2']}),
                ('POST',base+'/compare',{}), ('DELETE',base+'/compare',None), ('DELETE',base+'/history',None)]
        class Handler(http.server.BaseHTTPRequestHandler):
            def receive(self):
                if self.headers.get('Authorization') != 'Bearer ' + os.environ['CONTROL_TEST']:
                    self.send_error(401)
                    return
                size = int(self.headers.get('Content-Length', 0))
                data = json.loads(self.rfile.read(size)) if size else None
                if data is not None and self.headers.get_content_type() != 'application/json':
                    self.send_error(415)
                    return
                if not seq:
                    self.send_error(404)
                    return
                if (self.command,self.path,data) != seq.pop(0):
                    self.send_error(400)
                    return
                self.send_response(200)
                self.end_headers()
                self.wfile.write(b'{"configured":"h2","selected":"h2","mode":"default","running":false,"total":0,"completed":0,"rows":[]}')
            do_GET = do_POST = do_PUT = do_DELETE = receive
        server = http.server.HTTPServer(('127.0.0.1', 0), Handler)
        print(server.server_port, flush=True)
        server.serve_forever()
        """]
        origin.standardOutput = output
        origin.standardError = FileHandle.nullDevice
        try origin.run()
        defer { origin.terminate(); origin.waitUntilExit() }
        let data = output.fileHandleForReading.availableData
        let port = try #require(UInt16(String(decoding: data, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)))
        let client = EngineClient(port: port, secret: token)
        defer { client.close() }
        let wrong = EngineClient(port: port, secret: UUID().uuidString)
        defer { wrong.close() }
        do {
            _ = try await wrong.privateTransports(.status)
            Issue.record("Missing session authorization")
        } catch FastwayError.controller(401) { }
        _ = try await client.privateTransports(.status)
        for mode in [PrivateTransports.Mode.manual, .default, .traffic, .smart, .fastest, .latency, .stable] {
            _ = try await client.privateTransports(.select(.init(mode: mode, transport: "hysteria2")))
        }
        _ = try await client.privateTransports(.compare(["h2", "hysteria2"]))
        _ = try await client.privateTransports(.compare(nil))
        _ = try await client.privateTransports(.cancel)
        _ = try await client.privateTransports(.resetHistory)
        do {
            _ = try await client.privateTransports(.status)
            Issue.record("Unsupported private API must stay unavailable")
        } catch FastwayError.controller(404) { }
    }
}
