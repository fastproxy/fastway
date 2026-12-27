import AppKit

/// One virtualized column keeps the actions for a row together. The header and
/// rows use the same layout, including when macOS shows a permanent scrollbar.
@MainActor
final class ListPane: NSView {
    let table = DataTable()
    let empty = EmptyState()
    private let scroll = NSScrollView()
    private let header = Surface(UIStyle.background)

    init(label: String, rowHeight: CGFloat, header content: NSView) {
        super.init(frame: .zero)
        let column = NSTableColumn(identifier: .init("row"))
        column.minWidth = 420
        column.resizingMask = .autoresizingMask
        table.addTableColumn(column)
        table.style = .plain
        table.headerView = nil
        table.backgroundColor = .clear
        table.intercellSpacing = .zero
        table.rowHeight = rowHeight
        table.columnAutoresizingStyle = .lastColumnOnlyAutoresizingStyle
        table.autoresizingMask = .width
        table.setAccessibilityLabel(label)
        scroll.automaticallyAdjustsContentInsets = false
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        scroll.borderType = .noBorder
        scroll.drawsBackground = false
        scroll.documentView = table

        for child in [header, scroll, empty] {
            child.translatesAutoresizingMaskIntoConstraints = false
            addSubview(child)
        }
        header.addSubview(content)
        content.translatesAutoresizingMaskIntoConstraints = false
        NSLayoutConstraint.activate([
            header.topAnchor.constraint(equalTo: topAnchor),
            header.leadingAnchor.constraint(equalTo: leadingAnchor),
            header.trailingAnchor.constraint(equalTo: trailingAnchor),
            header.heightAnchor.constraint(equalToConstant: 36),
            content.leadingAnchor.constraint(equalTo: header.leadingAnchor, constant: 14),
            content.widthAnchor.constraint(equalTo: scroll.contentView.widthAnchor, constant: -28),
            content.centerYAnchor.constraint(equalTo: header.centerYAnchor),
            scroll.topAnchor.constraint(equalTo: header.bottomAnchor),
            scroll.bottomAnchor.constraint(equalTo: bottomAnchor),
            scroll.leadingAnchor.constraint(equalTo: leadingAnchor),
            scroll.trailingAnchor.constraint(equalTo: trailingAnchor),
            empty.centerXAnchor.constraint(equalTo: centerXAnchor),
            empty.widthAnchor.constraint(equalTo: widthAnchor),
            empty.topAnchor.constraint(equalTo: scroll.topAnchor),
            empty.bottomAnchor.constraint(equalTo: bottomAnchor)
        ])
        empty.isHidden = true
    }

    required init?(coder: NSCoder) { nil }

    func resetScroll() {
        scroll.contentView.scroll(to: .zero)
        scroll.reflectScrolledClipView(scroll.contentView)
    }

    static func columns(_ fields: [NSView], widths: [CGFloat?], spacing: CGFloat = 14) -> NSStackView {
        for (field, width) in zip(fields, widths) {
            if let width { field.widthAnchor.constraint(equalToConstant: width).isActive = true }
        }
        return UIStyle.row(fields, spacing: spacing)
    }

    static func heading(_ titles: [String], widths: [CGFloat?]) -> NSStackView {
        columns(titles.map { UIStyle.label($0, size: 12, weight: .medium, color: UIStyle.muted) }, widths: widths)
    }
}

@MainActor
final class DataTable: NSTableView {
    var onCopy: (() -> Void)?
    var onReturn: (() -> Void)?
    @objc func copy(_ sender: Any?) { onCopy?() }
    override func keyDown(with event: NSEvent) {
        if let onReturn, event.keyCode == 36 || event.keyCode == 76 { onReturn(); return }
        if let onCopy, event.modifierFlags.contains(.command), event.charactersIgnoringModifiers == "c" {
            onCopy()
            return
        }
        super.keyDown(with: event)
    }
}

@MainActor
final class DataRow: NSTableRowView {
    override var interiorBackgroundStyle: NSView.BackgroundStyle { .normal }
    override func drawBackground(in dirtyRect: NSRect) {
        UIStyle.divider.withAlphaComponent(0.85).setFill()
        NSRect(x: 14, y: bounds.maxY - 0.5, width: max(0, bounds.width - 28), height: 0.5).fill()
    }
    override func drawSelection(in dirtyRect: NSRect) {
        UIStyle.selection.setFill()
        bounds.fill()
    }
}

@MainActor
class ListCell: NSTableCellView {
    func setContents(_ row: NSStackView) {
        addSubview(row)
        NSLayoutConstraint.activate([
            row.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 14),
            row.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -14),
            row.centerYAnchor.constraint(equalTo: centerYAnchor)
        ])
    }
}

extension UIStyle {
    static func search(_ field: NSSearchField, label: String, placeholder: String, delegate: NSSearchFieldDelegate) {
        field.placeholderString = placeholder
        field.setAccessibilityLabel(label)
        field.delegate = delegate
        field.controlSize = .large
        field.sendsSearchStringImmediately = true
        field.font = .systemFont(ofSize: 13)
        field.toolTip = "\(label)  ⌘F"
        field.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
    }

    static func popup(_ button: NSPopUpButton, label: String, target: AnyObject, action: Selector) {
        button.setAccessibilityLabel(label)
        button.controlSize = .large
        button.font = .systemFont(ofSize: 13, weight: .medium)
        button.target = target
        button.action = action
        button.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
    }
}
