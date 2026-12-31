public import SwiftUI

public struct DataColumn<Row>: Identifiable {
    public let id: String
    let width: CGFloat?
    let alignment: Alignment
    let sort: KeyPathComparator<Row>?

    public init(_ title: String, width: CGFloat? = nil, alignment: Alignment = .leading, sort: KeyPathComparator<Row>? = nil) {
        id = title
        self.width = width
        self.alignment = alignment
        self.sort = sort
    }
}

public enum DataSelection<ID: Hashable> {
    case none, single(Binding<ID?>), multiple(Binding<Set<ID>>)

    var ids: Set<ID> {
        switch self {
        case .none: []
        case .single(let binding): binding.wrappedValue.map { [$0] } ?? []
        case .multiple(let binding): binding.wrappedValue
        }
    }

    func update(_ ids: Set<ID>) {
        switch self {
        case .none: break
        case .single(let binding): binding.wrappedValue = ids.first
        case .multiple(let binding): binding.wrappedValue = ids
        }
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

public struct DataList<Row: Identifiable, Cells: View>: View where Row.ID: Hashable {
    private let rows: [Row]
    private let columns: [DataColumn<Row>]
    private let selection: DataSelection<Row.ID>
    @Binding private var order: [KeyPathComparator<Row>]
    private let cells: (Row) -> Cells
    private var behavior = DataBehavior<Row>()
    @State private var rowWidth: CGFloat?

    public init(
        _ rows: [Row], columns: [DataColumn<Row>], selection: DataSelection<Row.ID> = .none,
        order: Binding<[KeyPathComparator<Row>]> = .constant([]), @ViewBuilder cells: @escaping (Row) -> Cells
    ) {
        self.rows = rows
        self.columns = columns
        self.selection = selection
        _order = order
        self.cells = cells
    }

    public func onOpen(_ action: @escaping (Row) -> Void) -> Self {
        var copy = self
        copy.behavior.open = action
        return copy
    }

    public func menu(_ actions: @escaping ([Row]) -> [DataAction]) -> Self {
        var copy = self
        copy.behavior.menu = actions
        return copy
    }

    public func onCopy(_ text: @escaping ([Row]) -> String) -> Self {
        var copy = self
        copy.behavior.copy = text
        return copy
    }

    public func typeSelect(_ text: @escaping (Row) -> String) -> Self {
        var copy = self
        copy.behavior.typeSelect = text
        return copy
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            header
                .padding(.horizontal, DataListMetrics.inset)
                .frame(width: rowWidth)
                .frame(height: 28)
            Hairline()
            DataTable(
                rows: rows, selection: selection, behavior: behavior,
                content: { row in DataCells(columns: columns) { cells(row) } },
                widthChanged: { if rowWidth != $0 { rowWidth = $0 } }
            )
            .ignoresSafeArea(edges: .bottom)
        }
        .padding(.horizontal, Theme.Spacing.page - DataListMetrics.inset)
    }

    private var header: some View {
        DataCells(columns: columns) {
            ForEach(columns) { column in
                if let sort = column.sort {
                    SortButton(title: column.id, sort: sort, order: $order)
                } else {
                    Text(column.id).lineLimit(1)
                }
            }
        }
        .font(.callout)
        .foregroundStyle(Theme.Text.secondary)
    }
}

nonisolated enum DataListMetrics {
    static let inset: CGFloat = 10
    static let rowHeight: CGFloat = 32
    static let spacing: CGFloat = 14
}

private struct SortButton<Row>: View {
    let title: String
    let sort: KeyPathComparator<Row>
    @Binding var order: [KeyPathComparator<Row>]
    @State private var isHovered = false

    private var active: SortOrder? { order.first?.keyPath == sort.keyPath ? order.first?.order : nil }

    var body: some View {
        Button {
            var next = sort
            if let active { next.order = active == .forward ? .reverse : .forward }
            order = [next]
        } label: {
            HStack(spacing: 4) {
                Text(title).lineLimit(1)
                if let active {
                    Image(systemName: active == .forward ? "chevron.up" : "chevron.down")
                        .imageScale(.small)
                        .accessibilityHidden(true)
                }
            }
            .fontWeight(active == nil ? .regular : .medium)
            .foregroundStyle(active != nil || isHovered ? Theme.Text.primary : Theme.Text.secondary)
            .frame(maxHeight: .infinity)
            .contentShape(.rect)
        }
        .buttonStyle(PressableButtonStyle())
        .onHover { isHovered = $0 }
        .accessibilityAddTraits(active == nil ? [] : .isSelected)
    }
}

private struct DataCells<Row, Content: View>: View {
    let columns: [DataColumn<Row>]
    @ViewBuilder let content: Content

    var body: some View {
        DataCellsLayout(columns: columns.map { ($0.width, $0.alignment) }) { content }
    }
}

private struct DataCellsLayout: Layout {
    let columns: [(width: CGFloat?, alignment: Alignment)]

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        CGSize(width: proposal.width ?? minimumWidth, height: proposal.height ?? DataListMetrics.rowHeight)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        let flexible = CGFloat(max(1, columns.count { $0.width == nil }))
        let remaining = max(0, bounds.width - minimumWidth) / flexible
        var x = bounds.minX
        for (column, subview) in zip(columns, subviews) {
            let width = column.width ?? remaining
            let isTrailing = column.alignment == .trailing
            subview.place(
                at: CGPoint(x: isTrailing ? x + width : x, y: bounds.midY), anchor: isTrailing ? .trailing : .leading,
                proposal: ProposedViewSize(width: width, height: bounds.height)
            )
            x += width + DataListMetrics.spacing
        }
    }

    private var minimumWidth: CGFloat {
        columns.reduce(0) { $0 + ($1.width ?? 0) } + DataListMetrics.spacing * CGFloat(max(0, columns.count - 1))
    }
}
