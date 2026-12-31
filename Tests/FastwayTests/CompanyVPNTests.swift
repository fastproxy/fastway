import AppKit
import Darwin
import Testing
@testable import Fastway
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

    @Test(arguments: [false, true]) @MainActor
    func pageKeepsSelectedTransportAndLocksOnlyTheOtherButton(tun: Bool) async throws {
        _ = NSApplication.shared
        let name = UUID().uuidString
        let defaults = try #require(UserDefaults(suiteName: name))
        defaults.set(tun, forKey: EngineSession.tunnelPreference)
        let store = ProfileStore(directory: FileManager.default.temporaryDirectory.appendingPathComponent(name))
        defer {
            defaults.removePersistentDomain(forName: name)
            try? FileManager.default.removeItem(at: store.directory)
        }
        try importProfile(in: store)
        try store.saveCompanyVPN(configuration())
        let tunnel = TestTunnel()
        let session = EngineSession(store: store, managesSystemProxy: false, makeTunnel: { tunnel })
        let model = AppModel(session: session, defaults: defaults)
        let window = FastwayWindow(model: model, onImport: {}, onSpeed: { _ in })
        model.onChange = { window.update() }
        defer {
            model.onChange = nil
            try? model.finishForQuit()
        }
        let root = try #require(window.window?.contentView)
        func controls(_ view: NSView) -> [NSView] { [view] + view.subviews.flatMap(controls) }
        func button(_ title: String) throws -> NSButton {
            try #require(controls(root).compactMap { $0 as? NSButton }.first { $0.title == title })
        }
        func shows(_ text: String) -> Bool {
            controls(root).compactMap { $0 as? NSTextField }.contains { $0.stringValue.contains(text) }
        }
        let current = tun ? "TUN 代理" : "系统代理"
        let other = tun ? "系统代理" : "TUN 代理"
        window.activate(.company)
        #expect(shows("已选方式 · " + current))
        try button(tun ? "连接 TUN 代理" : "连接系统代理").performClick(nil)
        let deadline = ContinuousClock.now + .seconds(8)
        while model.connection == .connecting && ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(25))
        }
        try #require(model.connection == .connected)
        #expect(defaults.bool(forKey: EngineSession.tunnelPreference) == tun)
        if tun { try await session.setTunnelEnabled(true) }
        window.update()
        #expect(shows("当前连接 · " + current))
        let control = try #require(session.companyVPN)
        let initial = try #require(model.snapshot)
        let secure = controls(root).compactMap { $0 as? NSSecureTextField }
        let login = try button("连接公司 VPN")
        if tun {
            tunnel.issue = .routeMissing
            window.update()
            #expect(!login.isEnabled && secure.allSatisfy { !$0.isEnabled })
            tunnel.issue = nil
            window.update()
        }
        try #require(login.isEnabled && secure.count == 2 && secure.allSatisfy(\.isEnabled))
        for field in secure { field.stringValue = "test-only" }
        login.performClick(nil)
        #expect(control.status == .connecting && model.usesTunnel == tun)
        #expect(secure.allSatisfy { !$0.isEnabled && $0.stringValue.isEmpty })
        control.observe(try update("connected", 1, since: initial))
        window.activate(.connection)
        let selected = try button(current)
        let blocked = try button(other)
        #expect(selected.isEnabled && selected.toolTip == "断开 Fastway 和公司 VPN")
        #expect(!blocked.isEnabled && blocked.toolTip?.contains("请先断开公司 VPN") == true)
        #expect(blocked.accessibilityHelp() == blocked.toolTip)
        let menu = NSMenu()
        AppController(model: model).populateStatusMenu(menu)
        let item = try #require(menu.item(withTitle: "TUN 模式"))
        #expect(!item.isEnabled && item.toolTip == blocked.toolTip)
        model.toggleConnection(usingTunnel: !tun)
        #expect(model.connection == .connected && model.usesTunnel == tun)
        window.activate(.company)
        if tun {
            control.observe(try update("networkChanged", 1, since: initial))
            window.update()
            #expect(shows("重新登录公司 VPN") && shows("重新输入密码"))
            #expect(model.canChangeTransport && secure.allSatisfy { $0.stringValue.isEmpty && $0.isEnabled })
            try button("连接公司 VPN").performClick(nil)
            control.observe(try update("connectedNoDNS", 2, since: initial))
            window.update()
        }
        try button("断开公司 VPN").performClick(nil)
        #expect(control.status == .stopping && !model.canChangeTransport)
        #expect(shows(current + "将保持连接"))
        #expect(model.connection == .connected && model.usesTunnel == tun && !tunnel.stopped)
        window.activate(.connection)
        try button(current).performClick(nil)
        while model.connection == .disconnecting && ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(25))
        }
        #expect(model.connection == .disconnected && !session.isRunning)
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

    @Test @MainActor
    func pageFitsMinimumWindowAndClearsBothSecureFieldsWhenLeaving() throws {
        _ = NSApplication.shared
        let store = ProfileStore(directory: FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString))
        defer { try? FileManager.default.removeItem(at: store.directory) }
        let model = AppModel(session: EngineSession(store: store, managesSystemProxy: false))
        let window = FastwayWindow(model: model, onImport: {}, onSpeed: { _ in })
        let host = try #require(window.window)
        let original = host.frame
        defer { host.setFrame(original, display: false) }
        window.activate(.company)
        #expect([Page.settings.shortcut, Page.server.shortcut, Page.company.shortcut] == ["5", "6", "7"])
        host.setFrame(NSRect(origin: original.origin, size: host.minSize), display: false)
        let root = try #require(host.contentView)
        root.layoutSubtreeIfNeeded()
        func controls(_ view: NSView) -> [NSView] { [view] + view.subviews.flatMap(controls) }
        let all = controls(root)
        let fields = all.compactMap { $0 as? NSTextField }
        let secure = fields.compactMap { $0 as? NSSecureTextField }
        #expect(secure.count == 2)
        for field in secure { #expect(!field.isEnabled) }
        for (label, value) in ["VPN 网关": configuration().gateway, "CA 证书": configuration().ca,
                              "客户端证书": configuration().certificate, "公司目标": "corp.example， 10.42.0.0/16"] {
            let field = try #require(fields.first { $0.accessibilityLabel() == label })
            #expect(field.isEnabled)
            #expect(field.frame.width > 160)
            #expect(root.bounds.contains(field.convert(field.bounds, to: root)))
            field.stringValue = value
        }
        let buttons = all.compactMap { $0 as? NSButton }
        for title in ["保存配置", "移除配置…", "连接公司 VPN"] {
            let button = try #require(buttons.first { $0.title == title })
            #expect(button.frame.width >= button.intrinsicContentSize.width)
            #expect(root.bounds.contains(button.convert(button.bounds, to: root)))
        }
        try #require(buttons.first { $0.title == "保存配置" }).performClick(nil)
        #expect(try store.companyVPN()?.routes == configuration().routes)
        for field in secure { field.stringValue = "test-password" }
        window.activate(.connection)
        #expect(secure.allSatisfy { $0.stringValue.isEmpty })
    }
}
