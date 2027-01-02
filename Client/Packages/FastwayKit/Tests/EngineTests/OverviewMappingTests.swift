import Domain
@testable import Engine
import FastwayCore
import Foundation
import Testing

struct OverviewMappingTests {
    @Test func lateSnapshotCannotReplaceANewerPinOrTrafficTotals() throws {
        let folder = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: folder) }
        let engine = EngineAdapter(isolatedDirectory: folder)
        func snapshot(_ revision: Int, pin: String) throws -> FastwayCore.EngineSnapshot {
            let data = Data("""
            {"mode":"rule","proxyPort":7890,"uploadTotal":1,"downloadTotal":\(revision),"activeCount":1,
             "groups":[{"name":"AUTO","kind":"select","fixed":"\(pin)","nodes":[]}],"providers":[],
             "unsupportedCount":0,"rules":["MATCH,AUTO"],"catalogRevision":\(revision),"rulesRevision":1}
            """.utf8)
            return try JSONDecoder().decode(FastwayCore.EngineSnapshot.self, from: data)
        }
        let newer = try engine.accept(snapshot(2, pin: "New"), request: 2)
        let late = try engine.accept(snapshot(1, pin: "Old"), request: 1)
        #expect(late.catalog.defaultGroup?.pinned == "New")
        #expect(late.catalog == newer.catalog)
        #expect(late.counters.downloaded == 2)
        let latest = try engine.accept(snapshot(3, pin: "Last"), request: 3)
        #expect(latest.catalog.defaultGroup?.pinned == "Last")
    }

    @Test func primaryQualitySeparatesReuseRetriesAndTakeovers() throws {
        let input = Data("""
        {"successes":7,"failures":1,"standbyRecoveries":2,"preconnectHits":8,"medianDialMs":55,
         "tcpFailures":0,"tlsFailures":1,"quicFailures":1,"connectFailures":1,"backoffWaits":5}
        """.utf8)
        let result = ConnectionQuality(try JSONDecoder().decode(FastwayCore.EngineSnapshot.Quality.self, from: input))
        #expect(result.attempts == 10)
        #expect(result.successes == 7)
        #expect(result.standbyRecoveries == 2)
        #expect(result.failures == 1)
        #expect(result.medianMilliseconds == 55)
        #expect(result.preconnectHits == 8)
        #expect(result.tcpFailures == 0)
        #expect(result.tlsFailures == 1)
        #expect(result.quicFailures == 1)
        #expect(result.connectFailures == 1)
        #expect(result.backoffWaits == 5)
    }

    @Test func preconnectionAloneHasNoDialSamplesOrFailureBreakdown() throws {
        let data = Data(#"{"successes":0,"failures":0,"standbyRecoveries":0,"preconnectHits":3}"#.utf8)
        let quality = ConnectionQuality(try JSONDecoder().decode(FastwayCore.EngineSnapshot.Quality.self, from: data))
        #expect(quality.attempts == 0)
        #expect(quality.preconnectHits == 3)
        #expect(quality.medianMilliseconds == nil)
        #expect(quality.tcpFailures == nil)
        #expect(quality.tlsFailures == nil)
        #expect(quality.quicFailures == nil)
        #expect(quality.connectFailures == nil)
        #expect(quality.backoffWaits == nil)
    }

    @Test func adaptiveGroupsDoNotEnablePrivateProtocolSelection() {
        let node = ProxyNode(name: "Test", kind: "fastway-mtls", network: "h2", latency: .untested)
        func supportsSelection(kind: String) -> Bool {
            let group = ProxyGroup(name: "AUTO", kind: kind, current: node.name, nodes: [node])
            return Domain.EngineSnapshot(
                mode: .rule, proxyPort: 1, counters: .zero, catalog: Catalog(groups: [group], providers: []),
                catalogRevision: 1, rules: [], rulesRevision: 1,
                quality: .init(successes: 0, failures: 0, standbyRecoveries: 0, medianMilliseconds: nil)
            ).supportsPrivateServer
        }
        #expect(supportsSelection(kind: "select"))
        #expect(!supportsSelection(kind: "adaptive"))
    }

    @Test func nodeHealthCountsEachEngineIDOnceAcrossGroups() {
        let timedOut = ProxyNode(name: "A", kind: "http", latency: .timedOut, engineID: 1)
        let measured = ProxyNode(name: "A", kind: "http", latency: .measured(25), engineID: 1)
        let unavailable = ProxyNode(name: "B", kind: "http", latency: .unsupported, isAvailable: false, engineID: 2)
        let untested = ProxyNode(name: "C", kind: "http", latency: .untested, engineID: 3)
        let direct = ProxyNode(name: "DIRECT", kind: "direct", latency: .notApplicable, isBuiltIn: true)
        let first = ProxyGroup(name: "AUTO", kind: "adaptive", current: "REJECT", nodes: [timedOut, unavailable])
        let second = ProxyGroup(name: "Other", kind: "select", current: "A", nodes: [measured, direct, untested])
        let health = Catalog(groups: [first, second], providers: []).nodeHealth
        #expect(first.hasNoAdaptiveRoute)
        #expect(!second.hasNoAdaptiveRoute)
        #expect(health.count == 3)
        #expect(health.available == 2)
        #expect(health.tested == 1)
        #expect(health.passed == 1)
    }
}
