import AppKit
@testable import FastwayCore
import SystemConfiguration
import Testing
@testable import Fastway

private final class TestBundleAnchor: NSObject {}

@Suite(.serialized)
@MainActor
struct SessionTests {
    @Test
    func connectOnLaunchIsExplicitAndAppliesOnlyOnce() async throws {
        let folder = try makeFolder()
        defer { try? FileManager.default.removeItem(at: folder) }
        let store = ProfileStore(directory: folder.appendingPathComponent("store"))
        let session = EngineSession(store: store, managesSystemProxy: false)
        try await session.importProfile(try makeFixture(in: folder))
        let model = AppModel(session: session)
        defer { try? model.finishForQuit() }
        model.startObserving(connectOnLaunch: true)
        try await wait { model.connection == .connected }
        #expect(session.isRunning)
        model.disconnect()
        try await wait { model.connection == .disconnected }
        let reopened = AppModel(session: EngineSession(store: store, managesSystemProxy: false))
        defer { try? reopened.finishForQuit() }
        reopened.startObserving()
        try await wait { reopened.catalog != nil }
        #expect(reopened.connection == .disconnected)
        #expect(!reopened.session.isRunning)
    }

    @Test
    func menuShowsCompanyLoginFailureWhileTheProxyStaysConnected() async throws {
        let folder = try makeFolder()
        defer { try? FileManager.default.removeItem(at: folder) }
        let store = ProfileStore(directory: folder.appendingPathComponent("store"))
        let session = EngineSession(store: store, managesSystemProxy: false)
        try await session.importProfile(try makeFixture(in: folder))
        try store.saveCompanyVPN(.init(gateway: "https://127.0.0.1:1", username: "", group: "",
                                       ca: folder.appendingPathComponent("missing.pem").path,
                                       certificate: folder.appendingPathComponent("missing.p12").path,
                                       routes: ["corp.test"]))
        let model = AppModel(session: session)
        defer { try? model.finishForQuit() }
        let controller = AppController(model: model)
        let menu = NSMenu()
        model.startObserving(connectOnLaunch: true)
        try await wait { model.connection == .connected }
        controller.populateStatusMenu(menu)
        #expect(menu.item(withTitle: "公司 VPN 未连接")?.isEnabled == true)
        try model.toggleCompanyVPN(keyPassword: "", password: "")
        controller.populateStatusMenu(menu)
        #expect(menu.item(withTitle: "正在连接公司 VPN…")?.isEnabled == true)
        #expect(menu.item(withTitle: "TUN 模式")?.isEnabled == false)
        try await wait { session.companyVPN?.status == .invalid }
        controller.populateStatusMenu(menu)
        #expect(menu.item(withTitle: "公司 VPN 连接失败")?.isEnabled == true)
        #expect(menu.item(withTitle: "TUN 模式")?.isEnabled == true)
        #expect(model.connection == .connected && session.isRunning)
    }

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
    func appKitSessionAndMenu() async throws {
        let folder = try makeFolder()
        defer { try? FileManager.default.removeItem(at: folder) }
        let profile = try makeFixture(in: folder)
        let session = EngineSession(store: ProfileStore(directory: folder.appendingPathComponent("store")), managesSystemProxy: false)
        let model = AppModel(session: session)
        defer { try? model.finishForQuit() }
        let controller = AppController(model: model)
        let menu = NSMenu()
        let app = NSApplication.shared
        let priorAppearance = app.appearance
        if ProcessInfo.processInfo.environment["FASTWAY_RENDER_WINDOW"] != nil {
            app.appearance = NSAppearance(named: ProcessInfo.processInfo.environment["FASTWAY_RENDER_LIGHT"] == "1" ? .aqua : .darkAqua)
        }
        defer { app.appearance = priorAppearance }
        app.setActivationPolicy(.prohibited)
        let window = FastwayWindow(model: model, onImport: {}, onSpeed: { _ in })
        model.startObserving()
        #expect((window.window?.frame.width ?? 0) >= 710)

        controller.populateStatusMenu(menu)
        #expect(menu.item(withTitle: "导入配置…")?.isEnabled == true)
        #expect(menu.item(withTitle: "复制终端代理命令")?.isEnabled == false)
        model.importProfile(profile)
        try await wait { model.profileName != nil && !model.profileBusy }
        func button(_ title: String, in view: NSView) -> NSButton? {
            if let button = view as? NSButton, button.title == title { return button }
            for child in view.subviews {
                if let found = button(title, in: child) { return found }
            }
            return nil
        }
        window.update()
        let content = try #require(window.window?.contentView)
        let host = try #require(window.window)
        let originalFrame = host.frame
        func render(_ name: String? = nil) throws {
            guard let path = ProcessInfo.processInfo.environment["FASTWAY_RENDER_WINDOW"] else { return }
            let base = URL(fileURLWithPath: path)
            let output = name.map { base.deletingPathExtension().appendingPathExtension($0 + ".png") } ?? base
            let image = try #require(content.bitmapImageRepForCachingDisplay(in: content.bounds))
            content.cacheDisplay(in: content.bounds, to: image)
            try #require(image.representation(using: .png, properties: [:])).write(to: output)
        }
        host.setFrame(NSRect(origin: originalFrame.origin, size: host.minSize), display: false)
        content.layoutSubtreeIfNeeded()
        let split = try #require(host.contentViewController as? NSSplitViewController)
        let rail = split.splitViewItems[0].viewController.view
        let wordmark = try #require(descendants(rail).compactMap { $0 as? NSTextField }.first { $0.stringValue == "Fastway" })
        let brand = try #require(wordmark.superview as? NSStackView)
        let logo = try #require(brand.arrangedSubviews.first as? NSImageView)
        let logoRect = logo.convert(logo.bounds, to: nil)
        let titleRect = wordmark.convert(wordmark.bounds, to: nil)
        #expect((66...96).contains(rail.bounds.width))
        if #available(macOS 26, *) {
            #expect(!descendants(rail).contains { $0 is NSGlassEffectView })
        }
        func checkTitleBar() throws {
            let buttons = try [NSWindow.ButtonType.closeButton, .miniaturizeButton, .zoomButton].map {
                try #require(host.standardWindowButton($0))
            }
            let box = buttons.reduce(NSRect.null) { $0.union($1.convert($1.bounds, to: nil)) }
            let sidebar = rail.convert(rail.bounds, to: nil)
            #expect(abs(box.midX - sidebar.midX) < 1)
            #expect(box.minX >= sidebar.minX && box.maxX <= sidebar.maxX)
        }
        try checkTitleBar()
        #expect(logoRect.minY >= titleRect.maxY)
        #expect(abs(logoRect.midX - titleRect.midX) < 1)
        #expect(abs(titleRect.midX - rail.convert(rail.bounds, to: nil).midX) < 1)
        let navigation = try #require(descendants(rail).compactMap { $0 as? NSTableView }.first)
        var previousIconY: CGFloat?
        for page in Page.allCases {
            let cell = try #require(navigation.view(atColumn: 0, row: page.rawValue, makeIfNecessary: true) as? NSTableCellView)
            cell.layoutSubtreeIfNeeded()
            let icon = try #require(descendants(cell).compactMap { $0 as? NSImageView }.first)
            let label = try #require(cell.textField)
            let iconFrame = icon.convert(icon.bounds, to: nil)
            let labelFrame = label.convert(label.bounds, to: nil)
            #expect(abs(iconFrame.midX - titleRect.midX) <= 1)
            #expect(abs(labelFrame.midX - titleRect.midX) <= 1)
            #expect(iconFrame.midY > labelFrame.midY)
            if let previousIconY {
                #expect(abs(previousIconY - iconFrame.midY - navigation.rowHeight) <= 1)
            }
            previousIconY = iconFrame.midY
        }
        host.setFrame(NSRect(x: 0, y: 0, width: 1280, height: 800), display: false)
        content.layoutSubtreeIfNeeded()
        try checkTitleBar()
        host.setFrame(originalFrame, display: false)
        content.layoutSubtreeIfNeeded()
        try checkTitleBar()
        let systemButton = try #require(button("系统代理", in: content))
        let tunButton = try #require(button("TUN 代理", in: content))
        #expect(tunButton.isEnabled)
        systemButton.performClick(nil)
        try await wait { model.connection == .connected || model.message != nil }
        window.update()
        #expect(systemButton.toolTip == "断开系统代理")
        #expect(tunButton.toolTip == "切换到TUN 代理")
        #expect(model.connection == .connected, Comment(rawValue: model.message ?? ""))
        #expect(model.snapshot?.proxyPort != nil)

        controller.populateStatusMenu(menu)
        #expect(menu.item(withTitle: "断开")?.state == .on)
        #expect(menu.item(withTitle: "TUN 模式")?.isEnabled == true)
        #expect(menu.item(withTitle: "TUN 模式")?.state == .off)
        #expect(menu.item(withTitle: "规则")?.state == .on)
        #expect(menu.item(withTitle: "复制终端代理命令")?.isEnabled == true)
        let group = try #require(menu.item(withTitle: "域名策略 · OpenAI / Codex")?.submenu)
        let node = try #require(group.item(withTitle: "可选节点"))
        #expect(node.isEnabled)
        try trigger(node)
        try await wait { model.snapshot?.groups.first?.fixed == "可选节点" }
        window.activate(.nodes)
        window.update()
        let remember = try #require(button("记住节点", in: content))
        #expect(!remember.isHidden)
        remember.performClick(nil)
        try await wait { !model.savingSelection }
        window.update()
        #expect(session.hasRememberedSelections)
        #expect(remember.title == "取消记住")
        host.setFrame(NSRect(origin: originalFrame.origin, size: host.minSize), display: false)
        content.layoutSubtreeIfNeeded()
        for title in ["取消记住", "恢复自动", "批量测延迟"] {
            let action = try #require(button(title, in: content))
            #expect(action.frame.width >= action.intrinsicContentSize.width)
            #expect(content.bounds.contains(action.convert(action.bounds, to: content)))
        }
        try render("pinned")
        host.setFrame(originalFrame, display: false)
        model.choose("missing node", group: "域名策略 · OpenAI / Codex")
        try await wait { model.message != nil }
        #expect(session.hasRememberedSelections)
        remember.performClick(nil)
        try await wait { !model.savingSelection }
        #expect(!session.hasRememberedSelections)
        #expect(model.snapshot?.groups.first?.fixed == "可选节点")
        remember.performClick(nil)
        try await wait { !model.savingSelection }
        #expect(session.hasRememberedSelections)
        try trigger(try #require(group.item(withTitle: "自动选择")))
        try await wait { model.snapshot?.groups.first?.fixed == nil }
        #expect(!session.hasRememberedSelections)
        window.activate(.connection)
        try trigger(try #require(menu.item(withTitle: "直连")))
        try await wait { model.snapshot?.mode == .direct }

        let activityLink = try #require(descendants(content).compactMap { $0 as? NSButton }.first {
            $0.accessibilityLabel() == "查看流量监测"
        })
        activityLink.performClick(nil)
        #expect(window.window?.title == "Fastway · 流量")
        #expect(menu.item(withTitle: "流量监测")?.isEnabled == true)
        for page in Page.allCases {
            window.activate(page)
            content.layoutSubtreeIfNeeded()
            #expect(window.window?.title == "Fastway · \(page.title)")
            #expect((66...96).contains(rail.bounds.width))
            try checkTitleBar()
            if page == .activity {
                let pause = try #require(button("暂停显示", in: content))
                pause.performClick(nil)
                #expect(pause.title == "继续显示")
                pause.performClick(nil)
                #expect(pause.title == "暂停显示")
            }
            if page == .nodes {
                let search = try #require(descendants(content).compactMap { $0 as? NSSearchField }.first)
                let list = try #require(descendants(content).compactMap { $0 as? DataTable }.first)
                #expect(list.numberOfRows == 1)
                for (query, expected) in [("HTTP", 1), ("no-matching-node", 0), ("", 1)] {
                    search.stringValue = query
                    search.delegate?.controlTextDidChange?(Notification(name: NSControl.textDidChangeNotification, object: search))
                    #expect(list.numberOfRows == expected)
                }
            }
            try render(page == .connection ? nil : String(describing: page))
            if page == .rules {
                let search = try #require(descendants(content).compactMap { $0 as? NSSearchField }.first)
                let list = try #require(descendants(content).compactMap { $0 as? DataTable }.first)
                #expect(list.numberOfRows == 1)
                let display = try #require(descendants(content).compactMap { $0 as? NSSegmentedControl }.first)
                #expect(display.selectedSegment == 0)
                display.selectedSegment = 1
                #expect(display.sendAction(display.action, to: display.target))
                let rules = try #require(descendants(content).compactMap { $0 as? NSTextView }.first { !$0.isFieldEditor })
                let original = rules.string
                #expect(original.contains("MATCH"))
                search.stringValue = "no-matching-target"
                search.delegate?.controlTextDidChange?(Notification(name: NSControl.textDidChangeNotification, object: search))
                #expect(rules.string.isEmpty)
                search.stringValue = ""
                search.delegate?.controlTextDidChange?(Notification(name: NSControl.textDidChangeNotification, object: search))
                #expect(rules.string == original)
            }
        }

        window.activate(.connection)
        systemButton.performClick(nil)
        try await wait { model.connection == .disconnected && !session.isRunning }
        #expect(model.snapshot == nil)
    }

    @Test
    func closingWindowHidesDockAndKeepsConnection() async throws {
        let folder = try makeFolder()
        defer { try? FileManager.default.removeItem(at: folder) }
        let session = EngineSession(store: ProfileStore(directory: folder.appendingPathComponent("store")), managesSystemProxy: false)
        let model = AppModel(session: session)
        let app = NSApplication.shared
        let priorPolicy = app.activationPolicy()
        let window = FastwayWindow(model: model, onImport: {}, onSpeed: { _ in })
        defer {
            window.close()
            try? model.finishForQuit()
            app.setActivationPolicy(priorPolicy)
        }
        try await session.importProfile(try makeFixture(in: folder))
        model.toggleConnection()
        try await wait { model.connection == .connected }
        let port = try #require(model.snapshot?.proxyPort)
        window.present()
        #expect(app.activationPolicy() == .regular)
        #expect(window.window?.isVisible == true)
        window.window?.performClose(nil)
        try await wait { app.activationPolicy() == .accessory && window.window?.isVisible == false }
        #expect(session.isRunning)
        #expect(model.connection == .connected)
        #expect(model.snapshot?.proxyPort == port)
        let menu = NSMenu()
        let controller = AppController(model: model)
        controller.populateStatusMenu(menu)
        #expect(menu.item(withTitle: "断开")?.isEnabled == true)
        #expect(controller.applicationShouldTerminateAfterLastWindowClosed(app) == false)
        window.present()
        try await wait { app.activationPolicy() == .regular && window.window?.isVisible == true }
        #expect(model.snapshot?.proxyPort == port)
    }

    @Test
    func visibleSubscriptionFieldSaves() async throws {
        let folder = try makeFolder()
        defer { try? FileManager.default.removeItem(at: folder) }
        let session = EngineSession(store: ProfileStore(directory: folder), managesSystemProxy: false)
        let model = AppModel(session: session)
        let window = FastwayWindow(model: model, onImport: {}, onSpeed: { _ in })
        model.onChange = { window.update() }
        window.activate(.settings)
        let root = try #require(window.window?.contentView)
        let controls = descendants(root)
        let url = try #require(controls.compactMap { $0 as? NSTextField }.first {
            $0.accessibilityLabel() == "订阅地址"
        })
        let minutes = try #require(controls.compactMap { $0 as? NSTextField }.first {
            $0.accessibilityLabel() == "刷新间隔（分钟）"
        })
        let save = try #require(controls.compactMap { $0 as? NSButton }.first { $0.title == "保存" })
        #expect(!(url is NSSecureTextField))
        #expect(!save.isEnabled)
        url.stringValue = "https://example.invalid/fixture?token=test"
        minutes.stringValue = "15"
        if let delegate = url.delegate as? SettingsPage {
            delegate.controlTextDidChange(Notification(name: NSControl.textDidChangeNotification, object: url))
        }
        #expect(save.isEnabled)
        save.performClick(nil)
        try await wait { !model.profileBusy && model.message != nil }
        #expect(model.message?.hasPrefix("订阅已保存") == true, Comment(rawValue: model.message ?? ""))
        #expect(session.store.refreshMinutes == 15)
        let profile = try String(contentsOf: session.store.profileURL, encoding: .utf8)
        #expect(profile.contains("https://example.invalid/fixture?token=test"))
        #expect(profile.contains("interval: 900"))
        #expect(url.stringValue == "https://example.invalid/fixture?token=test")
        #expect(!save.isEnabled)
        let refresh = try #require(controls.compactMap { $0 as? NSButton }.first { $0.title == "立即刷新" })
        #expect(refresh.isEnabled)
        if let path = ProcessInfo.processInfo.environment["FASTWAY_RENDER_SETTINGS"] {
            root.layoutSubtreeIfNeeded()
            let image = try #require(root.bitmapImageRepForCachingDisplay(in: root.bounds))
            root.cacheDisplay(in: root.bounds, to: image)
            try #require(image.representation(using: .png, properties: [:])).write(to: URL(fileURLWithPath: path))
        }
        url.stringValue = "https://example.invalid/changed"
        url.delegate?.controlTextDidChange?(Notification(name: NSControl.textDidChangeNotification, object: url))
        #expect(!refresh.isEnabled)
        model.onChange = nil
    }

    @Test
    func revealedSubscriptionIsConcealedWhenLeavingSettingsOrHidingWindow() async throws {
        let folder = try makeFolder()
        defer { try? FileManager.default.removeItem(at: folder) }
        let address = "http://127.0.0.1:1/subscription?token=fixture"
        let profile = folder.appendingPathComponent("fixture.yaml")
        try """
        proxy-providers:
          local: {type: http, url: "\(address)", path: ./cached.yaml, interval: 3600}
        proxy-groups:
          - {name: AUTO, type: select, use: [local]}
        rules:
          - MATCH,DIRECT
        """.write(to: profile, atomically: true, encoding: .utf8)
        try """
        proxies:
          - {name: Local, type: http, server: 127.0.0.1, port: 1}
        """.write(to: folder.appendingPathComponent("cached.yaml"), atomically: true, encoding: .utf8)
        let store = ProfileStore(directory: folder.appendingPathComponent("store"))
        let model = AppModel(session: EngineSession(store: store, managesSystemProxy: false))
        let app = NSApplication.shared
        let policy = app.activationPolicy()
        defer {
            try? model.finishForQuit()
            app.setActivationPolicy(policy)
        }
        model.importProfile(profile)
        try await wait { !model.profileBusy }
        try #require(model.subscriptionSettings.first?.address == address)
        model.toggleConnection()
        try await wait { !model.connection.changing }
        try #require(model.connection == .connected, Comment(rawValue: model.message ?? ""))
        let window = FastwayWindow(model: model, onImport: {}, onSpeed: { _ in })
        window.activate(.settings)
        let host = try #require(window.window)
        let content = try #require(host.contentView)
        let reveal = try #require(descendants(content).compactMap { $0 as? NSButton }.first {
            $0.accessibilityLabel() == "显示订阅地址"
        })
        func plainTextIsVisible() -> Bool {
            descendants(content).compactMap { $0 as? NSTextField }.contains {
                !$0.isHiddenOrHasHiddenAncestor && $0.stringValue == address
            }
        }
        #expect(!plainTextIsVisible())
        for hide in [
            { window.activate(.nodes); window.activate(.settings) },
            { window.windowWillMiniaturize(Notification(name: NSWindow.willMiniaturizeNotification, object: host)) },
            { window.windowWillClose(Notification(name: NSWindow.willCloseNotification, object: host)) }
        ] {
            reveal.performClick(nil)
            window.update()
            #expect(plainTextIsVisible())
            hide()
            #expect(!plainTextIsVisible())
            #expect(reveal.accessibilityLabel() == "显示订阅地址")
        }
    }

    private func descendants(_ view: NSView) -> [NSView] {
        [view] + view.subviews.flatMap(descendants)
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
        _ = NSApplication.shared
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
        let model = AppModel(session: session)
        let window = FastwayWindow(model: model, onImport: {}, onSpeed: { _ in })
        model.onChange = { window.update() }
        defer {
            model.onChange = nil
            try? model.finishForQuit()
        }
        let root = try #require(window.window?.contentView)
        func button(_ label: String) throws -> NSButton {
            try #require(descendants(root).compactMap { $0 as? NSButton }.first {
                $0.accessibilityLabel() == label || $0.title == label
            })
        }
        func render(_ page: Page) throws {
            guard let path = ProcessInfo.processInfo.environment["FASTWAY_RENDER_OFFLINE"] else { return }
            root.layoutSubtreeIfNeeded()
            let output = URL(fileURLWithPath: path).deletingPathExtension().appendingPathExtension("\(page).png")
            let image = try #require(root.bitmapImageRepForCachingDisplay(in: root.bounds))
            root.cacheDisplay(in: root.bounds, to: image)
            try #require(image.representation(using: .png, properties: [:])).write(to: output)
        }
        model.startObserving()
        try await wait { !model.subscriptionSettings.isEmpty }
        let refresh = try button("刷新当前订阅")
        try #require(refresh.isEnabled)
        #expect(!FileManager.default.fileExists(atPath: started.path))
        refresh.performClick(nil)
        try await wait { FileManager.default.fileExists(atPath: started.path) }
        #expect(!refresh.isEnabled)
        #expect(!model.canToggleConnection)
        #expect(!model.canChangeProfile)
        #expect(throws: FastwayError.self) { _ = try store.lock() }
        try Data().write(to: proceed)
        try await wait { !model.profileBusy }
        #expect(model.connection == .disconnected)
        #expect(model.snapshot == nil)
        #expect(!session.isRunning && !session.usesTunnel && !session.requiresCleanup)
        #expect(model.catalog?.providers.first?.usage?.download == 1_073_741_824)
        #expect(model.catalog?.defaultGroup?.nodes.first?.name == "node-1")
        #expect(descendants(root).compactMap { $0 as? NSTextField }.contains { $0.stringValue == "剩余 \(UIStyle.data(9 * 1_073_741_824))" })
        try render(.connection)

        try button("管理节点").performClick(nil)
        #expect(window.window?.title == "Fastway · 节点")
        root.layoutSubtreeIfNeeded()
        let list = try #require(descendants(root).compactMap { $0 as? DataTable }.first)
        #expect(list.numberOfRows == 1)
        _ = list.view(atColumn: 0, row: 0, makeIfNecessary: true)
        for label in ["固定节点 node-1", "测速 node-1", "测试下载 node-1", "批量测延迟"] {
            #expect(try !button(label).isEnabled)
        }
        try render(.nodes)
        window.activate(.settings)
        let update = try button("立即刷新")
        try #require(update.isEnabled)
        update.performClick(nil)
        try await wait { !model.profileBusy }
        #expect(model.catalog?.providers.first?.usage?.download == 2_147_483_648)
        #expect(model.catalog?.defaultGroup?.nodes.first?.name == "node-2")
        let expectedProtocols = ["HTTP", "Hysteria 2", "TUIC v5", "AnyTLS"]
        #expect(model.catalog?.defaultGroup?.nodes.map(\.protocolName) == expectedProtocols)
        #expect(model.catalog?.providers.first?.skipped == 1)
        #expect(descendants(root).compactMap { $0 as? NSTextField }.contains { $0.stringValue.contains("跳过 1 条") })
        try render(.settings)
        update.performClick(nil)
        try await wait { !model.profileBusy }
        #expect(model.message?.contains("刷新失败") == true)
        #expect(model.catalog?.providers.first?.usage?.download == 2_147_483_648)
        #expect(model.catalog?.defaultGroup?.nodes.first?.name == "node-2")
        #expect(!session.isRunning && model.snapshot == nil)

        let reopened = AppModel(session: EngineSession(store: store, managesSystemProxy: false))
        defer { try? reopened.finishForQuit() }
        reopened.startObserving()
        try await wait { reopened.catalog != nil }
        #expect(reopened.catalog?.providers.first?.usage?.download == 2_147_483_648)
        #expect(reopened.catalog?.defaultGroup?.nodes.first?.name == "node-2")
        #expect(reopened.catalog?.defaultGroup?.nodes.map(\.protocolName) == expectedProtocols)
        #expect(reopened.catalog?.providers.first?.skipped == 1)
        reopened.toggleConnection()
        try await wait { !reopened.connection.changing }
        try #require(reopened.connection == .connected)
        #expect(reopened.snapshot?.defaultGroup?.nodes.first?.name == "node-2")
        #expect(reopened.snapshot?.defaultGroup?.nodes.map(\.protocolName) == expectedProtocols)
        reopened.disconnect()
        try await wait { reopened.connection == .disconnected && reopened.catalog != nil }
        #expect(reopened.snapshot == nil)
        #expect(reopened.catalog?.providers.first?.usage?.download == 2_147_483_648)
        reopened.setSubscription(address: address + "-new", minutes: 10)
        try await wait { !reopened.profileBusy }
        #expect(reopened.catalog == nil)
        reopened.refresh(provider: "网络订阅")
        try await wait { !reopened.profileBusy }
        let summary = SubscriptionSummary(frame: .zero)
        summary.update(reopened)
        let used = "已用 \(UIStyle.data(4 * 1_073_741_824))"
        #expect(descendants(summary).compactMap { $0 as? NSTextField }.contains { $0.stringValue == used })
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

    private func trigger(_ item: NSMenuItem) throws {
        let action = try #require(item.action)
        #expect(NSApp.sendAction(action, to: item.target, from: item))
    }

    private func wait(_ condition: () -> Bool) async throws {
        let deadline = ContinuousClock.now + .seconds(10)
        while !condition() && ContinuousClock.now < deadline { try await Task.sleep(for: .milliseconds(50)) }
        try #require(condition())
    }
}
