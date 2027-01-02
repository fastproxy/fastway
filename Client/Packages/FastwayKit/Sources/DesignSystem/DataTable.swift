import SwiftUI

struct DataBehavior<Row> {
    var open: ((Row) -> Void)?
    var menu: (([Row]) -> [DataAction])?
    var copy: (([Row]) -> String)?
    var typeSelect: ((Row) -> String)?
}

struct DataTable<Row: Identifiable, Content: View>: NSViewRepresentable where Row.ID: Hashable {
    let rows: [Row]
    let selection: DataSelection<Row.ID>
    let behavior: DataBehavior<Row>
    let content: (Row) -> Content
    let widthChanged: (CGFloat) -> Void

    func makeCoordinator() -> DataTableCoordinator<Row, Content> { DataTableCoordinator(self) }

    func makeNSView(context: Context) -> NSScrollView {
        let table = DataTableView()
        table.addTableColumn(NSTableColumn(identifier: .init("row")))
        table.headerView = nil
        table.style = .plain
        table.backgroundColor = .clear
        table.gridStyleMask = []
        table.intercellSpacing = .zero
        table.rowHeight = DataListMetrics.rowHeight
        table.focusRingType = .none
        table.columnAutoresizingStyle = .uniformColumnAutoresizingStyle
        table.allowsMultipleSelection = if case .multiple = selection { true } else { false }
        table.dataSource = context.coordinator
        table.delegate = context.coordinator
        table.target = context.coordinator
        table.doubleAction = #selector(DataTableCoordinator<Row, Content>.openClicked)
        let menu = NSMenu()
        menu.autoenablesItems = false
        menu.delegate = context.coordinator
        table.menu = menu

        let scroll = NSScrollView()
        scroll.documentView = table
        scroll.drawsBackground = false
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        scroll.automaticallyAdjustsContentInsets = false
        scroll.contentInsets = NSEdgeInsets(top: 6, left: 0, bottom: 12, right: 0)
        context.coordinator.attach(table, in: scroll)
        return scroll
    }

    func updateNSView(_ scroll: NSScrollView, context: Context) { context.coordinator.update(self) }
}

final class DataTableCoordinator<Row: Identifiable, Content: View>: NSObject, NSTableViewDataSource, NSTableViewDelegate, NSMenuDelegate
where Row.ID: Hashable {
    private var parent: DataTable<Row, Content>
    private weak var table: DataTableView?
    private var positions: [Row.ID: Int]?
    private var isSynchronizing = false
    private var width: CGFloat = 0

    init(_ parent: DataTable<Row, Content>) {
        self.parent = parent
        super.init()
    }

    func attach(_ table: DataTableView, in scroll: NSScrollView) {
        self.table = table
        table.onOpen = { [weak self] in self?.openSelected() }
        table.canCopy = { [weak self] in self?.parent.behavior.copy != nil && self?.selectedRows.isEmpty == false }
        table.onCopy = { [weak self] in self?.copySelected() }
        table.onResize = { [weak self] in self?.report($0) }
        reload()
    }

    func update(_ next: DataTable<Row, Content>) {
        let changed = parent.rows.count != next.rows.count || !parent.rows.elementsEqual(next.rows) { $0.id == $1.id }
        parent = next
        if changed { reload() } else { refreshVisibleRows() }
        synchronizeSelection()
    }

    private func reload() {
        positions = nil
        isSynchronizing = true
        table?.reloadData()
        isSynchronizing = false
    }

    private func refreshVisibleRows() {
        guard let table else { return }
        let visible = table.rows(in: table.visibleRect)
        for index in visible.location..<max(visible.location, visible.upperBound) where parent.rows.indices.contains(index) {
            guard let cell = table.view(atColumn: 0, row: index, makeIfNecessary: false) as? DataCellView<Row, Content> else { continue }
            cell.rootView = root(parent.rows[index])
        }
    }

    private func synchronizeSelection() {
        guard let table else { return }
        let ids = parent.selection.ids
        if !ids.isEmpty, positions == nil {
            positions = Dictionary(parent.rows.enumerated().lazy.map { ($0.element.id, $0.offset) },
                                   uniquingKeysWith: { first, _ in first })
        }
        let wanted = IndexSet(ids.compactMap { positions?[$0] })
        guard wanted != table.selectedRowIndexes else { return }
        isSynchronizing = true
        table.selectRowIndexes(wanted, byExtendingSelection: false)
        isSynchronizing = false
    }

    private func root(_ row: Row) -> DataRowContent<Row, Content> { DataRowContent(row: row, content: parent.content) }

    private var selectedRows: [Row] { rows(at: table?.selectedRowIndexes ?? []) }

    private func rows(at indexes: IndexSet) -> [Row] {
        indexes.filter { parent.rows.indices.contains($0) }.map { parent.rows[$0] }
    }

    private func report(_ next: CGFloat) {
        guard next != width else { return }
        width = next
        Task { [weak self] in
            guard let self, width == next else { return }
            parent.widthChanged(next)
        }
    }

    private func openSelected() {
        guard selectedRows.count == 1 else { return }
        parent.behavior.open?(selectedRows[0])
    }

    private func copySelected() {
        guard let copy = parent.behavior.copy, !selectedRows.isEmpty else { return }
        Pasteboard.copy(copy(selectedRows))
    }

    @objc func openClicked() {
        guard let index = table?.clickedRow, parent.rows.indices.contains(index) else { return }
        parent.behavior.open?(parent.rows[index])
    }

    func numberOfRows(in tableView: NSTableView) -> Int { parent.rows.count }

    func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row index: Int) -> NSView? {
        guard parent.rows.indices.contains(index) else { return nil }
        let content = root(parent.rows[index])
        let identifier = NSUserInterfaceItemIdentifier("cell")
        if let cell = tableView.makeView(withIdentifier: identifier, owner: nil) as? DataCellView<Row, Content> {
            cell.rootView = content
            return cell
        }
        let cell = DataCellView(rootView: content)
        cell.sizingOptions = []
        cell.identifier = identifier
        return cell
    }

    func tableView(_ tableView: NSTableView, rowViewForRow row: Int) -> NSTableRowView? {
        let identifier = NSUserInterfaceItemIdentifier("background")
        if let view = tableView.makeView(withIdentifier: identifier, owner: nil) as? DataRowView {
            view.isHovered = false
            return view
        }
        let view = DataRowView()
        view.identifier = identifier
        return view
    }

    func tableView(_ tableView: NSTableView, shouldSelectRow row: Int) -> Bool {
        if case .none = parent.selection { false } else { true }
    }

    func tableViewSelectionDidChange(_ notification: Notification) {
        guard !isSynchronizing else { return }
        parent.selection.update(Set(selectedRows.map(\.id)))
    }

    func tableView(_ tableView: NSTableView, typeSelectStringFor tableColumn: NSTableColumn?, row: Int) -> String? {
        guard parent.rows.indices.contains(row) else { return nil }
        return parent.behavior.typeSelect?(parent.rows[row])
    }

    func menuNeedsUpdate(_ menu: NSMenu) {
        menu.removeAllItems()
        guard let table, table.clickedRow >= 0, let actions = parent.behavior.menu else { return }
        let isSelected = table.selectedRowIndexes.contains(table.clickedRow)
        for action in actions(rows(at: isSelected ? table.selectedRowIndexes : [table.clickedRow])) {
            guard let perform = action.perform else {
                menu.addItem(.separator())
                continue
            }
            let item = NSMenuItem(title: action.title, action: #selector(MenuTarget.run), keyEquivalent: "")
            let target = MenuTarget(perform)
            item.target = target
            item.representedObject = target
            item.isEnabled = action.isEnabled
            menu.addItem(item)
        }
    }
}

private final class MenuTarget: NSObject {
    private let perform: () -> Void

    init(_ perform: @escaping () -> Void) { self.perform = perform }

    @objc func run() { perform() }
}

struct DataRowContent<Row, Content: View>: View {
    let row: Row
    let content: (Row) -> Content

    var body: some View {
        content(row)
            .padding(.horizontal, DataListMetrics.inset)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .accessibilityElement(children: .combine)
    }
}

final class DataCellView<Row, Content: View>: NSHostingView<DataRowContent<Row, Content>> {}

final class DataTableView: NSTableView {
    var onOpen: () -> Void = {}
    var onCopy: () -> Void = {}
    var canCopy: () -> Bool = { false }
    var onResize: (CGFloat) -> Void = { _ in }
    private weak var hovered: DataRowView?

    override func setFrameSize(_ size: NSSize) {
        super.setFrameSize(size)
        onResize(size.width)
    }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        trackingAreas.filter { $0.owner === self && $0.userInfo?["hover"] != nil }.forEach(removeTrackingArea)
        addTrackingArea(NSTrackingArea(
            rect: .zero, options: [.mouseMoved, .mouseEnteredAndExited, .activeInKeyWindow, .inVisibleRect], owner: self,
            userInfo: ["hover": true]
        ))
        updateHover()
    }

    override func mouseMoved(with event: NSEvent) {
        super.mouseMoved(with: event)
        updateHover()
    }

    override func mouseExited(with event: NSEvent) {
        super.mouseExited(with: event)
        hovered?.isHovered = false
    }

    private func updateHover() {
        guard let window, window.isKeyWindow else { return }
        let point = convert(window.mouseLocationOutsideOfEventStream, from: nil)
        let index = visibleRect.contains(point) ? row(at: point) : -1
        let next = index < 0 ? nil : rowView(atRow: index, makeIfNecessary: false) as? DataRowView
        if hovered !== next { hovered?.isHovered = false }
        next?.isHovered = true
        hovered = next
    }

    override func becomeFirstResponder() -> Bool {
        let accepted = super.becomeFirstResponder()
        if accepted, NSApp.currentEvent?.type == .keyDown, selectedRow < 0, numberOfRows > 0 {
            selectRowIndexes([0], byExtendingSelection: false)
        }
        return accepted
    }

    override func keyDown(with event: NSEvent) {
        if ["\r", "\u{3}"].contains(event.charactersIgnoringModifiers ?? "") { onOpen() } else { super.keyDown(with: event) }
    }

    @objc func copy(_ sender: Any?) { onCopy() }

    override func validateUserInterfaceItem(_ item: any NSValidatedUserInterfaceItem) -> Bool {
        item.action == #selector(copy(_:)) ? canCopy() : super.validateUserInterfaceItem(item)
    }
}

final class DataRowView: NSTableRowView {
    var isHovered = false {
        didSet { if oldValue != isHovered { needsDisplay = true } }
    }

    override var interiorBackgroundStyle: NSView.BackgroundStyle { .normal }

    override func drawBackground(in dirtyRect: NSRect) {
        if isHovered && !isSelected { fill(Theme.hover) }
    }

    override func drawSelection(in dirtyRect: NSRect) {
        fill(isEmphasized ? Theme.selection : Theme.separator.opacity(0.55))
    }

    override func drawSeparator(in dirtyRect: NSRect) {}

    private func fill(_ color: Color) {
        NSColor(color).setFill()
        NSBezierPath(roundedRect: bounds, xRadius: Theme.Radius.control, yRadius: Theme.Radius.control).fill()
    }
}
