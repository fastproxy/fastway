public import Foundation

public struct TunnelLogEntry: Identifiable, Equatable, Sendable {
    public enum Event: Equatable, Sendable {
        case lost(TunnelFault), retry(Int), failed(Int, TunnelFault), recovered(Int), stopped(TunnelFault)
        case exhausted, disabled, cancelled, disconnected, switchedToProxy, quit, cleanupFailed
    }

    public let id: Int
    public let date: Date
    public let event: Event

    public init(id: Int, date: Date, event: Event) {
        self.id = id
        self.date = date
        self.event = event
    }

    public var title: String {
        switch event {
        case .lost: tr("TUN interrupted")
        case .retry(let attempt): tr("Recovery attempt \(attempt) started")
        case .failed(let attempt, _): tr("Recovery attempt \(attempt) failed")
        case .recovered: tr("TUN recovered")
        case .stopped: tr("TUN stopped")
        case .exhausted: tr("Recovery attempts used up")
        case .disabled: tr("Automatic recovery is off")
        case .cancelled: tr("Recovery canceled")
        case .disconnected: tr("Disconnected")
        case .switchedToProxy: tr("Switched to System Proxy")
        case .quit: tr("Fastway quit")
        case .cleanupFailed: tr("System Proxy Not Restored")
        }
    }

    public var reason: String? {
        switch event {
        case .lost(let fault), .failed(_, let fault), .stopped(let fault): fault.message
        default: nil
        }
    }

    public var isProblem: Bool {
        switch event {
        case .lost, .failed, .stopped, .exhausted, .cleanupFailed: true
        default: false
        }
    }
}
