import Foundation

public struct RoutingRule: Identifiable, Hashable, Sendable {
    public enum Outcome: Sendable { case proxy, direct, reject }

    public let number: Int
    public let raw: String
    public let kind: String
    public let condition: String
    public let target: String
    public let skipsResolution: Bool

    public init(number: Int, raw: String) {
        self.number = number
        self.raw = raw
        var fields = Self.split(raw)
        var flags: [String] = []
        while fields.count > 2, let last = fields.last, ["no-resolve", "src"].contains(last.lowercased()) {
            flags.append(fields.removeLast().lowercased())
        }
        skipsResolution = flags.contains("no-resolve")
        kind = fields.first?.uppercased() ?? ""
        target = fields.count > 1 ? fields[fields.count - 1] : ""
        condition = fields.count > 2 ? fields[1..<(fields.count - 1)].joined(separator: ",") : ""
    }

    public var id: Int { number }
    public var isFinal: Bool { kind == "MATCH" || kind == "FINAL" }

    public var outcome: Outcome {
        switch target.uppercased() {
        case "DIRECT": .direct
        case "REJECT", "REJECT-DROP": .reject
        default: .proxy
        }
    }

    private static func split(_ raw: String) -> [String] {
        var depth = 0
        var fields = [""]
        for character in raw {
            switch character {
            case "(": depth += 1
            case ")": depth -= 1
            case "," where depth <= 0:
                fields.append("")
                continue
            default: break
            }
            fields[fields.count - 1].append(character)
        }
        return fields.map { $0.trimmingCharacters(in: .whitespaces) }
    }
}

public struct RuleIndex: Sendable {
    public let rules: [RoutingRule]
    public let kinds: [String]
    public let targets: [String]
    public let proxyCount: Int
    public let directCount: Int
    public let rejectCount: Int

    public static let empty = RuleIndex([])

    public init(_ lines: [String]) {
        rules = lines.enumerated().map { RoutingRule(number: $0.offset + 1, raw: $0.element) }
        kinds = Self.unique(rules.map(\.kind))
        targets = Self.unique(rules.map(\.target))
        proxyCount = rules.count { $0.outcome == .proxy }
        directCount = rules.count { $0.outcome == .direct }
        rejectCount = rules.count - proxyCount - directCount
    }

    public func filtered(query: String, kind: String?, target: String?) -> [RoutingRule] {
        let query = query.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        if query.isEmpty, kind == nil, target == nil { return rules }
        return rules.filter { rule in
            (kind == nil || rule.kind == kind) && (target == nil || rule.target == target)
                && (query.isEmpty || rule.raw.lowercased().contains(query))
        }
    }

    private static func unique(_ values: [String]) -> [String] {
        var seen = Set<String>()
        return values.filter { !$0.isEmpty && seen.insert($0).inserted }
    }
}
