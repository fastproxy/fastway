import CoreFoundation
import DesignSystem
import Domain
import Foundation
@testable import NodesFeature
import Testing

struct NodesPresentationTests {
    private let current = ProxyNode(name: "Tokyo", kind: "trojan", latency: .measured(47))
    private let other = ProxyNode(name: "Osaka", kind: "trojan", latency: .measured(83))

    @Test func nodeListAndChartShareTheDefaultOrderAndKeepTiesStable() {
        let untested = ProxyNode(name: "Unknown", kind: "vmess", latency: .untested)
        let equal = ProxyNode(name: "Nagoya", kind: "trojan", latency: current.latency)
        let nodes = [untested, other, current, equal]
        let initial = NodeRows(nodes, query: "   ", order: NodeRows.latencyOrder)
        #expect(initial.rows == [current, equal, other, untested])
        #expect(initial.byLatency == initial.rows)
        let filtered = NodeRows(nodes, query: "  TroJan  ", order: [KeyPathComparator(\ProxyNode.name)])
        #expect(filtered.rows == [equal, other, current])
        #expect(filtered.byLatency == [equal, current, other])
        #expect(NodeRows(nodes, query: "Missing", order: NodeRows.latencyOrder).byLatency.isEmpty)
    }

    @Test func nodeRowsAreReusedUntilTheFilterSortOrNodeDataChanges() {
        @ObservationIgnored let cache = NodeRowsCache()
        let nodes = [other, current]
        let initial = cache.rows(for: nodes, query: "", order: NodeRows.latencyOrder)
        #expect(cache.rows(for: nodes, query: "", order: NodeRows.latencyOrder) === initial)
        let byName = [KeyPathComparator(\ProxyNode.name)]
        #expect(cache.rows(for: nodes, query: "", order: byName).rows == [other, current])
        #expect(cache.rows(for: nodes, query: "Tokyo", order: byName).rows == [current])
        let updated = ProxyNode(name: current.name, kind: "trojan", latency: .measured(104))
        #expect(cache.rows(for: [other, updated], query: "Tokyo", order: byName).rows == [updated])
        #expect(cache.rows(for: [], query: "Tokyo", order: byName).byLatency.isEmpty)
    }

    @Test func originalOrderAndActivePrivateProtocolFollowTheVisibleRoute() {
        let gateway = ProxyNode(name: "Gateway", kind: "fastway-mtls", network: "h2", latency: .measured(18))
        let nodes = [other, gateway, current]
        let original = NodeRows(nodes, query: "", order: [])
        #expect(original.rows == nodes)
        #expect(original.byLatency == [gateway, current, other])
        @ObservationIgnored let cache = NodeRowsCache()
        let matching = cache.rows(for: nodes, query: "wireguard", order: [], route: "H2 + WireGuard")
        #expect(matching.rows == [gateway])
        #expect(cache.rows(for: nodes, query: "wireguard", order: [], route: nil).rows.isEmpty)
    }

    @Test func latencySummaryUsesAllFilteredMeasurementsRegardlessOfTableOrder() {
        let rows = (1...11).map { ProxyNode(name: "n\($0)", kind: "trojan", latency: .measured($0)) }
        let slow = ProxyNode(name: "Slow", kind: "vmess", latency: .measured(400))
        let timeout = ProxyNode(name: "Timeout", kind: "ss", latency: .timedOut)
        let list = NodeRows(rows + [slow, timeout], query: "", order: [KeyPathComparator(\ProxyNode.name)])
        #expect(list.medianMilliseconds == 7)
        #expect(list.missing == 1)
        #expect(list.overflow == 1)
        #expect(NodeRows(rows, query: "trojan", order: NodeRows.latencyOrder).medianMilliseconds == 6)
        #expect(NodeRows([timeout], query: "", order: NodeRows.latencyOrder).medianMilliseconds == nil)
        #expect(NodeRows([], query: "", order: NodeRows.latencyOrder).medianMilliseconds == nil)
    }

    @Test func pinAndRestoreRemainSeparateActions() {
        let automatic = ProxyGroup(name: "AUTO", kind: "url-test", current: current.name, nodes: [current, other])
        let pinned = ProxyGroup(
            name: "AUTO", kind: "url-test", current: current.name, pinned: current.name, nodes: [current, other]
        )
        #expect(automatic.missingPinNotice == nil)
        #expect(pinned.missingPinNotice == nil)
        #expect(automatic.canChoose(current))
        #expect(!automatic.canRestoreAutomatic)
        #expect(pinned.canRestoreAutomatic)
        #expect(!pinned.canChoose(current))
        #expect(pinned.canChoose(other))
    }

    @Test func aMissingPinnedNodeDoesNotPreventRestoringTheGroup() {
        let group = ProxyGroup(name: "AUTO", kind: "url-test", current: "Old", pinned: "Old", nodes: [other])
        #expect(group.currentNode == nil)
        #expect(group.missingPinNotice != nil)
        #expect(group.canRestoreAutomatic)
        #expect(group.canChoose(other))
    }

    @Test func aMissingPinNoticeClearsWhenTheUnmeasuredNodeReturns() {
        let untested = ProxyNode(name: "Offline", kind: "trojan", latency: .untested)
        let group = ProxyGroup(name: "AUTO", kind: "url-test", current: nil, pinned: untested.name, nodes: [untested])
        #expect(group.currentNode == nil)
        #expect(group.missingPinNotice == nil)
    }

    @Test func aManualGroupOnlyOffersAnotherAvailableNode() {
        let unavailable = ProxyNode(name: "Offline", kind: "trojan", latency: .timedOut, isAvailable: false)
        let manual = ProxyGroup(name: "Manual", kind: "select", current: current.name, nodes: [current, other, unavailable])
        #expect(!manual.canRestoreAutomatic)
        #expect(!manual.canChoose(current))
        #expect(!manual.canChoose(unavailable))
        #expect(manual.canChoose(other))
    }

    @Test func fasterDownloadsSortFirstAndUntestedNodesStayLast() {
        let fast = ProxyNode(name: "Fast", kind: "trojan", latency: .measured(90), engineID: 1)
        let slow = ProxyNode(name: "Slow", kind: "trojan", latency: .measured(40), engineID: 2)
        let failed = ProxyNode(name: "Failed", kind: "trojan", latency: .measured(30), engineID: 3)
        let results: [UInt64: DownloadTest] = [
            1: .measured(bytesPerSecond: 9_000_000), 2: .measured(bytesPerSecond: 2_000_000), 3: .failed
        ]
        let nodes = [failed, slow, fast].map { $0.tested(results) }
        let rows = NodeRows(nodes, query: "", order: [KeyPathComparator(\ProxyNode.downloadOrder)]).rows
        #expect(rows.map(\.name) == ["Fast", "Slow", "Failed"])
        #expect(current.tested(results) == current)
    }

    @Test func highLatencyIsMarkedWithoutFlatteningFastNodes() {
        #expect(!LatencyPlot.isOverflow(nil))
        #expect(!LatencyPlot.isOverflow(300))
        #expect(LatencyPlot.isOverflow(301))
        #expect(LatencyPlot.height(for: 1284, plotHeight: 64) == LatencyPlot.height(for: 300, plotHeight: 64))
        #expect(LatencyPlot.height(for: 47, plotHeight: 64) < LatencyPlot.height(for: 76, plotHeight: 64))
        #expect(LatencyPlot.height(for: 76, plotHeight: 64) < LatencyPlot.height(for: 148, plotHeight: 64))
    }
}
