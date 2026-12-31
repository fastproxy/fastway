import Domain
import Foundation
public import Observation

@Observable
public final class RulesDisplay {
    var query = RuleQuery()
    var shown: RuleSnapshot?
    @ObservationIgnored let selection = RuleSelection()
    @ObservationIgnored private var cached: RuleSnapshot?
    @ObservationIgnored private var pending: (version: Int, task: Task<RuleSnapshot, Never>)?

    public init() {}

    func snapshot(for version: Int) -> RuleSnapshot? {
        cached?.version == version ? cached : nil
    }

    func load(_ lines: [String], version: Int) async -> RuleSnapshot {
        if let cached = snapshot(for: version) { return cached }
        let task: Task<RuleSnapshot, Never>
        if let pending, pending.version == version {
            task = pending.task
        } else {
            task = Task.detached { RuleSnapshot(version: version, index: RuleIndex(lines)) }
            pending = (version, task)
        }
        let snapshot = await task.value
        if pending?.version == version {
            cached = snapshot
            pending = nil
        }
        return snapshot
    }
}

nonisolated final class RuleSnapshot: Sendable {
    let version: Int
    let index: RuleIndex
    let query: RuleQuery
    let results: RuleResults

    init(version: Int, index: RuleIndex, query: RuleQuery = RuleQuery()) {
        self.version = version
        self.index = index
        var applied = query
        applied.version = version
        self.query = applied
        results = RuleResults(index: index, query: query)
    }

    @concurrent func filtered(by query: RuleQuery) async -> RuleSnapshot {
        RuleSnapshot(version: version, index: index, query: query)
    }
}

nonisolated struct RuleQuery: Equatable, Sendable {
    var version = 0
    var text = ""
    var kind: String?
    var target: String?

    var hasText: Bool { !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
    var isFiltering: Bool { hasText || kind != nil || target != nil }

    func validated(in index: RuleIndex) -> Self {
        var valid = self
        if let kind, !index.kinds.contains(kind) { valid.kind = nil }
        if let target, !index.targets.contains(target) { valid.target = nil }
        return valid
    }
}

nonisolated struct RuleResults: Sendable {
    static let empty = RuleResults(index: .empty, query: RuleQuery())

    let rows: [RoutingRule]
    let suggestedText: String?
    let distribution: RuleDistribution

    init(index: RuleIndex, query: RuleQuery) {
        rows = index.filtered(query: query.text, kind: query.kind, target: query.target)
        suggestedText = rows.isEmpty ? Self.suggestion(in: index, query: query) : nil
        distribution = RuleDistribution(rows)
    }

    func position(of id: RoutingRule.ID) -> Int? {
        guard id > 0 else { return nil }
        if id <= rows.count, rows[id - 1].id == id { return id - 1 }
        var lower = 0
        var upper = rows.count
        while lower < upper {
            let middle = lower + (upper - lower) / 2
            if rows[middle].id < id { lower = middle + 1 }
            else { upper = middle }
        }
        return lower < rows.count && rows[lower].id == id ? lower : nil
    }

    func text(for ids: Set<RoutingRule.ID>) -> String {
        if ids.isEmpty { return rows.lazy.map(\.raw).joined(separator: "\n") }
        return ids.sorted().compactMap { position(of: $0) }.map { rows[$0].raw }.joined(separator: "\n")
    }

    private static func suggestion(in index: RuleIndex, query: RuleQuery) -> String? {
        guard query.kind == nil || query.kind == "DOMAIN-SUFFIX" else { return nil }
        let host = query.text.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard (5...253).contains(host.utf8.count) else { return nil }
        let labels = host.split(separator: ".", omittingEmptySubsequences: false)
        guard labels.count >= 3, labels.last?.contains(where: \.isLetter) == true,
              labels.allSatisfy({ label in
                  (1...63).contains(label.utf8.count) && label.first != "-" && label.last != "-"
                      && label.allSatisfy { $0.isLetter || $0.isNumber || $0 == "-" }
              }) else { return nil }
        var candidate: String?
        for rule in index.rules where rule.kind == "DOMAIN-SUFFIX" && (query.target == nil || rule.target == query.target) {
            let suffix = rule.condition.lowercased()
            guard suffix.contains("."), host.hasSuffix("." + suffix), suffix.count > (candidate?.count ?? 0) else { continue }
            candidate = suffix
        }
        return candidate
    }
}

nonisolated struct RuleDistribution: Sendable {
    nonisolated struct Counts: Sendable {
        var proxy = 0
        var direct = 0
        var reject = 0

        func stack(height: Double, minimum: Double) -> [(outcome: RoutingRule.Outcome, height: Double)] {
            let present: [(outcome: RoutingRule.Outcome, count: Int)] = [
                (.proxy, proxy), (.direct, direct), (.reject, reject)
            ].filter { $0.count > 0 }
            let floor = min(minimum, height / Double(max(1, present.count)))
            let shared = height - floor * Double(present.count)
            let total = Double(present.reduce(0) { $0 + $1.count })
            return present.map { ($0.outcome, floor + shared * Double($0.count) / total) }
        }
    }

    private let cumulative: [Counts]
    var total: Counts { cumulative[cumulative.count - 1] }

    init(_ rows: [RoutingRule]) {
        var counts = Counts()
        var values = [counts]
        values.reserveCapacity(rows.count + 1)
        for row in rows {
            switch row.outcome {
            case .direct: counts.direct += 1
            case .reject: counts.reject += 1
            case .proxy: counts.proxy += 1
            }
            values.append(counts)
        }
        cumulative = values
    }

    func column(_ position: Int, of columns: Int) -> Counts {
        let count = cumulative.count - 1
        let first = cumulative[position * count / columns]
        let last = cumulative[(position + 1) * count / columns]
        return Counts(proxy: last.proxy - first.proxy, direct: last.direct - first.direct, reject: last.reject - first.reject)
    }

    func columnIndex(forRow row: Int, columns: Int) -> Int {
        ((row + 1) * columns - 1) / (cumulative.count - 1)
    }
}
