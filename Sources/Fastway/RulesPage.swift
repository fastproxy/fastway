import AppKit
import FastwayCore

/// Split only the outer fields. Nested AND/OR/NOT expressions can themselves
/// contain several lists of comma-separated conditions.
struct RuleLine: Sendable {
    let number: Int
    let raw: String
    let kind: String
    let condition: String
    let target: String
    let noResolve: Bool
    private let searchKey: String

    init(number: Int, raw: String) {
        self.raw = raw
        self.number = number
        searchKey = raw.lowercased()
        let pieces = raw.split(separator: ",", omittingEmptySubsequences: false)
        let suffix = pieces.last?.trimmingCharacters(in: .whitespaces) == "no-resolve"
        noResolve = suffix
        let fields = pieces.dropLast(suffix ? 1 : 0)
        kind = fields.first?.trimmingCharacters(in: .whitespaces) ?? ""
        target = fields.count > 1 ? fields.last?.trimmingCharacters(in: .whitespaces) ?? "" : ""
        condition = fields.dropFirst().dropLast().joined(separator: ",").trimmingCharacters(in: .whitespaces)
    }

    func matches(query: String, kind: String?, target: String?) -> Bool {
        (kind == nil || kind == self.kind) && (target == nil || target == self.target) &&
            (query.isEmpty || searchKey.contains(query))
    }
}

private struct RuleIndex: Sendable {
    let rows: [RuleLine]
    let kinds: [String]
    let targets: [String]

    init(_ rules: [String]) {
        rows = rules.enumerated().map { RuleLine(number: $0.offset + 1, raw: $0.element) }
        kinds = Set(rows.map(\.kind)).sorted()
        targets = Set(rows.map(\.target)).sorted()
    }
}

@MainActor
final class RulesPage: NSViewController, NSSearchFieldDelegate, NSTableViewDataSource, NSTableViewDelegate {
    private let model: AppModel
    private let count = UIStyle.caption(size: 13)
    private let search = NSSearchField()
    private let kinds = NSPopUpButton()
    private let targets = NSPopUpButton()
    private let text = NSTextView()
    private let rawScroll = NSScrollView()
    private let copy = ActionButton("复制", symbol: "doc.on.doc")
    private lazy var presentation = UIStyle.segmented(["列表", "原文"], width: 50,
                                                       target: self, action: #selector(switchView))
    private let list = ListPane(label: "分流规则", rowHeight: 43,
                                header: ListPane.heading(["顺序", "类型", "匹配条件", "出站策略", ""], widths: RuleCell.widths))
    private var source: [String]?
    private var index = RuleIndex([])
    private var matches: [RuleLine] = []
    private var pending: Task<Void, Never>?
    private var needsText = true
    private var loading = false
    var onOverview: (() -> Void)?

    init(model: AppModel) { self.model = model; super.init(nibName: nil, bundle: nil) }
    required init?(coder: NSCoder) { nil }

    override func loadView() {
        view = NSView()
        presentation.setAccessibilityLabel("规则显示方式")
        copy.toolTip = "复制筛选结果，选中部分规则时仅复制选中项"
        copy.pressed = { [weak self] in self?.copyRules() }
        let heading = UIStyle.header("分流规则", detail: count, actions: [presentation, copy])
        UIStyle.search(search, label: "筛选分流规则", placeholder: "搜索域名、IP 或策略", delegate: self)
        UIStyle.popup(kinds, label: "按规则类型筛选", target: self, action: #selector(filterRules))
        UIStyle.popup(targets, label: "按出站策略筛选", target: self, action: #selector(filterRules))
        let filters = UIStyle.row([search, kinds, targets], spacing: 12)
        kinds.widthAnchor.constraint(equalToConstant: 168).isActive = true
        targets.widthAnchor.constraint(equalTo: filters.widthAnchor, multiplier: 0.27).isActive = true
        list.table.allowsMultipleSelection = true
        list.table.dataSource = self
        list.table.delegate = self
        list.table.onCopy = { [weak self] in self?.copyRules() }
        let display = NSView()
        UIStyle.pin(list, in: display)
        UIStyle.pin(rawScroll, in: display)
        configureRawText()
        UIStyle.page([heading, UIStyle.line(), filters, display], in: view)
        update()
    }

    private func configureRawText() {
        rawScroll.isHidden = true
        rawScroll.borderType = .noBorder
        rawScroll.drawsBackground = false
        rawScroll.hasVerticalScroller = true
        rawScroll.hasHorizontalScroller = true
        rawScroll.autohidesScrollers = true
        rawScroll.documentView = text
        text.isEditable = false
        text.isRichText = false
        text.drawsBackground = false
        text.textColor = UIStyle.ink
        text.isHorizontallyResizable = true
        text.isVerticallyResizable = true
        text.textContainer?.widthTracksTextView = false
        text.textContainer?.containerSize = NSSize(width: 50_000, height: 10_000_000)
        text.autoresizingMask = [.width]
        text.textContainerInset = NSSize(width: 3, height: 8)
        text.font = .monospacedSystemFont(ofSize: 13, weight: .regular)
        text.setAccessibilityLabel("分流规则原文")
    }

    func focusSearch() { search.window?.makeFirstResponder(search) }

    func update() {
        guard isViewLoaded else { return }
        let rules = model.snapshot?.rules ?? []
        guard source != rules else { return }
        source = rules
        pending?.cancel()
        if rules.count < 1000 {
            finish(RuleIndex(rules))
            return
        }
        // Don't parse a large subscription on the main thread, or parse it
        // again when only counters or probe results change.
        loading = true
        count.stringValue = "正在整理规则…"
        matches.removeAll()
        list.table.reloadData()
        list.empty.isHidden = true
        copy.isEnabled = false
        rawScroll.isHidden = true
        pending = Task { [weak self] in
            let next = await Task.detached(priority: .userInitiated) { RuleIndex(rules) }.value
            guard !Task.isCancelled else { return }
            self?.finish(next)
        }
    }

    private func finish(_ index: RuleIndex) {
        loading = false
        self.index = index
        for (popup, title, values) in [(kinds, "全部类型", index.kinds), (targets, "全部策略", index.targets)] {
            let selected = popup.indexOfSelectedItem > 0 ? popup.titleOfSelectedItem : nil
            popup.removeAllItems()
            popup.addItem(withTitle: title)
            for value in values {
                popup.menu?.addItem(withTitle: value, action: nil, keyEquivalent: "")
            }
            if let selected, let position = values.firstIndex(of: selected) { popup.selectItem(at: position + 1) }
            popup.isEnabled = !values.isEmpty
        }
        search.isEnabled = !index.rows.isEmpty
        filterRules()
    }

    func controlTextDidChange(_ notification: Notification) { filterRules() }

    @objc private func filterRules() {
        guard !loading else { return }
        let query = search.stringValue.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        let type = kinds.indexOfSelectedItem > 0 ? kinds.titleOfSelectedItem : nil
        let target = targets.indexOfSelectedItem > 0 ? targets.titleOfSelectedItem : nil
        let filtered = !query.isEmpty || type != nil || target != nil
        matches = filtered ? index.rows.filter { $0.matches(query: query, kind: type, target: target) } : index.rows
        count.stringValue = index.rows.isEmpty ? "" :
            filtered ? "\(matches.count) / \(index.rows.count) 条匹配" : "\(matches.count) 条 · 按顺序匹配"
        targets.toolTip = target
        copy.isEnabled = !matches.isEmpty
        list.table.deselectAll(nil)
        list.table.reloadData()
        list.resetScroll()
        needsText = true
        switchView()
        list.empty.isHidden = !matches.isEmpty
        if index.rows.isEmpty {
            list.empty.show("arrow.triangle.branch", model.snapshot == nil ? "还没有加载规则" : "此配置没有分流规则",
                            model.snapshot == nil ? "连接后可按类型、域名或出站策略查找规则。" : "当前使用默认策略组。",
                            pressed: model.snapshot == nil ? onOverview : nil)
        } else if matches.isEmpty {
            list.empty.show("magnifyingglass", "没有匹配的规则", "尝试其他关键词，或重置筛选条件。", button: "清空筛选") { [weak self] in
                self?.kinds.selectItem(at: 0)
                self?.targets.selectItem(at: 0)
                self?.search.stringValue = ""
                self?.filterRules()
            }
        }
    }

    @objc private func switchView() {
        let raw = presentation.selectedSegment == 1 && !loading
        rawScroll.isHidden = !raw || matches.isEmpty
        list.isHidden = !rawScroll.isHidden
        if raw && needsText {
            text.string = matches.map(\.raw).joined(separator: "\n")
            text.scrollRangeToVisible(NSRange(location: 0, length: 0))
            needsText = false
        }
    }

    private func copyRules() {
        guard !matches.isEmpty else { return }
        let selected = list.table.selectedRowIndexes
        if !rawScroll.isHidden && text.selectedRange().length > 0 {
            text.copy(nil)
        } else if rawScroll.isHidden && !selected.isEmpty {
            UIStyle.copy(selected.map { matches[$0].raw }.joined(separator: "\n"))
        } else {
            UIStyle.copy(matches.map(\.raw).joined(separator: "\n"))
        }
        copy.confirmCopy()
    }

    func numberOfRows(in tableView: NSTableView) -> Int { matches.count }
    func tableView(_ tableView: NSTableView, rowViewForRow row: Int) -> NSTableRowView? { DataRow() }

    func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row: Int) -> NSView? {
        guard matches.indices.contains(row) else { return nil }
        let cell = tableView.makeView(withIdentifier: RuleCell.id, owner: self) as? RuleCell ?? RuleCell()
        cell.update(matches[row])
        return cell
    }
}

@MainActor
private final class RuleCell: ListCell {
    static let id = NSUserInterfaceItemIdentifier("rule-row")
    static let widths: [CGFloat?] = [53, 136, nil, 181, 30]
    private let number = UIStyle.label(size: 12, color: UIStyle.faint, monospaced: true)
    private let kind = UIStyle.caption()
    private let condition = UIStyle.label(size: 13)
    private let flag = UIStyle.icon("network.slash", size: 12, color: UIStyle.muted)
    private let icon = UIStyle.icon("arrow.triangle.branch", size: 13)
    private let target = UIStyle.label(size: 13, weight: .medium)
    private let copy = ActionButton("", symbol: "doc.on.doc", style: .quiet)
    private var raw = ""

    init() {
        super.init(frame: .zero)
        identifier = Self.id
        textField = condition
        kind.font = .monospacedSystemFont(ofSize: 12, weight: .medium)
        flag.toolTip = "no-resolve · 匹配时不触发域名解析"
        copy.compact = true
        copy.toolTip = "复制这条规则"
        copy.pressed = { [weak self] in
            guard let self else { return }
            UIStyle.copy(raw)
            copy.confirmCopy()
        }
        let match = UIStyle.row([condition, flag, NSView()], spacing: 7)
        let destination = UIStyle.row([icon, target, NSView()], spacing: 7)
        setContents(ListPane.columns([number, kind, match, destination, copy], widths: Self.widths))
    }
    required init?(coder: NSCoder) { nil }

    func update(_ rule: RuleLine) {
        if raw != rule.raw { copy.symbolName = "doc.on.doc" }
        raw = rule.raw
        number.stringValue = "\(rule.number)"
        kind.stringValue = rule.kind
        flag.isHidden = !rule.noResolve
        condition.stringValue = rule.kind == "MATCH" ? "其余所有请求" : rule.condition
        condition.toolTip = raw
        target.stringValue = rule.target
        target.toolTip = rule.target
        copy.setAccessibilityLabel("复制第 \(rule.number) 条规则")
        let (symbol, color): (String, NSColor) = switch rule.target {
        case "REJECT": ("nosign", UIStyle.danger)
        case "DIRECT": ("arrow.up.right", UIStyle.green)
        default: ("arrow.triangle.branch", UIStyle.blue)
        }
        icon.image = UIStyle.symbol(symbol, size: 13)
        icon.contentTintColor = color
        target.textColor = color
    }
}
