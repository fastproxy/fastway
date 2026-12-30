import Foundation
import OSLog

package struct TunnelRecord: Codable {
    package enum Event: Codable, Equatable {
        case lost(reason: TunnelIssue)
        case retry(attempt: Int)
        case failed(attempt: Int, reason: TunnelIssue)
        case recovered(attempt: Int)
        case stopped(reason: TunnelIssue)
        case exhausted, disabled, cancelled, disconnected, switchedToProxy, quit, cleanupFailed
    }

    package let time: Date
    package let event: Event
    static let limit = 32
}

extension ProfileStore {
    fileprivate var tunnelEventsURL: URL { directory.appendingPathComponent("tun-events.json") }

    package var tunnelEvents: [TunnelRecord] {
        let fd = open(tunnelEventsURL.path, O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC)
        guard fd >= 0 else { return [] }
        let file = FileHandle(fileDescriptor: fd, closeOnDealloc: true)
        var info = stat()
        let decoder = JSONDecoder()
        decoder.dateDecodingStrategy = .iso8601
        guard fstat(fd, &info) == 0, info.st_mode & S_IFMT == S_IFREG, info.st_size <= 32768,
              let data = try? file.read(upToCount: 32768),
              let records = try? decoder.decode([TunnelRecord].self, from: data) else { return [] }
        return Array(records.suffix(TunnelRecord.limit))
    }
}

extension EngineSession {
    package func recordTunnelEvent(_ event: TunnelRecord.Event, replacingLoss observed: TunnelIssue? = nil) {
        guard requiresCleanup else { return }
        var records = store.tunnelEvents
        var time = Date()
        if let observed, records.last?.event == .lost(reason: observed) {
            time = records.removeLast().time
        }
        records.append(TunnelRecord(time: time, event: event))
        let encoder = JSONEncoder()
        encoder.dateEncodingStrategy = .iso8601
        encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
        do {
            try writePrivate(encoder.encode(records.suffix(TunnelRecord.limit)), to: store.tunnelEventsURL)
        } catch {
            Logger(subsystem: "com.aiomni.fastway", category: "TUN").error("无法保存 TUN 事件记录。")
        }
    }
}
