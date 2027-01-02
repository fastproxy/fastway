import Foundation
import Testing
import FastwayCore
import FastwayRules

struct InterfaceTests {
    @Test
    func serviceRoutesIncludeOptionalWebsiteAndTransport() throws {
        let json = Data("""
        [
          {"name":"Legacy","kind":"url-test","current":"A","nodes":[]},
          {"name":"Split","kind":"url-test","current":"A","website":"B","multiplexed":true,"nodes":[]},
          {"name":"Shared","kind":"url-test","current":"A","website":"A","multiplexed":false,"nodes":[]},
          {"name":"Pinned","kind":"url-test","current":"B","fixed":"B","nodes":[]}
        ]
        """.utf8)
        let groups = try JSONDecoder().decode([EngineSnapshot.Group].self, from: json)
        #expect(groups.map(\.usesSeparateWebsite) == [false, true, false, false])
        #expect(groups.map(\.multiplexed) == [nil, true, false, nil])
    }

    @Test
    func ruleSearchPreservesUnicodeWhitespaceAndEmptyFields() {
        let raw = "  DOMAIN , cafe\u{301}.test , 東京 , no-resolve  "
        let index = RuleIndex([raw, "DOMAIN,internal.test,Work", "DOMAIN,,A", "MATCH"], format: .verbatim)
        let rule = index.rules[0]
        #expect(rule.kind == "DOMAIN" && rule.target == "東京" && rule.skipsResolution)
        #expect(rule.condition == "café.test")
        #expect(rule.raw == raw)
        #expect(index.filtered(query: "café", kind: "DOMAIN", target: "東京") == [rule])
        #expect(index.filtered(query: "東京", kind: nil, target: nil) == [rule])
        #expect(index.filtered(query: ".test,w", kind: nil, target: "Work") == [index.rules[1]])
        #expect(index.filtered(query: ".test,w", kind: nil, target: "work").isEmpty)
        #expect(index.rules[2].condition.isEmpty)
        #expect(index.rules[3].target.isEmpty)
    }

    @Test
    func ruleIndexCancellationDoesNotPublishPartialRows() {
        let lines = Array(repeating: "DOMAIN,example.test,DIRECT", count: 20_000)
        #expect(throws: CancellationError.self) {
            try RuleIndex(lines, format: .verbatim) { throw CancellationError() }
        }
        let index = RuleIndex(lines)
        var checks = 0
        #expect(throws: CancellationError.self) {
            try index.filtered(query: "DOMAIN", kind: nil, target: nil) {
                checks += 1
                if checks == 3 { throw CancellationError() }
            }
        }
        #expect(index.filtered(query: "", kind: nil, target: "DIRECT").count == lines.count)
    }

    @Test
    func ruleDelimitersRemainSeparateFromCombiningMarksAndRegexClasses() {
        let name = "\u{301}route (east,west)"
        let condition = "\u{301}edge"
        let expression = #"^[(,]test[)]\([a-z]{1,3}\)$"#
        let lines = ["DOMAIN-KEYWORD,\(condition),\(name)", "PROCESS-NAME-REGEX,\(expression),\(name),no-resolve"]
        for format in [RoutingRule.Format.verbatim, .normalized] {
            let index = RuleIndex(lines, format: format)
            #expect(index.targets == [name])
            #expect(index.rules.map(\.kind) == ["DOMAIN-KEYWORD", "PROCESS-NAME-REGEX"])
            #expect(index.rules.map(\.condition) == [condition, expression])
            #expect(index.rules.map(\.skipsResolution) == [false, true])
        }
    }

    @Test
    func policyNamesKeepTheirNestedCommas() {
        let name = "Group (A,B)"
        let condition = "((NETWORK,tcp), (DOMAIN,resource.test))"
        let lines = [" AND , \(condition) , \(name) , no-resolve ", "DOMAIN,other.test,\(name)", "MATCH,\(name)"]
        for format in [RoutingRule.Format.verbatim, .normalized] {
            let index = RuleIndex(lines, format: format)
            #expect(index.rules.map(\.condition) == [condition, "other.test", ""])
            #expect(index.rules.map(\.skipsResolution) == [true, false, false])
            #expect(index.targets == [name])
            #expect(index.filtered(query: "", kind: nil, target: name).map(\.raw) == lines)
        }
    }

    @Test
    func nestedConditionsKeepTheirCommasAndOriginalText() {
        let raw = "AND,((DOMAIN-SUFFIX,example.net),(DST-PORT,443)),Work, no-resolve"
        let index = RuleIndex(Array(repeating: "MATCH,DIRECT", count: 380) + [raw, "MATCH,DIRECT"], format: .verbatim)
        let rule = index.rules[380]
        #expect(rule.kind == "AND")
        #expect(rule.condition == "((DOMAIN-SUFFIX,example.net),(DST-PORT,443))")
        #expect(rule.target == "Work")
        #expect(rule.number == 381)
        #expect(rule.skipsResolution)
        #expect(rule.raw == raw)
        #expect(index.filtered(query: "example.net", kind: "AND", target: "Work") == [rule])
        #expect(index.filtered(query: "example.net", kind: nil, target: "DIRECT").isEmpty)
        let fallback = index.rules[381]
        #expect(fallback.condition.isEmpty && fallback.target == "DIRECT")
    }

}
