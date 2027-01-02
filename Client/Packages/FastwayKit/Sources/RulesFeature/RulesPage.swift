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
            } else if showsRawText, let current {
                RawRules(snapshot: current, selection: selection)
                    .padding(.horizontal, Theme.Spacing.page)
            } else {
                RuleStrip(results: results, selection: selection,
                          caption: query.isFiltering ? tr("of \(index.rules.count.formatted())") : tr("Rules"))
                table(rows)
            }
        }
        .navigationTitle(tr("Rules"))
        .navigationSubtitle(subtitle)
        .toolbar {
            filters
            ToolbarSpacer(.fixed)
            copyAction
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
        let ids = Binding(get: { selection.ids }, set: { selection.ids = $0 })
        return DataList(rows, columns: [
            DataColumn(tr("Order"), width: 46, alignment: .trailing), DataColumn(tr("Type"), width: 132),
            DataColumn(tr("Condition")), DataColumn(tr("Policy"), width: 140)
        ], selection: .multiple(ids)) { rule in
            Text(String(rule.number)).font(.body.monospacedDigit()).foregroundColor(Theme.Text.tertiary)
            Text(rule.kind).font(.system(.callout, design: .monospaced)).foregroundColor(Theme.Text.secondary).lineLimit(1)
            HStack(spacing: 6) {
                Text(rule.isFinal ? tr("All other requests") : rule.condition)
                    .fontWeight(.medium)
                    .foregroundColor(Theme.Text.primary)
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .help(rule.raw)
                if rule.skipsResolution {
                    Label(tr("Matches without resolving the domain"), systemImage: "network.slash")
                        .labelStyle(.iconOnly)
                        .font(.callout)
                        .foregroundColor(Theme.Text.tertiary)
                        .help(tr("Matches without resolving the domain"))
                }
            }
            RuleTarget(rule: rule)
        }
        .typeSelect(\.condition)
        .onCopy { $0.map(\.raw).joined(separator: "\n") }
        .menu { rules in [DataAction(tr("Copy")) { copy(Set(rules.map(\.id))) }] }
    }

    @ToolbarContentBuilder private var filters: some ToolbarContent {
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
    }

    private var copyAction: some ToolbarContent {
        ToolbarItemGroup {
            Button { showsRawText.toggle() } label: {
                Label(showsRawText ? tr("Show List") : tr("Show Raw Rules"),
                      systemImage: showsRawText ? "list.bullet" : "text.alignleft")
            }
            .help(showsRawText ? tr("Show List") : tr("Show Raw Rules"))
            RuleCopyButton(selection: selection, showsRawText: showsRawText, didCopy: didCopy, copy: copy)
                .disabled(rows.isEmpty)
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

private struct RuleTarget: View {
    let rule: RoutingRule

    var body: some View {
        SlashKey(rule.target, color: rule.outcome.color)
            .foregroundColor(rule.outcome == .reject ? Theme.Status.error : Theme.Text.primary)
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
