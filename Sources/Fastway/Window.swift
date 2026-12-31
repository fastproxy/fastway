import AppKit

@MainActor
enum Page: Int, CaseIterable {
    case connection, activity, nodes, rules, server, company, settings

    var shortcut: String {
        switch self {
        case .server: "6"
        case .company: "7"
        case .settings: "5"
        default: String(rawValue + 1)
        }
    }

    var title: String {
        switch self {
        case .connection: "连接"
        case .activity: "流量"
        case .nodes: "节点"
        case .rules: "规则"
        case .server: "服务器"
        case .company: "公司 VPN"
        case .settings: "设置"
        }
    }

    var menuTitle: String {
        switch self {
        case .connection: "连接概览"
        case .activity: "流量监测"
        case .nodes: "代理节点"
        case .rules: "分流规则"
        case .server: "私人服务器"
        case .company: "公司 VPN"
        case .settings: "设置"
        }
    }

    var symbol: String {
        switch self {
        case .connection: "power"
        case .activity: "chart.xyaxis.line"
        case .nodes: "server.rack"
        case .rules: "arrow.triangle.branch"
        case .server: "lock.shield"
        case .company: "building.2"
        case .settings: "gearshape"
        }
    }
}

@MainActor
final class FastwayWindow: NSWindowController, NSWindowDelegate {
    private let model: AppModel
    private let server = PrivateServerPage()
    private let company: CompanyVPNPage
    private let overview: OverviewPage
    private let activity: ActivityPage
    private let nodes: NodesPage
    private let rules: RulesPage
    private let settings: SettingsPage
    private let sidebar: Sidebar
    private let content = NSViewController()
    private let split = NSSplitViewController()
    private var selectedPage: Page?

    init(model: AppModel, onImport: @escaping () -> Void, onSpeed: @escaping (Bool) -> Void) {
        self.model = model
        overview = OverviewPage(model: model)
        company = CompanyVPNPage(model: model)
        activity = ActivityPage(model: model)
        nodes = NodesPage(model: model)
        rules = RulesPage(model: model)
        settings = SettingsPage(model: model)
        sidebar = Sidebar(model: model)
        content.view = Surface(UIStyle.surface)
        super.init(window: NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 1024, height: 744),
            styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView], backing: .buffered, defer: false
        ))
        overview.onActivity = { [weak self] in self?.activate(.activity) }
        overview.onPrivateServer = { [weak self] in self?.activate(.server) }
        server.onOverview = { [weak self] in self?.activate(.connection) }
        overview.onManageNodes = { [weak self] group in
            self?.activate(.nodes)
            self?.nodes.focus(group: group)
        }
        server.onManageNodes = overview.onManageNodes
        overview.onSettings = { [weak self] in self?.activate(.settings) }
        overview.onImport = onImport
        nodes.onOverview = { [weak self] in self?.activate(.connection) }
        rules.onOverview = { [weak self] in self?.activate(.connection) }
        activity.onOverview = { [weak self] in self?.activate(.connection) }
        settings.onImport = onImport
        settings.onSpeedChange = onSpeed
        sidebar.onSelect = { [weak self] in self?.activate($0) }

        guard let window else { return }
        window.titleVisibility = .hidden
        window.titlebarAppearsTransparent = true
        window.titlebarSeparatorStyle = .none
        let sidebarItem = NSSplitViewItem(viewController: sidebar)
        let width = Sidebar.width(for: window)
        sidebarItem.minimumThickness = width
        sidebarItem.maximumThickness = width
        sidebarItem.canCollapse = false
        sidebarItem.holdingPriority = .defaultHigh
        split.addSplitViewItem(sidebarItem)
        split.addSplitViewItem(NSSplitViewItem(viewController: content))
        split.splitView.dividerStyle = .thin

        window.contentViewController = split
        window.minSize = NSSize(width: 888, height: 640)
        window.delegate = self
        window.isReleasedWhenClosed = false
        window.title = "Fastway"
        window.isMovableByWindowBackground = true
        window.setContentSize(NSSize(width: 1024, height: 744))
        if !window.setFrameUsingName("Fastway.Main") { window.center() }
        window.setFrameAutosaveName("Fastway.Main")
        activate(.connection)
        window.contentView?.layoutSubtreeIfNeeded()
    }

    required init?(coder: NSCoder) { nil }

    func present() {
        update()
        NSApp.setActivationPolicy(.regular)
        showWindow(nil)
        window?.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
    }

    func windowWillMiniaturize(_ notification: Notification) {
        settings.concealSubscription()
        company.clearPasswords()
    }
    func windowDidDeminiaturize(_ notification: Notification) { update() }

    func windowWillClose(_ notification: Notification) {
        settings.concealSubscription()
        company.clearPasswords()
        NSApp.setActivationPolicy(.accessory)
    }

    func activate(_ page: Page) {
        guard page != selectedPage else { return }
        if selectedPage == .settings { settings.concealSubscription() }
        if selectedPage == .company { company.clearPasswords() }
        selectedPage = page
        if page == .server, model.connection == .connected { model.privateServer?.refresh(force: true) }
        sidebar.select(page)
        for existing in content.children {
            existing.view.removeFromSuperview()
            existing.removeFromParent()
        }
        let controller: NSViewController
        switch page {
        case .connection: controller = overview
        case .activity: controller = activity
        case .nodes: controller = nodes
        case .rules: controller = rules
        case .server: controller = server
        case .company: controller = company
        case .settings: controller = settings
        }
        content.addChild(controller)
        UIStyle.pin(controller.view, in: content.view, horizontal: 0, vertical: 0)
        window?.title = "Fastway · \(page.title)"
        update()
    }

    func focusSearch() {
        switch selectedPage {
        case .nodes: nodes.focusSearch()
        case .rules: rules.focusSearch()
        default: break
        }
    }

    func focusSubscription() { settings.focusSubscription() }

    func update() {
        if model.connection == .connected, selectedPage == .connection || selectedPage == .server || selectedPage == .nodes {
            model.privateServer?.refresh()
        }
        switch selectedPage {
        case .connection: overview.update()
        case .activity: activity.update()
        case .nodes: nodes.update()
        case .rules: rules.update()
        case .server: server.update(server: model.privateServer, connection: model.connection, snapshot: model.snapshot)
        case .company: company.update()
        case .settings: settings.update()
        case nil: break
        }
        sidebar.update()
    }

}

@MainActor
private final class Sidebar: NSViewController, NSTableViewDelegate, NSTableViewDataSource {
    // AppKit repositions title-bar controls after changing a title and
    // entering full screen. Size the rail around their native center instead
    // of moving the buttons and fighting the system on every layout pass.
    static func width(for window: NSWindow) -> CGFloat {
        let types: [NSWindow.ButtonType] = [.closeButton, .miniaturizeButton, .zoomButton]
        let buttons = types.compactMap { window.standardWindowButton($0) }
        guard buttons.count == types.count else { return 78 }
        let group = buttons.reduce(NSRect.null) { $0.union($1.convert($1.bounds, to: nil)) }
        let width = (2 * group.midX).rounded()
        return (66...96).contains(width) ? width : 78
    }
    private let table = NSTableView()
    private let connection = UIStyle.label(size: 11, weight: .medium)
    private let indicator = Surface(UIStyle.faint, radius: 3.5)
    private let model: AppModel
    private var programmatic = false
    var onSelect: ((Page) -> Void)?

    init(model: AppModel) { self.model = model; super.init(nibName: nil, bundle: nil) }
    required init?(coder: NSCoder) { nil }

    override func loadView() {
        view = Surface(UIStyle.sidebar)
        let logo = UIStyle.icon("bolt.fill", size: 25)
        let brand = UIStyle.stack([logo, UIStyle.label("Fastway", size: 13, weight: .bold)],
                                  spacing: 9, alignment: .centerX)
        view.addSubview(brand)
        let column = NSTableColumn(identifier: .init("navigation"))
        column.minWidth = 50
        column.width = 78
        column.resizingMask = .autoresizingMask
        table.addTableColumn(column)
        table.headerView = nil
        table.style = .plain
        table.selectionHighlightStyle = .regular
        table.backgroundColor = .clear
        table.autoresizingMask = [.width]
        table.columnAutoresizingStyle = .lastColumnOnlyAutoresizingStyle
        table.intercellSpacing = .zero
        table.rowHeight = 60
        table.allowsEmptySelection = false
        table.dataSource = self
        table.delegate = self
        table.setAccessibilityLabel("Fastway 导航")
        let scroll = NSScrollView()
        scroll.drawsBackground = false
        scroll.automaticallyAdjustsContentInsets = false
        scroll.documentView = table
        scroll.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(scroll)
        let status = UIStyle.row([indicator, connection], spacing: 6)
        view.addSubview(status)
        connection.toolTip = "关闭窗口后仍在菜单栏运行"
        NSLayoutConstraint.activate([
            brand.topAnchor.constraint(equalTo: view.topAnchor, constant: 58),
            brand.centerXAnchor.constraint(equalTo: view.centerXAnchor),
            scroll.topAnchor.constraint(equalTo: brand.bottomAnchor, constant: 32),
            scroll.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            scroll.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            scroll.heightAnchor.constraint(equalToConstant: CGFloat(Page.allCases.count) * table.rowHeight),
            indicator.widthAnchor.constraint(equalToConstant: 7),
            indicator.heightAnchor.constraint(equalToConstant: 7),
            status.centerXAnchor.constraint(equalTo: view.centerXAnchor),
            status.bottomAnchor.constraint(equalTo: view.bottomAnchor, constant: -26)
        ])
        update()
    }

    func update() {
        guard isViewLoaded else { return }
        let state = model.connection
        let color = state.changing ? UIStyle.warning : state == .connected ? UIStyle.green : UIStyle.faint
        if connection.accessibilityLabel() != state.title {
            connection.stringValue = state == .recovering ? "恢复中" : state.changing ? String(state.button.prefix(3)) : state.title
            connection.setAccessibilityLabel(state.title)
            connection.textColor = color
            indicator.fill = color
        }
    }

    func select(_ page: Page) {
        _ = view
        guard table.selectedRow != page.rawValue else { return }
        programmatic = true
        table.selectRowIndexes(IndexSet(integer: page.rawValue), byExtendingSelection: false)
        programmatic = false
    }

    func numberOfRows(in tableView: NSTableView) -> Int { Page.allCases.count }

    func tableViewSelectionDidChange(_ notification: Notification) {
        if !programmatic, let page = Page(rawValue: table.selectedRow) { onSelect?(page) }
    }

    func tableView(_ tableView: NSTableView, rowViewForRow row: Int) -> NSTableRowView? {
        NavigationRow()
    }

    func tableView(_ tableView: NSTableView, viewFor column: NSTableColumn?, row: Int) -> NSView? {
        let page = Page.allCases[row]
        let image = UIStyle.icon(page.symbol, size: 18)
        let label = UIStyle.label(page.title, size: 12, weight: .medium)
        let cell = NSTableCellView()
        cell.textField = label
        cell.imageView = image
        cell.toolTip = "\(page.menuTitle)  ⌘\(page.shortcut)"
        let stack = UIStyle.stack([image, label], spacing: 5, alignment: .centerX)
        cell.addSubview(stack)
        NSLayoutConstraint.activate([
            image.widthAnchor.constraint(equalToConstant: 24),
            image.heightAnchor.constraint(equalToConstant: 24),
            stack.centerXAnchor.constraint(equalTo: cell.centerXAnchor),
            stack.centerYAnchor.constraint(equalTo: cell.centerYAnchor)
        ])
        return cell
    }
}

@MainActor
private final class NavigationRow: NSTableRowView {
    override var interiorBackgroundStyle: NSView.BackgroundStyle { .normal }

    override var isSelected: Bool { didSet { updateTint() } }
    override func didAddSubview(_ subview: NSView) {
        super.didAddSubview(subview)
        updateTint()
    }
    private func updateTint() {
        guard let cell = subviews.compactMap({ $0 as? NSTableCellView }).first else { return }
        let color = isSelected ? UIStyle.green : UIStyle.muted
        cell.imageView?.contentTintColor = color
        cell.textField?.textColor = color
        cell.textField?.font = .systemFont(ofSize: 12, weight: isSelected ? .bold : .medium)
    }

    override func drawSelection(in dirtyRect: NSRect) {
        UIStyle.green.setFill()
        let marker = NSRect(x: 0, y: bounds.midY - 17, width: 3.5, height: 34)
        NSBezierPath(roundedRect: marker, xRadius: 2, yRadius: 2).fill()
    }
}
