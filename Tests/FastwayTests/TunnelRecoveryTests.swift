import Foundation
import Testing
@testable import FastwayCore

@Suite(.serialized)
@MainActor
struct TunnelRecoveryTests {
    @Test
    func boundedHistoryRejectsDamagedRecordsAndPassiveWriters() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: false)
        defer { try? FileManager.default.removeItem(at: root) }
        let config = root.appendingPathComponent("input.yaml")
        try """
        proxies:
          - {name: first, type: http, server: 127.0.0.1, port: 1}
          - {name: second, type: http, server: 127.0.0.1, port: 2}
        proxy-groups:
          - {name: Pick, type: select, proxies: [first, second]}
        rules:
          - MATCH,Pick
        """.write(to: config, atomically: true, encoding: .utf8)
        let store = ProfileStore(directory: root.appendingPathComponent("store"))
        let session = EngineSession(store: store, managesSystemProxy: false)
        try await session.importProfile(config)
        _ = try await session.start()
        defer { try? session.stop() }
        let file = store.directory.appendingPathComponent("tun-events.json")
        try Data(repeating: 0, count: 32769).write(to: file)
        #expect(store.tunnelEvents.isEmpty)
        for attempt in 1...35 {
            session.recordTunnelEvent(.retry(attempt: attempt))
        }
        let passive = EngineSession(store: store, managesSystemProxy: false)
        passive.recordTunnelEvent(.quit)
        #expect(store.tunnelEvents.count == 32)
        #expect(store.tunnelEvents.first?.event == .retry(attempt: 4))
        #expect(store.tunnelEvents.last?.event == .retry(attempt: 35))
    }
}
