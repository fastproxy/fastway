import Domain
import Fixtures
import Session
import Testing

struct PrivateServerTests {
    private func eventually(_ condition: () -> Bool) async throws {
        let deadline = ContinuousClock.now + .seconds(3)
        while !condition(), ContinuousClock.now < deadline { try await Task.sleep(for: .milliseconds(2)) }
        try #require(condition())
    }

    @Test func onlyTheSelectedSupportedProtocolsAreCompared() async throws {
        let engine = FixtureEngine(.privateServer)
        let store = PrivateServerStore(send: engine.privateServer)
        store.refresh()
        try await eventually { store.status != nil }
        store.apply(.init(mode: .traffic, protocolID: nil))
        store.apply(.init(mode: .manual, protocolID: nil))
        store.apply(.init(mode: .manual, protocolID: "missing"))
        store.compare([])
        store.compare(["h2", "missing"])
        store.cancelComparison()
        #expect(store.pending == nil && engine.privateRequests.isEmpty)
        store.compare(["tuic", "h2"])
        store.compare()
        store.refresh()
        try await eventually { store.status?.isRunning == true }
        store.compare()
        store.cancelComparison()
        try await eventually { store.status?.isRunning == false }
        #expect(engine.privateRequests == [.compare(["h2", "tuic"]), .cancel])
    }

    @Test func lateStatusCannotUndoManualSelection() async throws {
        let engine = FixtureEngine(.privateServer)
        var reads = 0
        var returned = false
        var pause: CheckedContinuation<Void, Never>?
        let store = PrivateServerStore { request in
            let response = try await engine.privateServer(request)
            if request == .status {
                reads += 1
                if reads == 2 {
                    await withCheckedContinuation { pause = $0 }
                    returned = true
                }
            }
            return response
        }
        store.refresh()
        try await eventually { store.status != nil }
        store.refresh()
        defer { pause?.resume() }
        try await eventually { pause != nil }
        let manual = PrivatePolicy(mode: .manual, protocolID: "tuic")
        store.apply(manual)
        store.refresh()
        store.apply(.init(mode: .standard, protocolID: nil))
        try await eventually { store.status?.policy == manual }
        pause?.resume()
        pause = nil
        try await eventually { returned }
        #expect(reads == 2 && store.status?.policy == manual)
        #expect(engine.privateRequests == [.select(manual)])
    }

    @Test func failedCommandsPreserveConfirmedStatusAndMissingEndpointStopsPolling() async throws {
        let engine = FixtureEngine(.privateServer)
        let responses: [Int?] = [nil, 409, 503, 503, 404]
        var requests = 0
        let store = PrivateServerStore { request in
            requests += 1
            if let code = responses[min(requests, responses.count) - 1] { throw ClientError.requestFailed(code) }
            return try await engine.privateServer(request)
        }
        store.refresh()
        try await eventually { store.status != nil }
        let saved = store.status
        store.compare()
        try await eventually { store.issue == .busy }
        #expect(store.status == saved)
        store.apply(.init(mode: .standard, protocolID: nil))
        try await eventually { store.issue == .unconfirmed }
        #expect(store.status == saved)
        store.refresh()
        try await eventually { store.issue == .unreadable }
        #expect(store.status == nil && !store.isUnavailable)
        store.refresh()
        try await eventually { store.isUnavailable }
        await store.watchStatus()
        #expect(store.status == nil && requests == 5)
    }
}
