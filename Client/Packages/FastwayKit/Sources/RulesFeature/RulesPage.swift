import DesignSystem
import Domain
public import Session
public import SwiftUI

@Observable
final class RuleSelection {
    private(set) var hasSelection = false
    var ids: Set<RoutingRule.ID> = [] {
        didSet {
            if oldValue.isEmpty != ids.isEmpty { hasSelection = !ids.isEmpty }
        }
    }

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
    @FocusState private var isSearchFocused: Bool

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
            if rows.isEmpty {
                emptyState.frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                RuleStrip(results: results, selection: selection,
                          caption: query.isFiltering ? tr("of \(index.rules.count.formatted())") : tr("Rules"))
                table(rows)
            }
        }
        .navigationTitle(tr("Rules"))
        .navigationSubtitle(subtitle)
        .toolbar { toolbar }
        .searchable(text: $display.query.text, placement: .toolbar, prompt: tr("Rule text"))
        .searchFocused($isSearchFocused)
        .task(id: isSearching) {
            guard isSearching else { return }
            isSearchFocused = true
            isSearching = false
        }
        .task(id: request) { await update() }
        .task(id: didCopy) {
            guard didCopy else { return }
            try? await Task.sleep(for: .seconds(1.6))
            didCopy = false
        }
    }

    private var subtitle: String {
        guard query.isFiltering, !index.rules.isEmpty else { return "" }
        if rows.isEmpty { return tr("\(rows.count) of \(index.rules.count)") }
        return query.hasText ? tr("Text filter") : ""
    }

    private func table(_ rows: [RoutingRule]) -> some View {
        @Bindable var selected = selection
        return DataList(rows, columns: [
            DataColumn(tr("Order"), width: 46, alignment: .trailing), DataColumn(tr("Type"), width: 132),
            DataColumn(tr("Condition")), DataColumn(tr("Policy"), width: 140)
        ], selection: .multiple($selected.ids)) { rule in
            Text(rule.number.formatted(.number.grouping(.never))).monospacedDigit().foregroundStyle(Theme.Text.tertiary)
            Text(rule.kind).font(.callout.monospaced()).foregroundStyle(Theme.Text.secondary).lineLimit(1)
            HStack(spacing: 6) {
                Text(rule.isFinal ? tr("All other requests") : rule.condition)
                    .fontWeight(.medium)
                    .foregroundStyle(Theme.Text.primary)
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .help(rule.raw)
                if rule.skipsResolution {
                    Label(tr("Matches without resolving the domain"), systemImage: "network.slash")
                        .labelStyle(.iconOnly)
                        .font(.callout)
                        .foregroundStyle(Theme.Text.tertiary)
                        .help(tr("Matches without resolving the domain"))
                }
            }
            RuleTarget(rule: rule)
        }
        .typeSelect(\.condition)
        .onCopy { $0.map(\.raw).joined(separator: "\n") }
        .menu { rules in [DataAction(tr("Copy")) { copy(Set(rules.map(\.id))) }] }
    }

    @ToolbarContentBuilder private var toolbar: some ToolbarContent {
        ToolbarItemGroup {
            Picker(tr("Type"), selection: $display.query.kind) {
                Text(tr("All Types")).tag(String?.none)
                Divider()
                ForEach(index.kinds, id: \.self) { Text($0).tag(Optional($0)) }
            }
            .help(tr("Type"))
            .disabled(index.kinds.isEmpty)
            Picker(tr("Policy"), selection: $display.query.target) {
                Text(tr("All Policies")).tag(String?.none)
                Divider()
                ForEach(index.targets, id: \.self) { Text($0).tag(Optional($0)) }
            }
            .help(tr("Policy"))
            .disabled(index.targets.isEmpty)
        }
        ToolbarSpacer(.fixed)
        ToolbarItem {
            RuleCopyButton(selection: selection, didCopy: didCopy, copy: copy).disabled(rows.isEmpty)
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
        let source = await display.load(session.rules, version: requested.version)
        guard !Task.isCancelled, requested == request else { return }
        let valid = requested.validated(in: source.index)
        if valid != requested {
            display.query = valid
            return
        }
        if requested.hasText, source.index.rules.count > 2_000 {
            try? await Task.sleep(for: .milliseconds(120))
            guard !Task.isCancelled, requested == request else { return }
        }
        let next = requested.isFiltering ? await source.filtered(by: requested) : source
        guard !Task.isCancelled, requested == request, display.shown !== next else { return }
        display.shown = next
        if !selection.ids.isEmpty { selection.ids.removeAll() }
    }

    private func copy(_ ids: Set<RoutingRule.ID>) {
        Pasteboard.copy(results.text(for: ids))
        didCopy = true
    }
}

private struct RuleCopyButton: View {
    let selection: RuleSelection
    let didCopy: Bool
    let copy: (Set<RoutingRule.ID>) -> Void

    var body: some View {
        Button(tr("Copy"), systemImage: didCopy ? "checkmark" : "doc.on.doc") { copy(selection.ids) }
            .contentTransition(.symbolEffect(.replace))
            .help(selection.hasSelection ? tr("Copy selected rules") : tr("Copy all filtered rules"))
    }
}

private struct RuleTarget: View {
    let rule: RoutingRule

    var body: some View {
        SlashKey(rule.target, color: rule.outcome.color)
            .foregroundStyle(rule.outcome == .reject ? Theme.Status.error : Theme.Text.primary)
            .help(rule.target)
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
}
