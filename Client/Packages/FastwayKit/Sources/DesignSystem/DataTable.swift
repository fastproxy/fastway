import SwiftUI

struct DataReveal<Row> {
    let isRevealed: (Row) -> Bool
    let perform: (Row, Bool) -> Void
}

struct DataBehavior<Row> {
    let cells: (Row) -> [DataCell]
    var open: ((Row) -> Void)?
    var click: ((Row) -> Void)?
    var reveal: DataReveal<Row>?
    var menu: (([Row]) -> [DataAction])?
    var copy: (([Row]) -> String)?
    var typeSelect: ((Row) -> String)?
    var facts: ((Row) -> [DataFact])?

    var hasDisclosure: Bool { reveal != nil || facts != nil }
}

final class DataTableLink {
    weak var table: NSTableView?

    var visibleRows: Range<Int> {
        guard let table, let range = Range(table.rows(in: table.visibleRect)) else { return 0..<0 }
        return range
    }
}

struct DataTable<Row: Identifiable>: NSViewRepresentable where Row.ID: Hashable {
    let rows: [Row]
    let grid: DataGrid
    let widths: DataColumnWidths
    let selection: DataSelection<Row.ID>
    let behavior: DataBehavior<Row>
    let search: String
    let scope: [AnyHashable?]
    let link: DataTableLink
    let widthChanged: (CGFloat) -> Void

    func makeCoordinator() -> DataTableCoordinator<Row> { DataTableCoordinator(self) }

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
        table.allowsMultipleSelection = selection.allowsMultiple
        table.dataSource = context.coordinator
        table.delegate = context.coordinator
        table.target = context.coordinator
        table.action = #selector(DataTableCoordinator<Row>.rowClicked)
        table.doubleAction = #selector(DataTableCoordinator<Row>.rowDoubleClicked)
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
        link.table = table
        context.coordinator.attach(table)
        return scroll
    }

    func updateNSView(_ scroll: NSScrollView, context: Context) { context.coordinator.update(self) }
}

final class DataTableCoordinator<Row: Identifiable>: NSObject, NSTableViewDataSource, NSTableViewDelegate, NSMenuDelegate
where Row.ID: Hashable {
    private var parent: DataTable<Row>
    private weak var table: DataTableView?
    private var knownPositions: [Row.ID: Int]?
    private var heights: [Row.ID: CGFloat] = [:]
    private var closing: Set<Row.ID> = []
    private var isSynchronizing = false
    private var width: CGFloat = 0
    private var pending: DataTable<Row>?

    init(_ parent: DataTable<Row>) {
        self.parent = parent
        super.init()
    }

    func attach(_ table: DataTableView) {
        self.table = table
        table.onOpen = { [weak self] in self?.openSelected() }
        table.canCopy = { [weak self] in self?.parent.behavior.copy != nil && self?.selectedRows.isEmpty == false }
        table.onCopy = { [weak self] in self?.copySelected() }
        table.onResize = { [weak self] in self?.report($0) }
        table.onDisclose = { [weak self] in self?.disclose($0, expands: $1) }
        table.onTrackingEnded = { [weak self] in self?.applyPending() }
        table.hasDisclosure = parent.behavior.hasDisclosure
        observeWidths()
        reload()
    }

    private func applyPending() {
        guard let next = pending else { return }
        pending = nil
        update(next)
    }

    func update(_ next: DataTable<Row>) {
        if table?.isTracking == true {
            pending = next
            return
        }
        let changed = !hasSameRows(next.rows)
        let movesToTop = parent.scope != next.scope
        parent = next
        table?.hasDisclosure = next.behavior.hasDisclosure
        observeWidths()
        if changed {
            reload()
        } else {
            refreshRows()
            measureFacts()
        }
        synchronizeSelection()
        if movesToTop { scrollToTop() }
    }

    private func observeWidths() {
        parent.widths.onChange = { [weak self] in self?.refreshRows() }
    }

    private func hasSameRows(_ next: [Row]) -> Bool {
        guard parent.rows.count == next.count else { return false }
        let isShared = parent.rows.withUnsafeBufferPointer { old in
            next.withUnsafeBufferPointer { old.baseAddress == $0.baseAddress }
        }
        return isShared || parent.rows.elementsEqual(next) { $0.id == $1.id }
    }

    private func reload() {
        knownPositions = nil
        closing.removeAll()
        if !heights.isEmpty {
            heights = heights.filter { positions[$0.key] != nil }
            for id in heights.keys { heights[id] = positions[id].map { height(of: parent.rows[$0]) } }
        }
        isSynchronizing = true
        table?.reloadData()
        isSynchronizing = false
    }

    private func scrollToTop() {
        guard let table, let scroll = table.enclosingScrollView else { return }
        table.layoutSubtreeIfNeeded()
        table.tile()
        scroll.contentView.scroll(to: NSPoint(x: 0, y: -scroll.contentInsets.top))
        scroll.reflectScrolledClipView(scroll.contentView)
    }

    private func refreshRows() {
        table?.enumerateAvailableRowViews { _, index in refresh(index) }
    }

    private func refresh(_ index: Int) {
        guard let table, parent.rows.indices.contains(index) else { return }
        let row = parent.rows[index]
        (table.view(atColumn: 0, row: index, makeIfNecessary: false) as? DataRowContentView)?.show(content(row))
        (table.rowView(atRow: index, makeIfNecessary: false) as? DataRowView)?.isExpanded = showsFacts(row)
    }

    private var positions: [Row.ID: Int] {
        if let knownPositions { return knownPositions }
        let positions = Dictionary(parent.rows.enumerated().lazy.map { ($0.element.id, $0.offset) },
                                   uniquingKeysWith: { first, _ in first })
        knownPositions = positions
        return positions
    }

    private func synchronizeSelection() {
        guard let table else { return }
        let wanted = IndexSet(parent.selection.ids.compactMap { positions[$0] })
        guard wanted != table.selectedRowIndexes else { return }
        isSynchronizing = true
        table.selectRowIndexes(wanted, byExtendingSelection: false)
        isSynchronizing = false
    }

    private func isDisclosed(_ row: Row) -> Bool {
        parent.behavior.reveal?.isRevealed(row) ?? (heights[row.id] != nil)
    }

    private func showsFacts(_ row: Row) -> Bool { heights[row.id] != nil || closing.contains(row.id) }

    private func content(_ row: Row) -> DataRowContent {
        DataRowContent(
            cells: parent.behavior.cells(row), facts: showsFacts(row) ? parent.behavior.facts?(row) ?? [] : [],
            grid: parent.grid, preferred: parent.widths.values, search: parent.search,
            hasDisclosure: parent.behavior.hasDisclosure, isExpanded: heights[row.id] != nil
        )
    }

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
            measureFacts()
        }
    }

    private func openSelected() {
        guard let table, selectedRows.count == 1 else { return }
        open(table.selectedRow)
    }

    private func open(_ index: Int) {
        guard parent.rows.indices.contains(index) else { return }
        if let open = parent.behavior.open { open(parent.rows[index]) } else { disclose(index, expands: nil) }
    }

    private func copySelected() {
        guard let copy = parent.behavior.copy, !selectedRows.isEmpty else { return }
        Pasteboard.copy(copy(selectedRows))
    }

    @objc func rowClicked() {
        guard let click = parent.behavior.click, let table, parent.rows.indices.contains(table.clickedRow),
              let event = NSApp.currentEvent, event.clickCount == 1,
              event.modifierFlags.isDisjoint(with: [.command, .shift, .control]) else { return }
        click(parent.rows[table.clickedRow])
    }

    @objc func rowDoubleClicked() {
        guard let table, table.isPrimaryClick else { return }
        if parent.behavior.click != nil, parent.behavior.open == nil { return }
        open(table.clickedRow)
    }

    private func height(of row: Row) -> CGFloat {
        guard let facts = parent.behavior.facts else { return DataListMetrics.rowHeight }
        let available = width - DataListMetrics.inset * 2 - parent.grid.detailInset
        return DataListMetrics.rowHeight + DataFactsDrawing.height(of: facts(row), width: available)
    }

    private func measureFacts() {
        guard !heights.isEmpty else { return }
        var changed = IndexSet()
        for (id, previous) in heights {
            guard let index = positions[id] else { continue }
            let next = height(of: parent.rows[index])
            guard next != previous else { continue }
            heights[id] = next
            changed.insert(index)
        }
        if !changed.isEmpty { resize(changed, duration: 0) }
    }

    private func disclose(_ index: Int, expands: Bool?) {
        guard parent.rows.indices.contains(index) else { return }
        let row = parent.rows[index]
        let isExpanded = isDisclosed(row)
        guard expands != isExpanded else { return }
        if let reveal = parent.behavior.reveal { return reveal.perform(row, !isExpanded) }
        guard parent.behavior.facts != nil else { return }
        if isExpanded {
            heights[row.id] = nil
            closing.insert(row.id)
        } else {
            closing.remove(row.id)
            heights[row.id] = height(of: row)
        }
        refresh(index)
        let duration = NSWorkspace.shared.accessibilityDisplayShouldReduceMotion ? 0 : 0.18
        resize([index], duration: duration) { [weak self] in
            guard let self, let index = positions[row.id] else { return }
            if closing.remove(row.id) != nil { refresh(index) } else if heights[row.id] != nil { table?.scrollRowToVisible(index) }
        }
    }

    private func resize(
        _ indexes: IndexSet, duration: TimeInterval, completion: @escaping @MainActor @Sendable () -> Void = {}
    ) {
        NSAnimationContext.runAnimationGroup { context in
            context.duration = duration
            context.timingFunction = CAMediaTimingFunction(name: .easeOut)
            table?.noteHeightOfRows(withIndexesChanged: indexes)
        } completionHandler: {
            MainActor.assumeIsolated(completion)
        }
    }

    func numberOfRows(in tableView: NSTableView) -> Int { parent.rows.count }

    func tableView(_ tableView: NSTableView, heightOfRow row: Int) -> CGFloat {
        guard !heights.isEmpty, parent.rows.indices.contains(row) else { return DataListMetrics.rowHeight }
        return heights[parent.rows[row].id] ?? DataListMetrics.rowHeight
    }

    func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row index: Int) -> NSView? {
        guard parent.rows.indices.contains(index) else { return nil }
        let identifier = NSUserInterfaceItemIdentifier("cell")
        let view = tableView.makeView(withIdentifier: identifier, owner: nil) as? DataRowContentView ?? DataRowContentView()
        view.identifier = identifier
        view.onDisclose = { [weak self, weak view] in
            guard let self, let view, let index = table?.row(for: view), index >= 0 else { return }
            disclose(index, expands: nil)
        }
        view.isDisclosed = { [weak self, weak view] in
            guard let self, let view, let index = table?.row(for: view), parent.rows.indices.contains(index) else { return false }
            return isDisclosed(parent.rows[index])
        }
        view.show(content(parent.rows[index]))
        return view
    }

    func tableView(_ tableView: NSTableView, rowViewForRow row: Int) -> NSTableRowView? {
        let identifier = NSUserInterfaceItemIdentifier("background")
        let view = tableView.makeView(withIdentifier: identifier, owner: nil) as? DataRowView ?? DataRowView()
        view.identifier = identifier
        view.isHovered = false
        view.isAboveHovered = false
        view.isExpanded = parent.rows.indices.contains(row) && showsFacts(parent.rows[row])
        return view
    }

    func tableView(_ tableView: NSTableView, shouldSelectRow row: Int) -> Bool {
        parent.selection.isEnabled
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
        guard let table, parent.rows.indices.contains(table.clickedRow) else { return }
        let index = table.clickedRow
        let targets = rows(at: table.selectedRowIndexes.contains(index) ? table.selectedRowIndexes : [index])
        var actions = parent.behavior.menu?(targets) ?? []
        if parent.behavior.hasDisclosure, targets.count == 1 {
            let id = targets[0].id
            let isExpanded = isDisclosed(targets[0])
            actions.insert(DataAction(isExpanded ? tr("Hide Details") : tr("Show Details")) { [weak self] in
                guard let self, let index = positions[id] else { return }
                disclose(index, expands: !isExpanded)
            }, at: 0)
        }
        for action in actions {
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

final class DataTableView: NSTableView {
    var onOpen: () -> Void = {}
    var onCopy: () -> Void = {}
    var canCopy: () -> Bool = { false }
    var onResize: (CGFloat) -> Void = { _ in }
    var onDisclose: (Int, Bool?) -> Void = { _, _ in }
    var onTrackingEnded: () -> Void = {}
    var hasDisclosure = false
    private(set) var isTracking = false
    private weak var hovered: DataRowView?
    private weak var aboveHovered: DataRowView?
    private weak var described: DataRowContentView?

    override func setFrameSize(_ size: NSSize) {
        super.setFrameSize(size)
        onResize(size.width)
    }

    var isPrimaryClick: Bool {
        guard let event = NSApp.currentEvent, clickedRow >= 0 else { return false }
        return isInPrimaryLine(convert(event.locationInWindow, from: nil), row: clickedRow)
    }

    private func isInPrimaryLine(_ point: NSPoint, row: Int) -> Bool {
        point.y - rect(ofRow: row).minY <= DataListMetrics.rowHeight
    }

    override func mouseDown(with event: NSEvent) {
        let point = convert(event.locationInWindow, from: nil)
        let index = row(at: point)
        let edge = bounds.width - DataListMetrics.inset - DataListMetrics.disclosureWidth - DataListMetrics.spacing / 2
        guard hasDisclosure, index >= 0, point.x >= edge, isInPrimaryLine(point, row: index),
              event.modifierFlags.isDisjoint(with: [.command, .shift, .control]) else {
            isTracking = true
            super.mouseDown(with: event)
            isTracking = false
            onTrackingEnded()
            return
        }
        window?.makeFirstResponder(self)
        onDisclose(index, nil)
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
        hover(-1)
    }

    private func updateHover() {
        guard let window, window.isKeyWindow else { return }
        let point = convert(window.mouseLocationOutsideOfEventStream, from: nil)
        let index = visibleRect.contains(point) ? row(at: point) : -1
        hover(index)
    }

    private func hover(_ index: Int) {
        let next = index < 0 ? nil : rowView(atRow: index, makeIfNecessary: false) as? DataRowView
        let above = index < 1 ? nil : rowView(atRow: index - 1, makeIfNecessary: false) as? DataRowView
        if hovered !== next { hovered?.isHovered = false }
        if aboveHovered !== above { aboveHovered?.isAboveHovered = false }
        next?.isHovered = true
        above?.isAboveHovered = true
        hovered = next
        aboveHovered = above
        describe(index)
    }

    private func describe(_ index: Int) {
        let view = index < 0 ? nil : view(atColumn: 0, row: index, makeIfNecessary: false) as? DataRowContentView
        guard view !== described else { return }
        described?.clearToolTips()
        view?.installToolTips()
        described = view
    }

    override func becomeFirstResponder() -> Bool {
        let accepted = super.becomeFirstResponder()
        if accepted, NSApp.currentEvent?.type == .keyDown, selectedRow < 0, numberOfRows > 0 {
            selectRowIndexes([0], byExtendingSelection: false)
        }
        return accepted
    }

    override func keyDown(with event: NSEvent) {
        let key = event.charactersIgnoringModifiers ?? ""
        let modifiers = event.modifierFlags.intersection([.command, .option, .control, .shift])
        if ["\r", "\u{3}"].contains(key) { return onOpen() }
        if hasDisclosure, modifiers.isEmpty, numberOfSelectedRows == 1 {
            switch event.specialKey {
            case .rightArrow: return onDisclose(selectedRow, true)
            case .leftArrow: return onDisclose(selectedRow, false)
            default: if key == " " { return onDisclose(selectedRow, nil) }
            }
        }
        super.keyDown(with: event)
    }

    @objc func copy(_ sender: Any?) { onCopy() }

    override func validateUserInterfaceItem(_ item: any NSValidatedUserInterfaceItem) -> Bool {
        item.action == #selector(copy(_:)) ? canCopy() : super.validateUserInterfaceItem(item)
    }
}

final class DataRowView: NSTableRowView {
    var isHovered = false { didSet { redraw(oldValue != isHovered) } }
    var isAboveHovered = false { didSet { redraw(oldValue != isAboveHovered) } }
    var isExpanded = false { didSet { redraw(oldValue != isExpanded) } }

    override var isNextRowSelected: Bool { didSet { redraw(oldValue != isNextRowSelected) } }
    override var isPreviousRowSelected: Bool { didSet { redraw(oldValue != isPreviousRowSelected) } }
    override var interiorBackgroundStyle: NSView.BackgroundStyle { .normal }

    override func drawBackground(in dirtyRect: NSRect) {
        guard !isSelected else { return }
        if isHovered || isExpanded { return fill(isHovered ? Theme.hover : Theme.hover.opacity(0.5)) }
        guard !isNextRowSelected, !isAboveHovered else { return }
        NSColor(Theme.separator.opacity(0.5)).setFill()
        let height = 1 / (window?.backingScaleFactor ?? 2)
        NSRect(
            x: DataListMetrics.inset, y: bounds.maxY - height, width: bounds.width - DataListMetrics.inset * 2, height: height
        ).fill()
    }

    override func drawSelection(in dirtyRect: NSRect) {
        let color = isEmphasized ? Theme.selection : Theme.fillMuted
        guard isExpanded else { return fill(color, joinsNeighbors: true) }
        fill(Theme.hover.opacity(0.5))
        fill(color, height: DataListMetrics.rowHeight)
    }

    override func drawSeparator(in dirtyRect: NSRect) {}

    private func redraw(_ changed: Bool) {
        if changed { needsDisplay = true }
    }

    private func fill(_ color: Color, height: CGFloat? = nil, joinsNeighbors: Bool = false) {
        var rect = bounds.insetBy(dx: DataListMetrics.fillInset, dy: 0)
        if let height { rect.size.height = min(height, rect.height) }
        let top = joinsNeighbors && isPreviousRowSelected ? 0 : Theme.Radius.control
        let bottom = joinsNeighbors && isNextRowSelected ? 0 : Theme.Radius.control
        let shape = UnevenRoundedRectangle(
            topLeadingRadius: top, bottomLeadingRadius: bottom, bottomTrailingRadius: bottom, topTrailingRadius: top
        )
        NSColor(color).setFill()
        NSBezierPath(cgPath: shape.path(in: rect).cgPath).fill()
    }
}
