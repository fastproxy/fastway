import Domain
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

    @Test func visitsShareOneParseAndFilteringPreservesTheDefaultResults() async {
        let display = RulesDisplay()
        let lines = index.rules.map(\.raw)
        async let first = display.load(lines, version: 1)
        async let second = display.load(lines, version: 1)
        let (source, again) = await (first, second)
        #expect(source === again)
        let filtered = await source.filtered(by: RuleQuery(target: "DIRECT"))
        #expect(filtered.results.rows.map(\.number) == [2, 5])
        #expect(display.snapshot(for: 1) === source)
        let restored = await display.load(lines, version: 1)
        #expect(restored === source)
        #expect(restored.results.rows == index.rules)
        #expect(restored.results.distribution.total.reject == 1)
    }

    @Test func newVersionHidesOldRulesAndDropsOnlyUnavailableFilters() async {
        let display = RulesDisplay()
        let previous = await display.load(index.rules.map(\.raw), version: 1)
        #expect(display.snapshot(for: 2) == nil)
        let next = await display.load(["DOMAIN,news.example.org,DIRECT"], version: 2)
        #expect(next !== previous)
        #expect(display.snapshot(for: 1) == nil)
        let query = RuleQuery(text: "news", kind: "DOMAIN-SUFFIX", target: "DIRECT")
        #expect(query.validated(in: next.index) == RuleQuery(text: "news", target: "DIRECT"))
        let empty = await display.load([], version: 3)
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
