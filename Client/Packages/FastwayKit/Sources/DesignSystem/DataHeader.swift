import SwiftUI

struct DataHeader<Row>: View {
    let columns: [DataColumn<Row>]
    let grid: DataGrid
    let widths: DataColumnWidths
    let showsDisclosure: Bool
    @Binding var order: [KeyPathComparator<Row>]
    let fit: (Int) -> CGFloat
    @State private var isHovered = false

    var body: some View {
        HStack(spacing: DataListMetrics.spacing) {
            DataCellsLayout(grid: grid, preferred: widths.values) {
                ForEach(columns) { column in
                    if let sort = column.sort {
                        SortButton(title: column.title, isTrailing: column.isTrailing, sort: sort, order: $order)
                    } else {
                        Text(column.title).lineLimit(1)
                    }
                }
            }
            .overlay { DataDividers(columns: columns, grid: grid, widths: widths, isHeaderHovered: isHovered, fit: fit) }
            if showsDisclosure { Color.clear.frame(width: DataListMetrics.disclosureWidth) }
        }
        .font(.callout)
        .foregroundStyle(Theme.Text.secondary)
        .padding(.horizontal, DataListMetrics.inset)
        .contentShape(.rect)
        .onHover { isHovered = $0 }
        .contextMenu {
            Button(tr("Reset Column Widths"), action: widths.reset).disabled(widths.values.isEmpty)
        }
    }
}

private struct SortButton<Row>: View {
    let title: String
    let isTrailing: Bool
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
                if isTrailing { indicator }
                Text(title).lineLimit(1)
                if !isTrailing { indicator }
            }
            .fontWeight(active == nil ? .regular : .medium)
            .foregroundStyle(active != nil || isHovered ? Theme.Text.primary : Theme.Text.secondary)
            .frame(maxHeight: .infinity)
            .contentShape(.rect)
        }
        .buttonStyle(PressableButtonStyle())
        .onHover { isHovered = $0 }
        .accessibilityAddTraits(active == nil ? [] : .isSelected)
        .accessibilityValue(active.map { $0 == .forward ? tr("Ascending") : tr("Descending") } ?? "")
    }

    @ViewBuilder private var indicator: some View {
        if let active {
            Image(systemName: active == .forward ? "chevron.up" : "chevron.down")
                .imageScale(.small)
                .foregroundStyle(Theme.accent)
                .accessibilityHidden(true)
        }
    }
}

private struct DataDividers<Row>: View {
    let columns: [DataColumn<Row>]
    let grid: DataGrid
    let widths: DataColumnWidths
    let isHeaderHovered: Bool
    let fit: (Int) -> CGFloat

    var body: some View {
        GeometryReader { geometry in
            let current = grid.widths(in: geometry.size.width, preferred: widths.values)
            ForEach(0..<max(0, columns.count - 1), id: \.self) { index in
                if grid.canMove(divider: index), let column = grid.column(before: index) {
                    DataDivider(
                        title: columns[column].title, isHeaderHovered: isHeaderHovered,
                        begin: { current },
                        move: { start, delta in move(index, by: delta, from: start) },
                        end: {
                            widths.guide = nil
                            widths.save()
                        },
                        fit: {
                            let target = max(grid.tracks[column].width.minimum, ceil(fit(column)))
                            move(index, by: target - current[column], from: current)
                            widths.guide = nil
                            widths.save()
                        }
                    )
                    .position(x: grid.position(ofDivider: index, in: current), y: geometry.size.height / 2)
                }
            }
        }
    }

    private func move(_ divider: Int, by delta: CGFloat, from start: [CGFloat]) {
        guard !zip(grid.tracks, start).contains(where: { $0.width.isResizable && $1 < $0.width.minimum - 0.5 }) else { return }
        let next = grid.moving(divider: divider, by: delta, from: start)
        widths.apply(next, to: grid)
        widths.guide = grid.position(ofDivider: divider, in: next)
    }
}

private struct DataDivider: View {
    let title: String
    let isHeaderHovered: Bool
    let begin: () -> [CGFloat]
    let move: ([CGFloat], CGFloat) -> Void
    let end: () -> Void
    let fit: () -> Void
    @State private var origin: [CGFloat]?
    @GestureState private var isDragging = false
    @State private var isHovered = false

    var body: some View {
        Capsule()
            .fill(isDragging ? Theme.accent : isHovered ? Theme.Text.secondary : isHeaderHovered ? Theme.control : Theme.separator)
            .frame(width: isHovered || isDragging ? 2 : 1, height: 14)
            .frame(width: 14)
            .frame(maxHeight: .infinity)
            .contentShape(.rect)
            .onHover { isHovered = $0 }
            .pointerStyle(.columnResize)
            .gesture(
                DragGesture(minimumDistance: 1, coordinateSpace: .global)
                    .updating($isDragging) { _, isDragging, _ in isDragging = true }
                    .onChanged { value in
                        let start = origin ?? begin()
                        if origin == nil { origin = start }
                        move(start, value.translation.width)
                    }
            )
            .onChange(of: isDragging) { if !isDragging { finish() } }
            .onDisappear(perform: finish)
            .simultaneousGesture(TapGesture(count: 2).onEnded(fit))
            .accessibilityElement()
            .accessibilityLabel(tr("Width of \(title)"))
            .accessibilityAdjustableAction { direction in
                move(begin(), direction == .increment ? 20 : -20)
                end()
            }
    }

    private func finish() {
        guard origin != nil else { return }
        origin = nil
        end()
    }
}

struct DataGuide: View {
    let widths: DataColumnWidths

    var body: some View {
        if let guide = widths.guide {
            Rectangle()
                .fill(Theme.accent)
                .frame(width: 1)
                .frame(maxHeight: .infinity)
                .offset(x: DataListMetrics.inset + guide - 0.5)
                .allowsHitTesting(false)
                .accessibilityHidden(true)
        }
    }
}
