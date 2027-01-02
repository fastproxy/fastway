public import SwiftUI

public nonisolated struct DataColumnWidth: Hashable, Sendable {
    let ideal: CGFloat
    let minimum: CGFloat
    let weight: CGFloat

    public static func fixed(_ width: CGFloat) -> Self { Self(ideal: width, minimum: width, weight: 0) }

    public static func sized(_ ideal: CGFloat, min minimum: CGFloat) -> Self {
        Self(ideal: ideal, minimum: minimum, weight: 0)
    }

    public static func fill(_ ideal: CGFloat, min minimum: CGFloat, weight: CGFloat = 1) -> Self {
        Self(ideal: ideal, minimum: minimum, weight: weight)
    }

    var isResizable: Bool { weight > 0 || minimum < ideal }
}

public struct DataColumn<Row>: Identifiable {
    public let id: String
    let title: String
    let width: DataColumnWidth
    let isTrailing: Bool
    let sort: KeyPathComparator<Row>?

    public init(
        _ id: String, _ title: String, width: DataColumnWidth, alignment: HorizontalAlignment = .leading,
        sort: KeyPathComparator<Row>? = nil
    ) {
        self.id = id
        self.title = title
        self.width = width.isResizable ? width : .fixed(max(width.ideal, Self.length(of: title)))
        isTrailing = alignment == .trailing
        self.sort = sort
    }

    private static func length(of title: String) -> CGFloat {
        ceil((title as NSString).size(withAttributes: [.font: NSFont.preferredFont(forTextStyle: .callout)]).width) + 1
    }
}

nonisolated enum DataListMetrics {
    static let inset: CGFloat = Theme.Spacing.page
    static let fillInset: CGFloat = 10
    static let headerHeight: CGFloat = 32
    static let rowHeight: CGFloat = 36
    static let spacing: CGFloat = 20
    static let disclosureWidth: CGFloat = 12
}

nonisolated struct DataGrid: Equatable, Sendable {
    nonisolated struct Track: Equatable, Sendable {
        let id: String
        let title: String
        let width: DataColumnWidth
        let isTrailing: Bool
    }

    let tracks: [Track]

    init(tracks: [Track]) { self.tracks = tracks }

    init<Row>(_ columns: [DataColumn<Row>]) {
        tracks = columns.map { Track(id: $0.id, title: $0.title, width: $0.width, isTrailing: $0.isTrailing) }
    }

    var detailInset: CGFloat {
        guard let first = tracks.first, !first.width.isResizable else { return 0 }
        return first.width.ideal + DataListMetrics.spacing
    }

    func widths(in total: CGFloat, preferred: [String: CGFloat]) -> [CGFloat] {
        var widths = tracks.map { track in
            track.width.isResizable ? max(track.width.minimum, preferred[track.id] ?? track.width.ideal) : track.width.ideal
        }
        let available = total - DataListMetrics.spacing * CGFloat(max(0, tracks.count - 1))
        var difference = available - widths.reduce(0, +)
        if difference > 0 {
            let weight = tracks.reduce(0) { $0 + $1.width.weight }
            guard weight > 0 else { return widths }
            for index in tracks.indices { widths[index] += difference * tracks[index].width.weight / weight }
            return widths
        }
        for fills in [true, false] where difference < 0 {
            let candidates = tracks.indices.filter { (tracks[$0].width.weight > 0) == fills }
            let slack = candidates.reduce(0) { $0 + widths[$1] - tracks[$1].width.minimum }
            guard slack > 0 else { continue }
            let taken = min(-difference, slack)
            for index in candidates { widths[index] -= taken * (widths[index] - tracks[index].width.minimum) / slack }
            difference += taken
        }
        guard difference < 0 else { return widths }
        let resizable = tracks.indices.filter { tracks[$0].width.isResizable }
        let total = resizable.reduce(0) { $0 + widths[$1] }
        guard total > 0 else { return widths }
        let scale = max(0, total + difference) / total
        for index in resizable { widths[index] *= scale }
        return widths
    }

    func position(ofDivider divider: Int, in widths: [CGFloat]) -> CGFloat {
        widths[...divider].reduce(0, +) + DataListMetrics.spacing * (CGFloat(divider) + 0.5)
    }

    func column(before divider: Int) -> Int? { (0...divider).last { tracks[$0].width.isResizable } }

    func canMove(divider: Int) -> Bool {
        column(before: divider) != nil && tracks[(divider + 1)...].contains { $0.width.isResizable }
    }

    func moving(divider: Int, by delta: CGFloat, from widths: [CGFloat]) -> [CGFloat] {
        let leading = (0...divider).reversed().filter { tracks[$0].width.isResizable }
        let trailing = ((divider + 1)..<tracks.count).filter { tracks[$0].width.isResizable }
        let donors = delta > 0 ? trailing : leading
        guard let receiver = (delta > 0 ? leading : trailing).first else { return widths }
        var next = widths
        var remaining = abs(delta)
        for donor in donors where remaining > 0 {
            let taken = min(remaining, max(0, next[donor] - tracks[donor].width.minimum))
            next[donor] -= taken
            next[receiver] += taken
            remaining -= taken
        }
        return next
    }
}

@Observable
final class DataColumnWidths {
    private static var shared: [String: DataColumnWidths] = [:]

    private(set) var values: [String: CGFloat]
    var guide: CGFloat?
    @ObservationIgnored var onChange: (() -> Void)?
    @ObservationIgnored private let key: String

    static func named(_ name: String) -> DataColumnWidths {
        if let existing = shared[name] { return existing }
        let widths = DataColumnWidths(key: "table.\(name).widths")
        shared[name] = widths
        return widths
    }

    private init(key: String) {
        self.key = key
        let saved = UserDefaults.standard.dictionary(forKey: key) as? [String: Double] ?? [:]
        values = saved.filter { $0.value.isFinite && $0.value > 0 }.mapValues { CGFloat($0) }
    }

    func apply(_ widths: [CGFloat], to grid: DataGrid) {
        var next = values
        for (track, width) in zip(grid.tracks, widths) where track.width.isResizable { next[track.id] = width }
        guard next != values else { return }
        values = next
        onChange?()
    }

    func save() { UserDefaults.standard.set(values.mapValues { Double($0) }, forKey: key) }

    func reset() {
        values = [:]
        onChange?()
        UserDefaults.standard.removeObject(forKey: key)
    }
}

struct DataCellsLayout: Layout {
    let grid: DataGrid
    let preferred: [String: CGFloat]

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        proposal.replacingUnspecifiedDimensions(by: CGSize(width: 0, height: DataListMetrics.rowHeight))
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        var x = bounds.minX
        for ((track, width), subview) in zip(zip(grid.tracks, grid.widths(in: bounds.width, preferred: preferred)), subviews) {
            subview.place(
                at: CGPoint(x: track.isTrailing ? x + width : x, y: bounds.midY),
                anchor: track.isTrailing ? .trailing : .leading,
                proposal: ProposedViewSize(width: width, height: bounds.height)
            )
            x += width + DataListMetrics.spacing
        }
    }
}
