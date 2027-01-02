import Observation
import DesignSystem
import Domain
import FastwayRules
public import Session
public import SwiftUI

@Observable
final class RuleSelection {
    var ids: Set<RoutingRule.ID> = []
    var hasSelection: Bool { !ids.isEmpty }
    @ObservationIgnored weak var rawText: NSTextView?

    func position(in results: RuleResults) -> Int? {
        guard ids.count == 1, let id = ids.first else { return nil }
        return results.position(of: id)
    }
}

public struct RulesPage: View {
    private let session: SessionStore
    @Bindable private var display: RulesDisplay
    @Binding private var isSearching: Bool
    @State private var didCopy = false
    @State private var showsRawText = false
    @AppStorage("rules.showsInspector") private var showsInspector = false

    private var selection: RuleSelection { display.selection }
    private var query: RuleQuery { display.query }

    private var current: RuleSnapshot? {
        display.shown?.version == session.rulesVersion ? display.shown : nil
    }

    private var request: RuleQuery {
        var request = query
        request.version = session.rulesVersion
        return request
    }

    private var isLoading: Bool { current == nil && !session.rules.isEmpty }
    private var index: RuleIndex { current?.index ?? .empty }
    private var results: RuleResults { current?.results ?? .empty }
    private var rows: [RoutingRule] { results.rows }

    public init(session: SessionStore, display: RulesDisplay, isSearching: Binding<Bool>) {
        self.session = session
        self.display = display
        _isSearching = isSearching
    }

    public var body: some View {
        VStack(spacing: 0) {
            if !index.rules.isEmpty {
                RuleStrip(results: results, selection: selection,
                          caption: query.isFiltering ? tr("of \(index.rules.count.formatted())") : tr("Rules"))
                RuleFilters(display: display, index: index)
            }
            if rows.isEmpty {
                emptyState.frame(maxWidth: .infinity, maxHeight: .infinity)
            } else if showsRawText, let current {
                RawRules(snapshot: current, selection: selection)
                    .padding(.horizontal, Theme.Spacing.page)
            } else {
                table(rows)
            }
        }
        .navigationTitle(tr("Rules"))
        .navigationSubtitle(subtitle)
        .toolbar { toolbar }
        .inspector(isPresented: $showsInspector) {
            RuleInspector(session: session, results: results, selection: selection)
                .inspectorColumnWidth(min: 230, ideal: 260, max: 360)
        }
        .pageSearch(text: $display.query.text, isSearching: $isSearching, prompt: tr("Rule text"))
        .task(id: request) { await update() }
        .task(id: didCopy) {
            guard didCopy else { return }
            try? await Task.sleep(nanoseconds: 1_600_000_000)
            didCopy = false
        }
    }

    private var subtitle: String {
        guard query.isFiltering, !index.rules.isEmpty else { return "" }
        if rows.isEmpty { return tr("\(rows.count) of \(index.rules.count)") }
        return query.hasText ? tr("Text filter") : ""
    }

    private func table(_ rows: [RoutingRule]) -> some View {
        let digits = String(index.rules.count).count
        return DataList("rules", rows: rows, columns: [
            DataColumn("order", tr("Order"), width: .fixed(CGFloat(digits) * 9), alignment: .trailing),
            DataColumn("type", tr("Type"), width: .sized(120, min: 64)),
            DataColumn("condition", tr("Condition"), width: .fill(240, min: 140, weight: 3)),
            DataColumn("policy", tr("Policy"), width: .fill(210, min: 110, weight: 2))
        ], selection: .multiple(in: selection, \.ids)) { rule in
            var condition: [DataElement] = [
                .text(rule.isFinal ? tr("All other requests") : rule.condition, .strong, truncatesMiddle: true).searchable
            ]
            if rule.skipsResolution { condition.append(.symbol("network.slash", .tertiary)) }
            return [
                DataCell(.text(rule.number.formatted(.number.grouping(.never)), .body, .tertiary)),
                DataCell(.text(rule.kind, .code, .secondary).searchable),
                DataCell(
                    condition,
                    help: rule.skipsResolution ? rule.raw + "\n" + tr("Matches without resolving the domain") : rule.raw,
                    label: rule.skipsResolution ? rule.condition + " " + tr("Matches without resolving the domain") : nil
                ),
                DataCell(
                    .slash(rule.outcome.tone), .text(rule.target, .body, rule.outcome == .reject ? .error : .primary).searchable,
                    help: rule.target
                )
            ]
        }
        .onClick { _ in showsInspector = true }
        .onReveal(isRevealed: { showsInspector && selection.ids == [$0.id] }) { rule, isRevealed in
            if isRevealed { selection.ids = [rule.id] }
            showsInspector = isRevealed
        }
        .searching(current?.query.text ?? "", scope: current?.query)
        .typeSelect(\.condition)
        .onCopy { $0.map(\.raw).joined(separator: "\n") }
        .menu { rules in [DataAction(tr("Copy")) { copy(Set(rules.map(\.id))) }] }
    }

    @ToolbarContentBuilder private var toolbar: some ToolbarContent {
        ToolbarItemGroup {
            Button { showsRawText.toggle() } label: {
                Label(showsRawText ? tr("Show List") : tr("Show Raw Rules"),
                      systemImage: showsRawText ? "list.bullet" : "text.alignleft")
            }
            .help(showsRawText ? tr("Show List") : tr("Show Raw Rules"))
            RuleCopyButton(selection: selection, showsRawText: showsRawText, didCopy: didCopy, copy: copy)
                .disabled(rows.isEmpty)
        }
        ToolbarSpacer(.fixed)
        ToolbarItem {
            Button { showsInspector.toggle() } label: { Label(tr("Inspector"), systemImage: "sidebar.trailing") }
                .help(showsInspector ? tr("Hide Inspector") : tr("Show Inspector"))
        }
    }

    @ViewBuilder private var emptyState: some View {
        if isLoading {
            ProgressView(tr("Loading rules…"))
        } else if index.rules.isEmpty {
            EmptyState(symbol: "arrow.triangle.branch", title: tr("No Rules"))
                .help(tr("Traffic uses the default group."))
        } else if query.hasText {
            EmptyState(symbol: "magnifyingglass", title: tr("Text Not Found")) {
                HStack(spacing: 10) {
                    if let suggestion = results.suggestedText {
                        Button(tr("Filter by “\(suggestion)”")) { display.query.text = suggestion }
                            .lineLimit(1)
                            .truncationMode(.middle)
                            .help(suggestion)
                    }
                    clearFilters
                }
                .frame(maxWidth: 480)
            }
            .help(textFilterHint)
        } else if query.isFiltering {
            EmptyState(symbol: "line.3.horizontal.decrease", title: tr("No Results")) { clearFilters }
        }
    }

    private var textFilterHint: String {
        tr("Text search doesn’t simulate routing.")
    }

    private var clearFilters: some View {
        Button(tr("Clear Filters")) { display.query = RuleQuery() }
    }

    private func update() async {
        let requested = request
        guard current?.query != requested else { return }
        if current == nil { selection.ids.removeAll() }
        guard let source = try? await display.load(session.rules, version: requested.version) else { return }
        guard !Task.isCancelled, requested == request else { return }
        let valid = requested.validated(in: source.index)
        if valid != requested {
            display.query = valid
            return
        }
        if requested.hasText, source.index.rules.count > 2_000 {
            // Coalesce keystrokes before a broad match can reload the table on the main thread.
            do { try await Task.sleep(nanoseconds: 32_000_000) } catch { return }
            guard requested == request else { return }
        }
        let next = requested.isFiltering ? try? await source.filtered(by: requested) : source
        guard let next, !Task.isCancelled, requested == request, display.shown !== next else { return }
        display.shown = next
        if !selection.ids.isEmpty { selection.ids.removeAll() }
    }

    private func copy(_ ids: Set<RoutingRule.ID>) {
        if showsRawText, let text = selection.rawText, text.selectedRange().length > 0 {
            text.copy(nil)
        } else {
            Pasteboard.copy(results.text(for: showsRawText ? [] : ids))
        }
        didCopy = true
    }
}

private struct RuleFilters: View {
    @Bindable var display: RulesDisplay
    let index: RuleIndex

    var body: some View {
        HStack(spacing: 8) {
            picker(tr("Type"), all: tr("All Types"), options: index.kinds, selection: $display.query.kind).fixedSize()
            picker(tr("Policy"), all: tr("All Policies"), options: index.targets, selection: $display.query.target)
                .frame(maxWidth: 260, alignment: .leading)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal, Theme.Spacing.page)
        .padding(.bottom, 8)
    }

    private func picker(_ title: String, all: String, options: [String], selection: Binding<String?>) -> some View {
        Picker(title, selection: selection) {
            Text(all).tag(String?.none)
            Divider()
            ForEach(options, id: \.self) { Text($0).tag(Optional($0)) }
        }
        .labelsHidden()
        .help(title)
    }
}

private struct RuleCopyButton: View {
    let selection: RuleSelection
    let showsRawText: Bool
    let didCopy: Bool
    let copy: (Set<RoutingRule.ID>) -> Void

    var body: some View {
        let button = Button { copy(selection.ids) } label: {
            Label(tr("Copy"), systemImage: didCopy ? "checkmark" : "doc.on.doc")
        }
        .help(showsRawText ? tr("Copy selected text or all filtered rules")
            : selection.hasSelection ? tr("Copy selected rules") : tr("Copy all filtered rules"))
        button.contentTransition(.symbolEffect(.replace))
    }
}

extension RoutingRule.Outcome {
    var color: Color {
        switch self {
        case .proxy: Theme.Text.primary
        case .direct: Theme.control
        case .reject: Theme.Status.error
        }
    }

    var tone: DataTone {
        switch self {
        case .proxy: .primary
        case .direct: .control
        case .reject: .error
        }
    }
}
