public import SwiftUI

public struct DataSelection<ID: Hashable> {
    let isEnabled: Bool
    let allowsMultiple: Bool
    private let read: () -> Set<ID>
    private let write: (Set<ID>) -> Void

    var ids: Set<ID> { read() }
    func update(_ ids: Set<ID>) { write(ids) }

    public static var none: Self { Self(isEnabled: false, allowsMultiple: false, read: { [] }, write: { _ in }) }

    public static func single(_ binding: Binding<ID?>) -> Self {
        Self(
            isEnabled: true, allowsMultiple: false, read: { binding.wrappedValue.map { [$0] } ?? [] },
            write: { binding.wrappedValue = $0.first }
        )
    }

    public static func single<Model: AnyObject>(in model: Model, _ path: ReferenceWritableKeyPath<Model, ID?>) -> Self {
        Self(
            isEnabled: true, allowsMultiple: false, read: { model[keyPath: path].map { [$0] } ?? [] },
            write: { model[keyPath: path] = $0.first }
        )
    }

    public static func multiple(_ binding: Binding<Set<ID>>) -> Self {
        Self(isEnabled: true, allowsMultiple: true, read: { binding.wrappedValue }, write: { binding.wrappedValue = $0 })
    }

    public static func multiple<Model: AnyObject>(in model: Model, _ path: ReferenceWritableKeyPath<Model, Set<ID>>) -> Self {
        Self(isEnabled: true, allowsMultiple: true, read: { model[keyPath: path] }, write: { model[keyPath: path] = $0 })
    }
}

public struct DataAction {
    let title: String
    let isEnabled: Bool
    let perform: (() -> Void)?

    public init(_ title: String, isEnabled: Bool = true, perform: @escaping () -> Void) {
        self.title = title
        self.isEnabled = isEnabled
        self.perform = perform
    }

    private init() {
        title = ""
        isEnabled = false
        perform = nil
    }

    public static var divider: DataAction { DataAction() }
}

public struct DataList<Row: Identifiable>: View where Row.ID: Hashable {
    private let rows: [Row]
    private let columns: [DataColumn<Row>]
    private let widths: DataColumnWidths
    private let selection: DataSelection<Row.ID>
    @Binding private var order: [KeyPathComparator<Row>]
    private var behavior: DataBehavior<Row>
    private var search = ""
    private var scope: AnyHashable?
    @State private var tableWidth: CGFloat?
    @State private var link = DataTableLink()

    public init(
        _ name: String, rows: [Row], columns: [DataColumn<Row>], selection: DataSelection<Row.ID> = .none,
        order: Binding<[KeyPathComparator<Row>]> = .constant([]), cells: @escaping (Row) -> [DataCell]
    ) {
        self.rows = rows
        self.columns = columns
        self.selection = selection
        widths = .named(name)
        _order = order
        behavior = DataBehavior(cells: cells)
    }

    public func onOpen(_ action: @escaping (Row) -> Void) -> Self {
        with { $0.behavior.open = action }
    }

    public func onClick(_ action: @escaping (Row) -> Void) -> Self {
        with { $0.behavior.click = action }
    }

    public func onReveal(isRevealed: @escaping (Row) -> Bool, _ action: @escaping (Row, Bool) -> Void) -> Self {
        with { $0.behavior.reveal = DataReveal(isRevealed: isRevealed, perform: action) }
    }

    public func menu(_ actions: @escaping ([Row]) -> [DataAction]) -> Self {
        with { $0.behavior.menu = actions }
    }

    public func onCopy(_ text: @escaping ([Row]) -> String) -> Self {
        with { $0.behavior.copy = text }
    }

    public func typeSelect(_ text: @escaping (Row) -> String) -> Self {
        with { $0.behavior.typeSelect = text }
    }

    public func facts(_ facts: @escaping (Row) -> [DataFact]) -> Self {
        with { $0.behavior.facts = facts }
    }

    public func searching(_ text: String, scope: some Hashable) -> Self {
        with {
            $0.search = text.trimmingCharacters(in: .whitespacesAndNewlines)
            $0.scope = AnyHashable(scope)
        }
    }

    public var body: some View {
        let grid = DataGrid(columns)
        VStack(alignment: .leading, spacing: 0) {
            DataHeader(
                columns: columns, grid: grid, widths: widths, showsDisclosure: behavior.hasDisclosure, order: $order,
                fit: fittingWidth
            )
            .frame(minWidth: 0, maxWidth: tableWidth ?? .infinity)
            .frame(height: DataListMetrics.headerHeight)
            Hairline().padding(.horizontal, DataListMetrics.inset)
            DataTable(
                rows: rows, grid: grid, widths: widths, selection: selection, behavior: behavior, search: search,
                scope: [scope, AnyHashable(order)], link: link, widthChanged: { if tableWidth != $0 { tableWidth = $0 } }
            )
            .overlay(alignment: .topLeading) { DataGuide(widths: widths) }
            .ignoresSafeArea(edges: .bottom)
        }
    }

    private func fittingWidth(of column: Int) -> CGFloat {
        let title = DataLine(columns[column].title, font: DataFont.caption.font).width + (columns[column].sort == nil ? 2 : 18)
        return link.visibleRows.clamped(to: rows.indices).prefix(80).reduce(title) { width, index in
            let cells = behavior.cells(rows[index])
            return cells.indices.contains(column) ? max(width, DataCellDrawing.width(of: cells[column])) : width
        }
    }

    private func with(_ change: (inout Self) -> Void) -> Self {
        var copy = self
        change(&copy)
        return copy
    }
}
