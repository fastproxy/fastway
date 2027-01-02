import Domain
import FastwayRules
@testable import RulesFeature
import Testing

struct RuleResultsTests {
    private let index = RuleIndex([
        "DOMAIN-SUFFIX,example.org,AUTO",
        "DOMAIN-SUFFIX,news.example.org,DIRECT",
        "DOMAIN-SUFFIX,ads.example.org,REJECT",
        "DOMAIN,cdn.example.net,AUTO",
        "MATCH,DIRECT"
    ])

    @Test func indicatorCountsAndFiltersKeepOrderWithNestedFieldsAndFlags() {
        let index = RuleIndex([
            "  domain-suffix , a.example , Fast , SrC, NO-resolve  ",
            "AND, ((DOMAIN,host.test),(NETWORK,UDP)) , reject-drop, src",
            "IP-CIDR,10.0.0.0/8,Direct,no-resolve,src",
            "DOMAIN, a, , b, Fast",
            "FINAL,src"
        ])
        #expect(index.kinds == ["DOMAIN-SUFFIX", "AND", "IP-CIDR", "DOMAIN", "FINAL"])
        #expect(index.targets == ["Fast", "reject-drop", "Direct", "src"])
        #expect(index.rules.map(\.condition) == ["a.example", "((DOMAIN,host.test),(NETWORK,UDP))", "10.0.0.0/8", "a,,b", ""])
        #expect(index.rules.map(\.skipsResolution) == [true, false, true, false, false])
        #expect((index.proxyCount, index.directCount, index.rejectCount) == (3, 1, 1))
        let subset = RuleResults(index: index, query: RuleQuery(text: " DoMaIn ", target: "Fast"))
        #expect(subset.rows.map(\.number) == [1, 4])
        #expect(subset.distribution.total.proxy == 2)
    }

    @Test func textSearchKeepsUnicodeEquivalenceAndMatchesInsideASCIIFields() {
        let equivalent = ["K", "K"].map { RoutingRule(number: 1, raw: "DOMAIN,\($0).example,AUTO") }
        #expect(Set(equivalent).count == 1)
        let index = RuleIndex([
            "DOMAIN,cafe\u{301}.example,東京",
            "DOMAIN,CAFÉ.example,Local",
            "DOMAIN,plain.example,東京",
            "DOMAIN,plain.example,AUTO",
            "MATCH,AUTO"
        ])
        func matches(_ query: String) -> [Int] {
            index.filtered(query: query, kind: nil, target: nil).map(\.number)
        }
        #expect(matches("  Café  ") == [1, 2])
        #expect(matches("東京") == [1, 3])
        #expect(matches("IN.EXA") == [3, 4])
        #expect(matches("mAtCh,autO") == [5])
        #expect(matches("example,AUTO") == [4])
        #expect(matches("\n\t") == [1, 2, 3, 4, 5])
    }

    @Test func suggestionsRespectUnicodeLabelsAndRequireAQualifyingSuffix() {
        let index = RuleIndex([
            "DOMAIN-SUFFIX,test,AUTO", "DOMAIN-SUFFIX,bücher.test,AUTO", "DOMAIN-SUFFIX,shop.bücher.test,DIRECT"
        ])
        let host = "WWW.Shop.BÜCHER.test"
        let result = RuleResults(index: index, query: RuleQuery(text: host))
        #expect(result.suggestedText == "shop.bücher.test")
        #expect(RuleResults(index: index, query: RuleQuery(text: host, target: "AUTO")).suggestedText == "bücher.test")
        #expect(RuleResults(index: index, query: RuleQuery(text: "api.other.test")).suggestedText == nil)
    }

    @Test func rawTextPreservesWhitespaceFlagsAndFilteredOrder() {
        let lines = ["  DOMAIN,Host.Example ,DIRECT  ", "MATCH,Proxy", "IP-CIDR,10.0.0.0/8,DIRECT,no-resolve"]
        let rules = RuleResults(index: RuleIndex(lines), query: RuleQuery(target: "DIRECT"))
        #expect(rules.text(for: []) == "  DOMAIN,Host.Example ,DIRECT  \nIP-CIDR,10.0.0.0/8,DIRECT,no-resolve")
    }

    @Test func selectionFollowsFilteredOrderAndOnlyCopiesVisibleMatches() {
        let all = RuleResults(index: index, query: RuleQuery())
        #expect(all.position(of: 1) == 0)
        #expect(all.position(of: 5) == 4)
        #expect(all.position(of: 0) == nil)
        #expect(all.position(of: 6) == nil)
        let direct = RuleResults(index: index, query: RuleQuery(target: "DIRECT"))
        #expect(direct.position(of: 2) == 0)
        #expect(direct.position(of: 5) == 1)
        #expect(direct.position(of: 4) == nil)
        #expect(direct.text(for: [5, 3, 2]) == "DOMAIN-SUFFIX,news.example.org,DIRECT\nMATCH,DIRECT")
        #expect(direct.text(for: [5]) == "MATCH,DIRECT")
        #expect(direct.text(for: []) == direct.text(for: [2, 5]))
        #expect(RuleResults.empty.position(of: 1) == nil)
    }

    @Test func selectionTracksOneMarkerAndResetsWhenChangingPages() {
        let results = RuleResults(index: index, query: RuleQuery(target: "DIRECT"))
        let selection = RuleSelection()
        #expect(!selection.hasSelection)
        selection.ids = [5]
        #expect(selection.hasSelection)
        #expect(selection.position(in: results) == 1)
        selection.ids.insert(2)
        #expect(selection.hasSelection)
        #expect(selection.position(in: results) == nil)
        selection.ids.formIntersection([2])
        #expect(selection.position(in: results) == 0)
        selection.ids.removeAll()
        #expect(!selection.hasSelection)
        #expect(selection.position(in: results) == nil)
    }

    @Test func visitsShareOneParseAndFilteringPreservesTheDefaultResults() async throws {
        let display = RulesDisplay()
        let lines = index.rules.map(\.raw)
        async let first = display.load(lines, version: 1)
        async let second = display.load(lines, version: 1)
        let (source, again) = try await (first, second)
        #expect(source === again)
        let filtered = try await source.filtered(by: RuleQuery(target: "DIRECT"))
        #expect(filtered.results.rows.map(\.number) == [2, 5])
        #expect(display.snapshot(for: 1) === source)
        let restored = try await display.load(lines, version: 1)
        #expect(restored === source)
        #expect(restored.results.rows == index.rules)
        #expect(restored.results.distribution.total.reject == 1)
    }

    @Test func cancelledRequestCannotReinstateAnOldVersion() async throws {
        let display = RulesDisplay()
        let active = try await display.load(["MATCH,AUTO"], version: 2)
        let obsolete = Task { @MainActor in
            try await display.load(["MATCH,DIRECT"], version: 1)
        }
        obsolete.cancel()
        await #expect(throws: CancellationError.self) { try await obsolete.value }
        #expect(display.snapshot(for: 2) === active)
        #expect(display.snapshot(for: 1) == nil)
    }

    @Test func hiddenPageReleasesOldRowsAndKeepsSearchPreferences() async throws {
        let display = RulesDisplay()
        display.query = RuleQuery(text: "news")
        display.shown = try await display.load(["MATCH,AUTO"], version: 2)
        weak let loaded = display.shown
        display.selection.ids = [1]
        display.discardOldSnapshots(currentVersion: 2)
        #expect(display.shown === loaded && display.selection.hasSelection)
        display.discardOldSnapshots(currentVersion: 3)
        #expect(display.shown == nil && display.snapshot(for: 2) == nil)
        #expect(loaded == nil && !display.selection.hasSelection)
        #expect(display.query.text == "news")
    }

    @Test func newVersionHidesOldRulesAndDropsOnlyUnavailableFilters() async throws {
        let display = RulesDisplay()
        let previous = try await display.load(index.rules.map(\.raw), version: 1)
        #expect(display.snapshot(for: 2) == nil)
        let next = try await display.load(["DOMAIN,news.example.org,DIRECT"], version: 2)
        #expect(next !== previous)
        #expect(display.snapshot(for: 1) == nil)
        let query = RuleQuery(text: "news", kind: "DOMAIN-SUFFIX", target: "DIRECT")
        #expect(query.validated(in: next.index) == RuleQuery(text: "news", target: "DIRECT"))
        let empty = try await display.load([], version: 3)
        #expect(empty.results.rows.isEmpty)
        #expect(empty.index.targets.isEmpty)
        #expect(query.validated(in: empty.index) == RuleQuery(text: "news"))
    }

    @Test func suggestionIsTextOnlyAndRespectsBothFilters() {
        let query = RuleQuery(text: "  Api.News.Example.ORG  ")
        let result = RuleResults(index: index, query: query)
        #expect(result.rows.isEmpty)
        #expect(result.suggestedText == "news.example.org")
        var filtered = query
        filtered.target = "AUTO"
        #expect(RuleResults(index: index, query: filtered).suggestedText == "example.org")
        filtered.kind = "DOMAIN"
        #expect(RuleResults(index: index, query: filtered).suggestedText == nil)
    }

    @Test(arguments: [
        "example.org", "a.b.unknown", "api.cdn.example.net", "example..org", "foo..example.org",
        "https://api.example.org", "foo.example.org:443", "api.example.org/path", "127.0.0.1"
    ])
    func noSuggestionForExistingResultsOrInvalidAndUnlistedSuffixes(text: String) {
        let result = RuleResults(index: index, query: RuleQuery(text: text))
        #expect(result.suggestedText == nil)
    }

    @Test func filteredChartUsesOnlyVisibleRulesAndPreservesOriginalNumbers() {
        let result = RuleResults(index: index, query: RuleQuery(target: "DIRECT"))
        #expect(result.rows.map(\.number) == [2, 5])
        #expect(result.distribution.total.direct == 2)
        #expect(result.distribution.total.reject == 0)
        #expect(result.distribution.total.proxy == 0)
    }

    @Test func sparsePoliciesStayVisibleAndKeepTheirPointerInGroupedChart() {
        var lines = Array(repeating: "MATCH,AUTO", count: 20_001)
        let rejection = 9_999
        lines[rejection] = "DOMAIN,ads.example.org,REJECT"
        let chart = RuleResults(index: RuleIndex(lines), query: RuleQuery()).distribution
        let columns = 67
        let position = chart.columnIndex(forRow: rejection, columns: columns)
        let bucket = chart.column(position, of: columns)
        let stack = bucket.stack(height: 30, minimum: 4)
        #expect(stack.map(\.outcome) == [.proxy, .reject])
        #expect(stack.last.map { $0.height >= 4 } == true)
        #expect(abs(stack.reduce(0) { $0 + $1.height } - 30) < 0.001)
        #expect(bucket.reject == 1)
        #expect((0..<columns).reduce(0) { $0 + chart.column($1, of: columns).proxy } == 20_000)
        #expect(chart.columnIndex(forRow: 0, columns: columns) == 0)
        #expect(chart.columnIndex(forRow: lines.count - 1, columns: columns) == columns - 1)
    }
}
