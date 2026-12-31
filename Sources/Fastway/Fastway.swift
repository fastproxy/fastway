import AppKit
import FastwayCore
import UniformTypeIdentifiers

@main
@MainActor
struct Fastway {
    static func main() {
        let app = NSApplication.shared
        app.setActivationPolicy(.regular)
        Theme.current.apply()
        let controller = AppController(model: nil)
        app.delegate = controller
        withExtendedLifetime(controller) { app.run() }
    }
}

@MainActor
final class AppController: NSObject, NSApplicationDelegate, NSMenuDelegate {
    private var model: AppModel!
    private var windowController: FastwayWindow!
    private var statusItem: NSStatusItem!
    private var openPanel: NSOpenPanel?
    private let statusMenu = NSMenu()
    private var menuRateText: String?

    init(model: AppModel?) { self.model = model; super.init() }

    func applicationDidFinishLaunching(_ notification: Notification) {
        do {
            let store = try ProfileStore.applicationSupport()
            model = AppModel(session: EngineSession(store: store))
        } catch {
            let alert = NSAlert(error: error)
            alert.runModal()
            NSApp.terminate(nil)
            return
        }
        UserDefaults.standard.register(defaults: [Defaults.showMenuSpeed: true])
        model.onChange = { [weak self] in self?.update() }
        windowController = FastwayWindow(model: model, onImport: { [weak self] in self?.importProfile() },
                                         onSpeed: { [weak self] in self?.setShowSpeed($0) })
        configureMenus()
        model.startObserving(connectOnLaunch: CommandLine.arguments.dropFirst().elementsEqual(["--connect"]))
        showWindow()
    }

    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows: Bool) -> Bool {
        showWindow()
        return true
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { false }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        guard let model else { return .terminateNow }
        if !model.connection.canInterrupt || model.profileBusy { return .terminateCancel }
        do {
            try model.finishForQuit()
            return .terminateNow
        } catch {
            NSAlert(error: error).runModal()
            return .terminateCancel
        }
    }

    private func configureMenus() {
        statusItem = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
        statusMenu.delegate = self
        statusMenu.autoenablesItems = false
        statusItem.menu = statusMenu
        let menu = NSMenu()
        let app = NSMenuItem()
        app.submenu = NSMenu(title: "Fastway")
        app.submenu?.addItem(item("设置…", #selector(showSettings), key: ","))
        app.submenu?.addItem(.separator())
        app.submenu?.addItem(item("退出 Fastway", #selector(quit), key: "q"))
        menu.addItem(app)
        let edit = NSMenuItem()
        let actions = NSMenu(title: "编辑")
        edit.submenu = actions
        actions.addItem(item("撤销", Selector(("undo:")), key: "z", targeted: false))
        let redo = item("重做", Selector(("redo:")), key: "z", targeted: false)
        redo.keyEquivalentModifierMask = [.shift, .command]
        actions.addItem(redo)
        actions.addItem(.separator())
        for (title, action, key) in [("剪切", #selector(NSText.cut(_:)), "x"), ("复制", #selector(NSText.copy(_:)), "c"),
                                     ("粘贴", #selector(NSText.paste(_:)), "v"), ("全选", #selector(NSText.selectAll(_:)), "a")] {
            actions.addItem(item(title, action, key: key, targeted: false))
        }
        actions.addItem(.separator())
        actions.addItem(item("查找", #selector(focusSearch), key: "f"))
        menu.addItem(edit)

        let navigate = NSMenuItem()
        navigate.submenu = NSMenu(title: "前往")
        for page in Page.allCases {
            let row = item(page.menuTitle, #selector(showPage(_:)), value: page.rawValue,
                           key: page.shortcut)
            row.image = UIStyle.symbol(page.symbol)
            navigate.submenu?.addItem(row)
        }
        menu.addItem(navigate)
        let window = NSMenuItem()
        window.submenu = NSMenu(title: "窗口")
        window.submenu?.addItem(item("显示主窗口", #selector(showMainWindow), key: "0"))
        window.submenu?.addItem(item("关闭窗口", #selector(NSWindow.performClose(_:)), key: "w", targeted: false))
        menu.addItem(window)
        NSApp.mainMenu = menu
    }

    private var companyTitle: String? {
        model.connection == .connected ? model.session.companyVPN?.status.displayTitle : nil
    }

    private func update() {
        if windowController?.window?.isVisible == true, windowController.window?.isMiniaturized == false { windowController.update() }
        let state = model.connection
        guard let button = statusItem?.button else { return }
        let title = ["Fastway", state.title, companyTitle].compactMap { $0 }.joined(separator: " · ")
        button.image = UIStyle.symbol(state.symbol, size: 14, description: title)
        let showsSpeed = UserDefaults.standard.bool(forKey: Defaults.showMenuSpeed) && state == .connected
        let rate = showsSpeed ? UIStyle.rate(model.speed.down, brief: true) : nil
        if rate != menuRateText {
            menuRateText = rate
            button.imagePosition = showsSpeed ? .imageLeading : .imageOnly
            button.attributedTitle = NSAttributedString(
                string: rate ?? "",
                attributes: [.font: NSFont.monospacedDigitSystemFont(ofSize: 11, weight: .medium)]
            )
        }
        button.toolTip = title
        button.setAccessibilityLabel(title)
    }

    func menuNeedsUpdate(_ menu: NSMenu) {
        guard menu === statusMenu else { return }
        populateStatusMenu(menu)
    }

    func populateStatusMenu(_ menu: NSMenu) {
        menu.autoenablesItems = false
        menu.removeAllItems()
        menu.addItem(item("显示主窗口", #selector(showMainWindow)))
        let state = model.connection
        let toggleTitle = state == .disconnected && model.session.requiresCleanup ? "恢复系统代理" : state.button
        menu.addItem(item(toggleTitle, #selector(toggleConnection(_:)), value: model.connectionActionID,
                          state: state == .connected, enabled: model.canToggleConnection))
        let tunnel = item(state == .switchingTransport ? "正在切换连接方式…" : "TUN 模式", #selector(toggleTunnel),
                          state: model.usesTunnel, enabled: model.canChangeTransport)
        tunnel.toolTip = model.transportSwitchHint
        menu.addItem(tunnel)
        menu.addItem(item("TUN 自动恢复", #selector(toggleTunnelRecovery), state: model.automaticallyRecoverTunnel))
        let events = model.session.store.tunnelEvents
        let history = item("TUN 事件记录", nil, enabled: !events.isEmpty)
        history.submenu = NSMenu(title: history.title)
        history.submenu?.autoenablesItems = false
        for record in events.reversed() {
            history.submenu?.addItem(item(record.title, nil, enabled: false))
        }
        menu.addItem(history)
        if model.importing {
            menu.addItem(item("取消导入", #selector(importProfile)))
        } else if model.profileName == nil && model.canChangeProfile {
            menu.addItem(item("导入配置…", #selector(importProfile)))
        }

        if state == .connected, let snapshot = model.snapshot {
            menu.addItem(.separator())
            if let standby = snapshot.standby, standby.state == .active {
                menu.addItem(item("旧订阅正在转发 \(standby.activeCount) 条连接", nil, enabled: false))
            }
            menu.addItem(item("出站模式", nil, enabled: false))
            for mode in RoutingMode.allCases {
                menu.addItem(item(mode.title, #selector(changeMode(_:)), value: mode.rawValue, state: snapshot.mode == mode))
            }
            if !snapshot.groups.isEmpty {
                menu.addItem(.separator())
                menu.addItem(item("策略组", nil, enabled: false))
                for group in snapshot.groups {
                    let section = item(group.name, nil)
                    section.toolTip = group.current
                    let submenu = NSMenu(title: group.name)
                    submenu.autoenablesItems = false
                    if group.allowsAutomatic {
                        submenu.addItem(item("自动选择", #selector(chooseNode(_:)), value: [group.name], state: group.fixed == nil))
                    }
                    let testing = model.isProbing(group.name)
                    submenu.addItem(item(testing ? "取消测延迟" : "批量测延迟", #selector(probeGroup(_:)), value: group.name,
                                         enabled: testing || !group.nodes.isEmpty))
                    if !group.nodes.isEmpty { submenu.addItem(.separator()) }
                    for node in group.nodes {
                        let duration = node.delay.map { "  ·  \($0) ms" } ?? ""
                        let row = item(NodeLabel(node.name).title + duration, #selector(chooseNode(_:)), value: [group.name, node.name],
                                       state: node.name == (group.fixed ?? group.current), enabled: node.available)
                        submenu.addItem(row)
                    }
                    section.submenu = submenu
                    menu.addItem(section)
                }
            }
        }

        menu.addItem(.separator())
        for page in Page.allCases {
            let title = switch page {
            case .settings: "设置…"
            case .company: companyTitle ?? page.menuTitle
            default: page.menuTitle
            }
            let row = item(title, #selector(showPage(_:)), value: page.rawValue)
            row.image = UIStyle.symbol(page.symbol)
            menu.addItem(row)
        }
        menu.addItem(item("订阅地址…", #selector(editSubscription),
                          enabled: model.canChangeProfile && model.catalog?.standbyUntil == nil))
        menu.addItem(item("显示实时速率", #selector(toggleSpeed), state: UserDefaults.standard.bool(forKey: Defaults.showMenuSpeed)))
        menu.addItem(item("复制终端代理命令", #selector(copyShell), enabled: model.snapshot != nil))
        menu.addItem(.separator())
        menu.addItem(item("退出 Fastway", #selector(quit)))
    }

    private func item(_ title: String, _ action: Selector?, value: Any? = nil, state: Bool = false,
                      enabled: Bool = true, key: String = "", targeted: Bool = true) -> NSMenuItem {
        let item = NSMenuItem(title: title, action: action, keyEquivalent: key)
        item.target = targeted ? self : nil
        item.representedObject = value
        item.state = state ? .on : .off
        item.isEnabled = enabled
        return item
    }

    private func showWindow() {
        windowController.present()
    }

    @objc private func showMainWindow() { showWindow() }
    @objc private func showPage(_ item: NSMenuItem) {
        guard let index = item.representedObject as? Int, let page = Page(rawValue: index) else { return }
        windowController.activate(page)
        showWindow()
    }

    @objc private func focusSearch() { windowController.focusSearch() }
    @objc private func showSettings() { windowController.activate(.settings); showWindow() }
    @objc private func toggleConnection(_ item: NSMenuItem) {
        guard item.representedObject as? Int == model.connectionActionID else { return }
        model.toggleConnection()
    }
    @objc private func toggleTunnelRecovery() { model.automaticallyRecoverTunnel.toggle() }
    @objc private func toggleTunnel() { model.setTunnelEnabled(!model.usesTunnel) }

    @objc private func quit() { NSApp.terminate(nil) }
    @objc private func toggleSpeed() { setShowSpeed(!UserDefaults.standard.bool(forKey: Defaults.showMenuSpeed)) }

    private func setShowSpeed(_ enabled: Bool) {
        UserDefaults.standard.set(enabled, forKey: Defaults.showMenuSpeed)
        update()
    }

    @objc private func changeMode(_ item: NSMenuItem) {
        if let raw = item.representedObject as? String, let mode = RoutingMode(rawValue: raw) {
            model.setMode(mode)
        }
    }

    @objc private func chooseNode(_ item: NSMenuItem) {
        guard let values = item.representedObject as? [String], let group = values.first else { return }
        model.choose(values.dropFirst().first, group: group)
    }

    @objc private func probeGroup(_ item: NSMenuItem) {
        if let group = item.representedObject as? String { model.probe(group: group) }
    }

    @objc private func copyShell() {
        guard let port = model.snapshot?.proxyPort else { return }
        let host = "127.0.0.1:\(port)"
        let command = "export http_proxy=http://\(host) https_proxy=http://\(host) all_proxy=socks5h://\(host)"
        UIStyle.copy(command)
    }

    @objc private func editSubscription() {
        windowController.activate(.settings)
        showWindow()
        windowController.focusSubscription()
    }

    @objc private func importProfile() {
        if model.importing {
            model.cancelImport()
            return
        }
        guard model.canChangeProfile, openPanel == nil, let window = windowController.window else { return }
        showWindow()
        let panel = NSOpenPanel()
        panel.title = "导入代理配置"
        panel.prompt = "导入"
        panel.allowedContentTypes = [UTType(filenameExtension: "yaml"), UTType(filenameExtension: "yml"), .json].compactMap { $0 }
        let useScript = Self.scriptOption()
        panel.accessoryView = useScript
        panel.isAccessoryViewDisclosed = true
        openPanel = panel
        panel.beginSheetModal(for: window) { [weak self, weak panel] result in
            guard let self else { return }
            let url = panel?.url
            openPanel = nil
            guard result == .OK, let url else { return }
            if useScript.state == .on {
                chooseScript(for: url, in: window)
            } else {
                validateImport(url, script: nil)
            }
        }
    }

    static func scriptOption() -> NSButton {
        let option = NSButton(checkboxWithTitle: "选择本地 Clash Verge 脚本（仅本次导入）", target: nil, action: nil)
        option.sizeToFit()
        return option
    }

    private func chooseScript(for url: URL, in window: NSWindow) {
        let panel = NSOpenPanel()
        panel.title = "选择可信的本地 JavaScript"
        panel.message = "脚本可读取配置中的密码和订阅地址。仅允许更改分流规则和策略组。请仅运行已检查的 .js 文件。不会下载远程脚本。"
        panel.prompt = "运行并预览"
        panel.allowedContentTypes = [.javaScript]
        openPanel = panel
        panel.beginSheetModal(for: window) { [weak self, weak panel] result in
            guard let self else { return }
            let script = panel?.url
            openPanel = nil
            guard result == .OK, let script else { return }
            validateImport(url, script: script)
        }
    }

    private func validateImport(_ url: URL, script: URL?) {
        model.importProfile(url, script: script) { preview in
            guard script != nil || !preview.warnings.isEmpty else { return true }
            return Self.confirmation(preview, scripted: script != nil).runModal() == .alertFirstButtonReturn
        } onFailure: { message in
            let alert = NSAlert()
            alert.messageText = "请检查配置"
            alert.informativeText = message
            alert.runModal()
        }
    }

    static func confirmation(_ preview: ImportPreview, scripted: Bool) -> NSAlert {
        let alert = NSAlert()
        alert.messageText = scripted ? "导入脚本生成的配置？" : "检查配置兼容性"
        var details = "本地配置含 \(preview.proxies) 个节点、\(preview.groups) 个策略组、\(preview.rules) 条规则（未下载订阅）。"
        if scripted {
            details += "\n将保存本次运行的结果。连接和刷新订阅时不会再次运行脚本。"
        }
        if !preview.warnings.isEmpty {
            details += "\n\n" + preview.warnings.joined(separator: "\n")
        }
        alert.informativeText = details
        alert.addButton(withTitle: "导入")
        alert.addButton(withTitle: "取消")
        return alert
    }
}
