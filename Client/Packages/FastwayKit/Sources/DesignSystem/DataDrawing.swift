import AppKit
import CoreText
import SwiftUI

enum DataSymbols {
    private static var images: [String: NSImage] = [:]

    static func image(_ name: String, tone: DataTone, size: CGFloat = 12) -> NSImage? {
        let key = "\(name)/\(tone)/\(size)"
        if let image = images[key] { return image }
        let configuration = NSImage.SymbolConfiguration(pointSize: size, weight: .medium)
            .applying(NSImage.SymbolConfiguration(paletteColors: [tone.color]))
        guard let image = NSImage(systemSymbolName: name, accessibilityDescription: nil)?
            .withSymbolConfiguration(configuration) else { return nil }
        images[key] = image
        return image
    }
}

enum DataLines {
    private struct Key: Hashable {
        let text: String
        let font: DataFont
        let search: String
    }

    private static let limit = 4_096
    private static var lines: [Key: DataLine] = [:]

    static func line(_ text: String, _ font: DataFont, search: String = "") -> DataLine {
        let key = Key(text: text, font: font, search: search)
        if let line = lines[key] { return line }
        if lines.count >= limit { lines.removeAll(keepingCapacity: true) }
        let line = DataLine(text, font: font.font, search: search)
        lines[key] = line
        return line
    }
}

struct DataLine {
    let line: CTLine
    let width: CGFloat
    let ascent: CGFloat
    let descent: CGFloat
    let highlights: [ClosedRange<CGFloat>]

    init(_ text: String, font: NSFont, search: String = "") {
        let string = NSMutableAttributedString(string: text, attributes: Self.attributes(font))
        let ranges = search.isEmpty ? [] : Self.matches(of: search, in: text)
        for range in ranges { string.addAttribute(Self.match, value: true, range: range) }
        self.init(CTLineCreateWithAttributedString(string), hasMatches: !ranges.isEmpty)
    }

    private init(_ line: CTLine, hasMatches: Bool) {
        var ascent: CGFloat = 0
        var descent: CGFloat = 0
        self.line = line
        width = CGFloat(CTLineGetTypographicBounds(line, &ascent, &descent, nil))
        self.ascent = ascent
        self.descent = descent
        highlights = hasMatches ? Self.highlights(in: line) : []
    }

    func truncated(to limit: CGFloat, font: NSFont, middle: Bool) -> DataLine {
        guard width > limit else { return self }
        let token = CTLineCreateWithAttributedString(NSAttributedString(string: "…", attributes: Self.attributes(font)))
        guard let line = CTLineCreateTruncatedLine(line, limit, middle ? .middle : .end, token) else {
            return DataLine("", font: font)
        }
        return DataLine(line, hasMatches: !highlights.isEmpty)
    }

    private static func runs(of line: CTLine) -> [CTRun] { CTLineGetGlyphRuns(line) as? [CTRun] ?? [] }

    private static func isMatch(_ run: CTRun) -> Bool { (CTRunGetAttributes(run) as NSDictionary)[match] != nil }

    private static func highlights(in line: CTLine) -> [ClosedRange<CGFloat>] {
        runs(of: line).filter(isMatch).map { run in
            var position = CGPoint.zero
            CTRunGetPositions(run, CFRange(location: 0, length: 1), &position)
            let width = CGFloat(CTRunGetTypographicBounds(run, CFRange(location: 0, length: 0), nil, nil, nil))
            return position.x...position.x + max(0, width)
        }
    }

    func draw(at origin: CGPoint, tone: DataTone, in context: CGContext) {
        for range in highlights {
            DataTone.accent.color.withAlphaComponent(0.16).setFill()
            CGRect(
                x: origin.x + range.lowerBound, y: origin.y - ascent,
                width: range.upperBound - range.lowerBound, height: ascent + descent
            ).fill()
        }
        tone.color.setFill()
        context.textMatrix = CGAffineTransform(scaleX: 1, y: -1)
        context.textPosition = origin
        guard !highlights.isEmpty else { return CTLineDraw(line, context) }
        for run in Self.runs(of: line) {
            (Self.isMatch(run) ? DataTone.primary : tone).color.setFill()
            context.textPosition = origin
            CTRunDraw(run, context, CFRange(location: 0, length: 0))
        }
    }

    private static let match = NSAttributedString.Key("DataLineMatch")
    private static let fromContext = NSAttributedString.Key(kCTForegroundColorFromContextAttributeName as String)

    private static func attributes(_ font: NSFont) -> [NSAttributedString.Key: Any] { [.font: font, fromContext: true] }

    private static func matches(of search: String, in text: String) -> [NSRange] {
        let text = text as NSString
        var ranges: [NSRange] = []
        var start = 0
        while start < text.length {
            let range = text.range(of: search, options: .caseInsensitive, range: NSRange(location: start, length: text.length - start))
            guard range.length > 0 else { break }
            ranges.append(range)
            start = NSMaxRange(range)
        }
        return ranges
    }
}

struct DataCellDrawing {
    private enum Item {
        case line(DataLine, tone: DataTone, x: CGFloat)
        case image(NSImage, x: CGFloat)
        case shape(DataElement.Kind, frame: CGRect, line: DataLine?)
    }

    private var items: [Item] = []
    private(set) var spinnerX: CGFloat?
    let isTruncated: Bool

    static func width(of cell: DataCell) -> CGFloat {
        cell.elements.reduce(0) { $0 + width(of: $1.kind) } + cell.spacing * CGFloat(max(0, cell.elements.count - 1))
    }

    init(_ cell: DataCell, x: CGFloat, width: CGFloat, isTrailing: Bool, midline: CGFloat, search: String) {
        var elements = cell.elements
        var widths = elements.map { Self.width(of: $0.kind) }
        func overflow() -> CGFloat { widths.reduce(0, +) + cell.spacing * CGFloat(max(0, widths.count - 1)) - width }
        while overflow() > 0.5, let index = elements.lastIndex(where: \.isOptional) {
            elements.remove(at: index)
            widths.remove(at: index)
        }
        let excess = overflow()
        var isTruncated = false
        if let index = elements.firstIndex(where: { if case .bar = $0.kind { true } else { false } }) {
            widths[index] = max(0, widths[index] - excess)
        } else if excess > 0.5, let index = elements.firstIndex(where: { if case .text = $0.kind { true } else { false } }) {
            widths[index] = max(0, widths[index] - excess)
            isTruncated = true
        }
        self.isTruncated = isTruncated
        var cursor = x
        if isTrailing { cursor += max(0, -overflow()) }
        for (element, width) in zip(elements, widths) {
            add(element.kind, x: cursor, width: width, isTrailing: isTrailing, midline: midline, search: element.isSearchable ? search : "")
            cursor += width + cell.spacing
        }
    }

    private mutating func add(
        _ kind: DataElement.Kind, x: CGFloat, width: CGFloat, isTrailing: Bool, midline: CGFloat, search: String
    ) {
        func frame(height: CGFloat) -> CGRect { CGRect(x: x, y: midline - height / 2, width: width, height: height) }
        switch kind {
        case .text(let text, let font, let tone, _, let truncatesMiddle):
            let line = DataLines.line(text, font, search: search).truncated(to: width, font: font.font, middle: truncatesMiddle)
            items.append(.line(line, tone: tone, x: isTrailing ? x + width - line.width : x))
        case .symbol(let name, let tone):
            if let image = DataSymbols.image(name, tone: tone) { items.append(.image(image, x: x)) }
        case .slash: items.append(.shape(kind, frame: frame(height: 8), line: nil))
        case .gauge, .bar: items.append(.shape(kind, frame: frame(height: 10), line: nil))
        case .badge(let text, _):
            items.append(.shape(kind, frame: frame(height: 20), line: text.map { DataLines.line($0, .badge) }))
        case .spinner: spinnerX = x
        }
    }

    func draw(midline: CGFloat, in context: CGContext) {
        for item in items {
            switch item {
            case .line(let line, let tone, let x):
                line.draw(at: CGPoint(x: x, y: midline + (line.ascent - line.descent) / 2), tone: tone, in: context)
            case .image(let image, let x):
                image.draw(
                    in: CGRect(origin: CGPoint(x: x, y: midline - image.size.height / 2), size: image.size),
                    from: .zero, operation: .sourceOver, fraction: 1, respectFlipped: true, hints: nil
                )
            case .shape(let kind, let frame, let line): Self.draw(kind, in: frame, line: line, context: context)
            }
        }
    }

    private static func draw(_ kind: DataElement.Kind, in frame: CGRect, line: DataLine?, context: CGContext) {
        func fill(_ path: CGPath, _ color: NSColor) {
            color.setFill()
            context.addPath(path)
            context.fillPath()
        }
        switch kind {
        case .slash(let tone): fill(Slash().path(in: frame).cgPath, tone.color)
        case .bar(let fraction, let tone):
            guard frame.width >= 12 else { return }
            let bar = CGRect(x: frame.minX, y: frame.minY, width: max(12, frame.width * fraction), height: frame.height)
            fill(Slash().path(in: bar).cgPath, tone.color)
        case .gauge(let level):
            for step in 0..<LatencyScale.steps {
                let slot = CGRect(x: frame.minX + CGFloat(step) * 10, y: frame.minY, width: 9, height: frame.height)
                fill(Slash().path(in: slot).cgPath, (step < level ? DataTone.primary : .separator).color)
            }
        case .badge(_, let isActive):
            let radius = Theme.Radius.segment
            fill(
                CGPath(roundedRect: frame, cornerWidth: radius, cornerHeight: radius, transform: nil),
                isActive ? DataTone.accentFill.color : DataTone.muted
            )
            let tone: DataTone = isActive ? .onAccent : .secondary
            if let line {
                let origin = CGPoint(x: frame.midX - line.width / 2, y: frame.midY + (line.ascent - line.descent) / 2)
                line.draw(at: origin, tone: tone, in: context)
            } else if let image = DataSymbols.image("globe", tone: tone) {
                let origin = CGPoint(x: frame.midX - image.size.width / 2, y: frame.midY - image.size.height / 2)
                image.draw(
                    in: CGRect(origin: origin, size: image.size), from: .zero, operation: .sourceOver, fraction: 1,
                    respectFlipped: true, hints: nil
                )
            }
        case .text, .symbol, .spinner: break
        }
    }

    private static func width(of kind: DataElement.Kind) -> CGFloat {
        switch kind {
        case .text(let text, let font, _, let minimum, _): max(minimum, ceil(DataLines.line(text, font).width))
        case .symbol(let name, let tone): DataSymbols.image(name, tone: tone)?.size.width ?? 0
        case .slash: 14
        case .gauge: 49
        case .badge: 32
        case .bar: 12
        case .spinner: 12
        }
    }
}

struct DataFactsDrawing {
    private static let top: CGFloat = 8
    private static let bottom: CGFloat = 16
    private static let columnSpacing: CGFloat = 24
    private static let rowSpacing: CGFloat = 14
    private static let rowHeight: CGFloat = 35

    private let items: [(title: DataLine, value: DataLine, origin: CGPoint)]

    static func height(of facts: [DataFact], width: CGFloat) -> CGFloat {
        guard !facts.isEmpty else { return 0 }
        let rows = CGFloat((facts.count - 1) / columns(for: facts, in: width) + 1)
        return top + rows * rowHeight + (rows - 1) * rowSpacing + bottom
    }

    init(_ facts: [DataFact], x: CGFloat, y: CGFloat, width: CGFloat) {
        let columns = Self.columns(for: facts, in: width)
        let size = (width - Self.columnSpacing * CGFloat(columns - 1)) / CGFloat(columns)
        items = facts.enumerated().map { index, fact in
            let origin = CGPoint(
                x: x + CGFloat(index % columns) * (size + Self.columnSpacing),
                y: y + Self.top + CGFloat(index / columns) * (Self.rowHeight + Self.rowSpacing)
            )
            let title = DataLines.line(fact.title, .caption).truncated(to: size, font: DataFont.caption.font, middle: false)
            let value = DataLines.line(fact.value, .body).truncated(to: size, font: DataFont.body.font, middle: false)
            return (title, value, origin)
        }
    }

    func draw(in context: CGContext) {
        for item in items {
            item.title.draw(at: CGPoint(x: item.origin.x, y: item.origin.y + item.title.ascent), tone: .secondary, in: context)
            let baseline = item.origin.y + Self.rowHeight - item.value.descent
            item.value.draw(at: CGPoint(x: item.origin.x, y: baseline), tone: .primary, in: context)
        }
    }

    private static func columns(for facts: [DataFact], in width: CGFloat) -> Int {
        let size = facts.reduce(CGFloat(132)) {
            max($0, ceil(DataLines.line($1.title, .caption).width), ceil(DataLines.line($1.value, .body).width))
        }
        return max(1, Int((width + columnSpacing) / (size + columnSpacing)))
    }
}
