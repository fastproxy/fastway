import Foundation

public struct RoutingRule: Identifiable, Hashable, Sendable {
    public enum Outcome: Sendable { case proxy, direct, reject }
    public enum Format: Sendable {
        /// Preserve spelling and spacing inside a validated engine condition.
        case verbatim
        /// Normalize imported fields and recognize trailing src and no-resolve flags.
        case normalized
    }

    public let number: Int
    public let raw: String
    public let kind: String
    public let condition: String
    public let target: String
    public let skipsResolution: Bool
    public let outcome: Outcome
    public var id: Int { number }
    public var isFinal: Bool { kind == "MATCH" || kind == "FINAL" }

    public init(number: Int, raw: String, format: Format = .normalized) {
        self.number = number
        self.raw = raw
        let fields = Self.fields(in: raw, format: format)
        kind = format == .normalized ? fields.kind.uppercased() : fields.kind
        condition = fields.condition
        target = fields.target
        skipsResolution = fields.skipsResolution
        switch target.uppercased() {
        case "DIRECT": outcome = .direct
        case "REJECT", "REJECT-DROP": outcome = .reject
        default: outcome = .proxy
        }
    }

    private typealias Fields = (kind: String, condition: String, target: String, skipsResolution: Bool)

    private static func fields(in raw: String, format: Format) -> Fields {
        if raw.utf8.allSatisfy({ $0 < 128 && $0 != UInt8(ascii: "(") }) {
            let parts = raw.utf8.split(separator: UInt8(ascii: ","), maxSplits: 3, omittingEmptySubsequences: false)
            if parts.count == 3 {
                let target = trimASCII(parts[2])
                if format == .verbatim ? target != "no-resolve" : !isFlag(target) {
                    return (trimASCII(parts[0]), trimASCII(parts[1]), target, false)
                }
            }
        }
        let pattern = raw.contains("-REGEX")
        var depth = 0, characterClass = 0
        var escaped = false
        let parts = raw.unicodeScalars.split(omittingEmptySubsequences: false) { character in
            if escaped { escaped = false; return false }
            switch character {
            case "\\" where pattern: escaped = true
            case "[" where pattern: characterClass += 1
            case "]" where characterClass > 0: characterClass -= 1
            case _ where characterClass > 0: break
            case "(": depth += 1
            case ")": depth -= 1
            case ",": return depth <= 0
            default: break
            }
            return false
        }
        if format == .verbatim {
            let pieces = depth == 0 ? parts : raw.unicodeScalars.split(separator: ",", omittingEmptySubsequences: false)
            let values = pieces.map(String.init)
            let flag = values.last?.trimmingCharacters(in: .whitespaces) == "no-resolve"
            let fields = values.dropLast(flag ? 1 : 0)
            return (fields.first?.trimmingCharacters(in: .whitespaces) ?? "",
                    fields.dropFirst().dropLast().joined(separator: ",").trimmingCharacters(in: .whitespaces),
                    fields.dropFirst().last?.trimmingCharacters(in: .whitespaces) ?? "", flag)
        }
        var fields = parts.map { String($0).trimmingCharacters(in: .whitespaces) }
        var flag = false
        while fields.count > 2, let last = fields.last, isFlag(last) {
            if last.lowercased() == "no-resolve" { flag = true }
            fields.removeLast()
        }
        return (fields.first ?? "", fields.dropFirst().dropLast().joined(separator: ","),
                fields.dropFirst().last ?? "", flag)
    }

    private static func isFlag(_ field: String) -> Bool {
        switch field.lowercased() {
        case "src", "no-resolve": true
        default: false
        }
    }

    private static func trimASCII(_ field: Substring.UTF8View) -> String {
        var bytes = field
        while bytes.first == 32 || bytes.first == 9 { bytes.removeFirst() }
        while bytes.last == 32 || bytes.last == 9 { bytes.removeLast() }
        return String(decoding: bytes, as: UTF8.self)
    }
}

public struct RuleIndex: Sendable {
    public let rules: [RoutingRule]
    private let asciiRows: [Bool]
    public let kinds: [String]
    public let targets: [String]
    public private(set) var proxyCount = 0
    public private(set) var directCount = 0
    public private(set) var rejectCount = 0

    public static let empty = RuleIndex([])

    public init(_ lines: [String], format: RoutingRule.Format = .normalized) {
        self.init(lines, format: format, checkCancellation: {})
    }

    public init(_ lines: [String], format: RoutingRule.Format = .normalized,
                checkCancellation: () throws -> Void) rethrows {
        var rows = [RoutingRule]()
        var kinds = [String](), targets = [String]()
        var seenKinds = Set<String>(), seenTargets = Set<String>()
        var asciiRows = [Bool]()
        asciiRows.reserveCapacity(lines.count)
        rows.reserveCapacity(lines.count)
        for (offset, raw) in lines.enumerated() {
            if offset.isMultiple(of: 256) { try checkCancellation() }
            let rule = RoutingRule(number: offset + 1, raw: raw, format: format)
            asciiRows.append(raw.utf8.allSatisfy { $0 < 128 })
            rows.append(rule)
            if !rule.kind.isEmpty, seenKinds.insert(rule.kind).inserted { kinds.append(rule.kind) }
            if !rule.target.isEmpty, seenTargets.insert(rule.target).inserted { targets.append(rule.target) }
            switch rule.outcome {
            case .proxy: proxyCount += 1
            case .direct: directCount += 1
            case .reject: rejectCount += 1
            }
        }
        rules = rows
        self.asciiRows = asciiRows
        self.kinds = kinds
        self.targets = targets
    }

    public func filtered(query: String, kind: String?, target: String?) -> [RoutingRule] {
        filtered(query: query, kind: kind, target: target, checkCancellation: {})
    }

    public func filtered(query: String, kind: String?, target: String?,
                         checkCancellation: () throws -> Void) rethrows -> [RoutingRule] {
        try checkCancellation()
        var query = query.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        if query.isEmpty, kind == nil, target == nil { return rules }
        let ascii = query.utf8.allSatisfy { $0 < 128 }
        let normalized = query
        return try query.withUTF8 { needle in
            try rules.filter { rule in
                if rule.number.isMultiple(of: 256) { try checkCancellation() }
                if let kind, rule.kind != kind { return false }
                if let target, rule.target != target { return false }
                if needle.isEmpty { return true }
                var text = rule.raw.lowercased()
                if ascii, asciiRows[rule.number - 1] {
                    return text.withUTF8 { memmem($0.baseAddress, $0.count, needle.baseAddress, needle.count) != nil }
                }
                return text.contains(normalized)
            }
        }
    }
}
