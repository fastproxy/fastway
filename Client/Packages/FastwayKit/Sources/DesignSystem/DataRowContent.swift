import AppKit

struct DataRowContent: Equatable {
    let cells: [DataCell]
    let facts: [DataFact]
    let grid: DataGrid
    let preferred: [String: CGFloat]
    let search: String
    let hasDisclosure: Bool
    let isExpanded: Bool
}

final class DataRowContentView: NSView, NSViewToolTipOwner {
    var onDisclose: () -> Void = {}
    var isDisclosed: () -> Bool = { false }
    private var content: DataRowContent?
    private var drawings: [DataCellDrawing]?
    private var facts: DataFactsDrawing?
    private var spinners: [NSProgressIndicator] = []
    private var toolTips: [NSView.ToolTipTag: String] = [:]
    private var showsToolTips = false
    private static let midline = DataListMetrics.rowHeight / 2

    override init(frame: NSRect) {
        super.init(frame: frame)
        wantsLayer = true
        layerContentsRedrawPolicy = .onSetNeedsDisplay
        layerContentsPlacement = .topLeft
        clipsToBounds = true
        setAccessibilityElement(true)
        setAccessibilityRole(.staticText)
    }

    @available(*, unavailable) required init?(coder: NSCoder) { nil }

    override var isFlipped: Bool { true }
    override func hitTest(_ point: NSPoint) -> NSView? { nil }

    func show(_ next: DataRowContent) {
        guard next != content else { return }
        content = next
        invalidate()
    }

    override func setFrameSize(_ size: NSSize) {
        let previous = frame.size
        super.setFrameSize(size)
        if size.width != previous.width { invalidate() } else if size.height > previous.height { needsDisplay = true }
    }

    override func viewDidChangeEffectiveAppearance() {
        super.viewDidChangeEffectiveAppearance()
        invalidate()
    }

    override func draw(_ dirtyRect: NSRect) {
        guard let content, let context = NSGraphicsContext.current?.cgContext else { return }
        prepare(content)
        for drawing in drawings ?? [] { drawing.draw(midline: Self.midline, in: context) }
        facts?.draw(in: context)
        guard content.hasDisclosure,
              let image = DataSymbols.image(
                  content.isExpanded ? "chevron.down" : "chevron.right", tone: content.isExpanded ? .accent : .tertiary, size: 10
              ) else { return }
        let center = bounds.maxX - DataListMetrics.inset - DataListMetrics.disclosureWidth / 2
        image.draw(
            in: CGRect(x: center - image.size.width / 2, y: Self.midline - image.size.height / 2, width: image.size.width, height: image.size.height),
            from: .zero, operation: .sourceOver, fraction: 1, respectFlipped: true, hints: nil
        )
    }

    private func invalidate() {
        drawings = nil
        facts = nil
        needsDisplay = true
        if showsToolTips { installToolTips() }
        if content?.cells.contains(where: { $0.elements.contains { $0.kind == .spinner } }) == true || !spinners.isEmpty {
            needsLayout = true
        }
    }

    override func layout() {
        super.layout()
        guard let content else { return }
        prepare(content)
        let positions = (drawings ?? []).compactMap(\.spinnerX)
        while spinners.count > positions.count { spinners.removeLast().removeFromSuperview() }
        while spinners.count < positions.count {
            let spinner = NSProgressIndicator()
            spinner.style = .spinning
            spinner.controlSize = .mini
            spinner.startAnimation(nil)
            addSubview(spinner)
            spinners.append(spinner)
        }
        for (spinner, x) in zip(spinners, positions) {
            spinner.frame = CGRect(x: x, y: Self.midline - 6, width: 12, height: 12)
        }
    }

    private var gridWidth: CGFloat {
        let disclosure = content?.hasDisclosure == true ? DataListMetrics.spacing + DataListMetrics.disclosureWidth : 0
        return max(0, bounds.width - DataListMetrics.inset * 2 - disclosure)
    }

    private func prepare(_ content: DataRowContent) {
        guard drawings == nil else { return }
        effectiveAppearance.performAsCurrentDrawingAppearance {
            var x = DataListMetrics.inset
            let widths = content.grid.widths(in: gridWidth, preferred: content.preferred)
            drawings = zip(zip(content.cells, content.grid.tracks), widths).map { pair, width in
                defer { x += width + DataListMetrics.spacing }
                return DataCellDrawing(
                    pair.0, x: x, width: width, isTrailing: pair.1.isTrailing, midline: Self.midline, search: content.search
                )
            }
            guard !content.facts.isEmpty else { return }
            let inset = DataListMetrics.inset + content.grid.detailInset
            facts = DataFactsDrawing(
                content.facts, x: inset, y: DataListMetrics.rowHeight, width: bounds.width - inset - DataListMetrics.inset
            )
        }
    }

    func installToolTips() {
        removeAllToolTips()
        toolTips.removeAll()
        showsToolTips = true
        guard let content else { return }
        prepare(content)
        var x = DataListMetrics.inset
        let widths = content.grid.widths(in: gridWidth, preferred: content.preferred)
        for ((cell, drawing), width) in zip(zip(content.cells, drawings ?? []), widths) {
            if let help = cell.help ?? (drawing.isTruncated ? cell.accessibilityText : nil) {
                let frame = CGRect(x: x, y: 0, width: width, height: DataListMetrics.rowHeight)
                toolTips[addToolTip(frame, owner: self, userData: nil)] = help
            }
            x += width + DataListMetrics.spacing
        }
    }

    func clearToolTips() {
        showsToolTips = false
        removeAllToolTips()
        toolTips.removeAll()
    }

    func view(_ view: NSView, stringForToolTip tag: NSView.ToolTipTag, point: NSPoint, userData: UnsafeMutableRawPointer?) -> String {
        toolTips[tag] ?? ""
    }

    override func accessibilityLabel() -> String? {
        guard let content else { return nil }
        let cells = zip(content.cells, content.grid.tracks).enumerated().compactMap { index, pair in
            let text = pair.0.accessibilityText
            return text.isEmpty ? nil : index == 0 ? text : "\(pair.1.title) \(text)"
        }
        return (cells + content.facts.map { "\($0.title) \($0.value)" }).joined(separator: ", ")
    }

    override func accessibilityCustomActions() -> [NSAccessibilityCustomAction]? {
        guard content?.hasDisclosure == true else { return nil }
        return [NSAccessibilityCustomAction(name: isDisclosed() ? tr("Hide Details") : tr("Show Details")) { [weak self] in
            self?.onDisclose()
            return true
        }]
    }
}
