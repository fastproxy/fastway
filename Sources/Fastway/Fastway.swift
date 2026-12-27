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
        if model.connection.changing || model.profileBusy { return .terminateCancel }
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
                           key: String(page.rawValue + 1))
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

    private func update() {
        if windowController?.window?.isVisible == true, windowController.window?.isMiniaturized == false { windowController.update() }
        let state = model.connection
        guard let button = statusItem?.button else { return }
        button.image = UIStyle.symbol(state.symbol, size: 14, description: "Fastway · \(state.title)")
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
        button.toolTip = "Fastway · \(state.title)"
        button.setAccessibilityLabel("Fastway · \(state.title)")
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
        menu.addItem(item(toggleTitle, #selector(toggleConnection), state: state == .connected, enabled: model.canToggleConnection))
        menu.addItem(item(state == .switchingTransport ? "正在切换连接方式…" : "TUN 模式", #selector(toggleTunnel),
                          state: model.usesTunnel, enabled: model.canChangeTransport))
        if model.profileName == nil && model.canChangeProfile {
            menu.addItem(item("导入配置…", #selector(importProfile)))
        }

        if let snapshot = model.snapshot {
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
                    submenu.addItem(item(testing ? "取消测速" : "全部测速", #selector(probeGroup(_:)), value: group.name,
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
            let row = item(page == .settings ? "设置…" : page.menuTitle, #selector(showPage(_:)), value: page.rawValue)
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
    @objc private func toggleConnection() { model.toggleConnection() }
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
        guard model.canChangeProfile, openPanel == nil else { return }
        showWindow()
        let panel = NSOpenPanel()
        panel.title = "导入代理配置"
        panel.prompt = "导入"
        panel.canChooseDirectories = false
        panel.allowsMultipleSelection = false
        panel.allowedContentTypes = [UTType(filenameExtension: "yaml"), UTType(filenameExtension: "yml"), .json].compactMap { $0 }
        openPanel = panel
        guard let window = windowController.window else { return }
        panel.beginSheetModal(for: window) { [weak self, weak panel] result in
            guard let self else { return }
            openPanel = nil
            if result == .OK, let url = panel?.url {
                model.importProfile(url)
            }
        }
    }
}
