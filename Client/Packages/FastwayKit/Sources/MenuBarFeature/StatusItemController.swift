public import AppKit
import Observation
import DesignSystem
import Domain
public import Session

public struct MenuBarPage {
    let title: String
    let symbol: String
    let isCompanyVPN: Bool
    let open: () -> Void

    public init(title: String, symbol: String, isCompanyVPN: Bool, open: @escaping () -> Void) {
        self.title = title
        self.symbol = symbol
        self.isCompanyVPN = isCompanyVPN
        self.open = open
    }
}

public enum SubscriptionCommand {
    case add, edit

    public init?(session: SessionStore) {
        if session.canAddSubscription {
            self = .add
        } else if session.canEditProfile, !session.usesStandbyProfile, session.onlySubscription != nil {
            self = .edit
        } else {
            return nil
        }
    }
}

public struct MenuBarActions {
    let pages: [MenuBarPage]
    let companyTitle: () -> String?
    let openMain: () -> Void
    let openNodes: (String) -> Void
    let openSettings: () -> Void
    let openSubscriptions: () -> Void
    let addSubscription: () -> Void
    let importProfile: () -> Void
    let showUpdate: () -> Void

    public init(
        openMain: @escaping () -> Void, pages: [MenuBarPage], companyTitle: @escaping () -> String?,
        openNodes: @escaping (String) -> Void, openSettings: @escaping () -> Void,
        openSubscriptions: @escaping () -> Void, addSubscription: @escaping () -> Void, importProfile: @escaping () -> Void,
        showUpdate: @escaping () -> Void
    ) {
        self.openMain = openMain
        self.pages = pages
        self.companyTitle = companyTitle
        self.openNodes = openNodes
        self.openSettings = openSettings
        self.openSubscriptions = openSubscriptions
        self.addSubscription = addSubscription
        self.importProfile = importProfile
        self.showUpdate = showUpdate
    }
}

public final class StatusItemController: NSObject, NSMenuDelegate {
    private let session: SessionStore
    private let preferences: Preferences
    private let updates: UpdateStore
    private let actions: MenuBarActions
    private var item: NSStatusItem?
    private var appearance: Appearance?

    private struct Appearance: Equatable {
        let isConnected: Bool
        let isChanging: Bool
        let rate: ScaledQuantity?
    }

    public init(session: SessionStore, preferences: Preferences, updates: UpdateStore, actions: MenuBarActions) {
        self.session = session
        self.preferences = preferences
        self.updates = updates
        self.actions = actions
        super.init()
        observe()
    }

    private func observe() {
        withObservationTracking { update() } onChange: { [weak self] in
            Task { @MainActor in self?.observe() }
        }
    }

    private var companyTitle: String? {
        session.phase == .connected ? actions.companyTitle() : nil
    }

    private func update() {
        guard preferences.displaysMenuBarItem else {
            if let item { NSStatusBar.system.removeStatusItem(item) }
            item = nil
            return
        }
        let item = item ?? makeItem()
        self.item = item
        guard let button = item.button else { return }
        let phase = session.phase
        let next = Appearance(
            isConnected: phase.isOnline, isChanging: phase.isChanging,
            rate: preferences.showsMenuBarRate && phase.isOnline ? .rate(session.traffic.download) : nil
        )
        if next != appearance {
            appearance = next
            button.imagePosition = .imageOnly
            button.image = if let rate = next.rate {
                MenuBarGlyph.image(isConnected: next.isConnected, isChanging: next.isChanging, rate: rate)
            } else {
                MenuBarGlyph.image(isConnected: next.isConnected, isChanging: next.isChanging)
            }
        }
        let title = ["Fastway", session.connectionTitle, companyTitle].compactMap(\.self).joined(separator: ", ")
        if button.toolTip != title { button.toolTip = title }
        let label = [title, next.rate?.text].compactMap(\.self).joined(separator: ", ")
        if button.accessibilityLabel() != label { button.setAccessibilityLabel(label) }
    }

    private func makeItem() -> NSStatusItem {
        let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
        appearance = nil
        let menu = NSMenu()
        menu.delegate = self
        menu.autoenablesItems = false
        item.menu = menu
        return item
    }

    public func menuNeedsUpdate(_ menu: NSMenu) { populate(menu) }

    public func populate(_ menu: NSMenu) {
        menu.removeAllItems()
        addConnection(to: menu)
        addTransport(to: menu)
        addTunnelHistory(to: menu)
        addRouting(to: menu)
        addGroups(to: menu)
        menu.addItem(.separator())
        menu.addItem(menuItem(tr("Open Fastway"), action: actions.openMain))
        for page in actions.pages {
            let title = page.isCompanyVPN ? companyTitle ?? page.title : page.title
            let item = menuItem(title, action: page.open)
            item.image = NSImage(systemSymbolName: page.symbol, accessibilityDescription: nil)
            menu.addItem(item)
        }
        if let release = updates.available {
            menu.addItem(menuItem(tr("Update to \(release.version.description)…"), action: actions.showUpdate))
        }
        menu.addItem(menuItem(tr("Settings…"), key: ",", action: actions.openSettings))
        if session.hasProfile {
            menu.addItem(menuItem(tr("Manage Subscriptions…"), action: actions.openSubscriptions))
        }
        menu.addItem(menuItem(tr("Show Download Speed"), isOn: preferences.showsMenuBarRate) { [preferences] in
            preferences.showsMenuBarRate.toggle()
        })
        menu.addItem(menuItem(tr("Copy Terminal Proxy Command"), isEnabled: session.proxyPort != nil) { [session] in
            if let port = session.proxyPort { Pasteboard.copy(ShellCommand.proxy(port: port)) }
        })
        menu.addItem(.separator())
        menu.addItem(menuItem(tr("Quit Fastway"), key: "q") { NSApp.terminate(nil) })
    }

    private func addConnection(to menu: NSMenu) {
        let phase = session.phase
        let status = if phase == .connected, session.standby?.state != .active, let start = session.connectedSince {
            tr("Connected, \(DurationText.since(start, now: Date()))")
        } else {
            session.connectionTitle
        }
        menu.addItem(.sectionHeader(title: status))
        if phase == .recoveringTunnel {
            menu.addItem(menuItem(session.recoveryProgress, isEnabled: false) {})
            if let fault = session.recoveryFault { menu.addItem(menuItem(fault.message, isEnabled: false) {}) }
            menu.addItem(menuItem(ConnectionPhase.recoveryWarning, isEnabled: false) {})
        }
        if session.isImporting {
            menu.addItem(menuItem(tr("Cancel Import")) { [session] in session.cancelImport() })
        } else {
            menu.addItem(menuItem(tr("Import Configuration…"), isEnabled: session.canEditProfile, action: actions.importProfile))
        }
        if session.hasProfile || phase == .needsRecovery {
            menu.addItem(Self.connectionItem(session: session))
        } else {
            menu.addItem(menuItem(tr("Add Subscription…"), isEnabled: session.canAddSubscription, action: actions.addSubscription))
        }
        if let standby = session.standby, standby.state == .active {
            menu.addItem(menuItem(tr("Standby connections: \(standby.activeCount)"), isEnabled: false) {})
        }
    }

    public static func connectionItem(session: SessionStore) -> NSMenuItem {
        let phase = session.phase
        let started = session.connectedSince
        return menuItem(session.connectionActionTitle, isOn: phase == .connected, isEnabled: session.canToggleConnection) {
            guard session.canToggleConnection, session.connectedSince == started,
                  session.phase == phase || (phase == .connected && session.phase == .recoveringTunnel) else { return }
            session.toggleConnection()
        }
    }

    private func addTransport(to menu: NSMenu) {
        guard session.hasProfile, session.phase != .needsRecovery else { return }
        menu.addItem(.separator())
        menu.addItem(.sectionHeader(title: tr("Connection Method")))
        for transport in Transport.allCases {
            menu.addItem(menuItem(
                transport.title, isOn: session.transport == transport, isEnabled: session.canChangeTransport
            ) { [session] in session.setTransport(transport) })
        }
        menu.addItem(menuItem(
            tr("Automatically Recover TUN"), isOn: session.automaticallyRecoverTunnel,
            isEnabled: session.canChangeTransport || session.phase == .recoveringTunnel
        ) { [session] in session.automaticallyRecoverTunnel.toggle() })
    }

    private func addTunnelHistory(to menu: NSMenu) {
        let events = session.tunnelLog
        let title = tr("TUN History")
        let item = NSMenuItem(title: title, action: nil, keyEquivalent: "")
        item.isEnabled = !events.isEmpty
        let history = NSMenu(title: title)
        history.autoenablesItems = false
        for event in events {
            let time = DateFormatter.localizedString(from: event.date, dateStyle: .short, timeStyle: .medium)
            let row = menuItem("\(time)  \(event.title)", isEnabled: false) {}
            row.toolTip = event.reason
            history.addItem(row)
        }
        item.submenu = history
        menu.addItem(item)
    }

    private func addRouting(to menu: NSMenu) {
        guard session.phase == .connected else { return }
        menu.addItem(.separator())
        menu.addItem(.sectionHeader(title: tr("Routing Mode")))
        for mode in RoutingMode.allCases {
            menu.addItem(menuItem(mode.title, isOn: session.mode == mode) { [session] in session.setMode(mode) })
        }
    }

    private func addGroups(to menu: NSMenu) {
        guard session.phase == .connected, !session.catalog.groups.isEmpty else { return }
        menu.addItem(.separator())
        menu.addItem(.sectionHeader(title: tr("Groups")))
        for group in session.catalog.groups { menu.addItem(groupItem(group)) }
    }

    private func groupItem(_ group: ProxyGroup) -> NSMenuItem {
        let root = NSMenuItem(title: group.name, action: nil, keyEquivalent: "")
        let current = group.currentNode?.label.name ?? group.current
        root.subtitle = current
        let menu = NSMenu(title: group.name)
        menu.autoenablesItems = false
        if group.allowsAutomatic {
            menu.addItem(menuItem(tr("Choose Automatically"), isOn: group.pinned == nil) { [session] in
                session.select(node: nil, in: group.name)
            })
        }
        if session.measurements[group.name] == nil {
            menu.addItem(menuItem(tr("Test All"), isEnabled: !group.nodes.isEmpty) { [session] in session.measure(group: group.name) })
        } else {
            menu.addItem(menuItem(tr("Stop Testing")) { [session] in session.cancelMeasurement(group: group.name) })
        }
        if !group.nodes.isEmpty {
            menu.addItem(.separator())
            menu.addItem(.sectionHeader(title: tr("Nodes")))
        }
        let sorted = group.nodes.sorted { $0.latencyOrder < $1.latencyOrder }
        let shown = sorted.prefix(30)
        for node in shown { menu.addItem(nodeItem(node, in: group)) }
        if let current = group.currentNode, !shown.contains(current) { menu.addItem(nodeItem(current, in: group)) }
        let remaining = sorted.dropFirst(shown.count).filter { $0.name != group.current }
        if !remaining.isEmpty {
            let more = NSMenuItem(title: tr("More Nodes"), action: nil, keyEquivalent: "")
            let submenu = NSMenu(title: more.title)
            submenu.autoenablesItems = false
            let loader = NodeMenuLoader { [weak self] menu in
                guard let self else { return }
                for node in remaining { menu.addItem(nodeItem(node, in: group)) }
            }
            more.representedObject = loader
            submenu.delegate = loader
            more.submenu = submenu
            menu.addItem(more)
        }
        menu.addItem(.separator())
        menu.addItem(menuItem(tr("Show All in Nodes")) { [actions] in actions.openNodes(group.name) })
        root.submenu = menu
        return root
    }

    private func nodeItem(_ node: ProxyNode, in group: ProxyGroup) -> NSMenuItem {
        let title = [node.label.region, node.label.name].compactMap(\.self).joined(separator: "  ")
        let isOn = node.name == (group.pinned ?? (group.selection == .manual ? group.current : nil))
        let item = menuItem(title, isOn: isOn, isEnabled: node.isAvailable) { [session] in
            session.select(node: node.name, in: group.name)
        }
        if let value = node.milliseconds {
            item.badge = NSMenuItemBadge(string: "\(value) ms")
            item.image = MenuLatencyImage.image(milliseconds: value)
            if #available(macOS 27, *) { item.preferredImageVisibility = .visible }
        } else if node.latency == .timedOut {
            item.badge = NSMenuItemBadge(string: tr("Timed Out"))
        }
        return item
    }
}

private final class NodeMenuLoader: NSObject, NSMenuDelegate {
    let populate: (NSMenu) -> Void

    init(_ populate: @escaping (NSMenu) -> Void) { self.populate = populate }

    func menuNeedsUpdate(_ menu: NSMenu) {
        if menu.numberOfItems == 0 { populate(menu) }
    }
}

private final class MenuAction: NSObject {
    private let handler: () -> Void

    init(_ handler: @escaping () -> Void) { self.handler = handler }

    @objc func run() { handler() }
}

private func menuItem(
    _ title: String, key: String = "", isOn: Bool = false, isEnabled: Bool = true, action handler: @escaping () -> Void
) -> NSMenuItem {
    let action = MenuAction(handler)
    let item = NSMenuItem(title: title, action: #selector(MenuAction.run), keyEquivalent: key)
    item.target = action
    item.representedObject = action
    item.state = isOn ? .on : .off
    item.isEnabled = isEnabled
    return item
}
