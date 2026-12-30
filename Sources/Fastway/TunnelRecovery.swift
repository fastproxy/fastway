import FastwayCore
import Foundation

struct TunnelRetryBudget {
    let delays: [Duration]
    private(set) var attempts = 0
    private var recoveredAt: ContinuousClock.Instant?

    init(delays: [Duration] = [.seconds(5), .seconds(10), .seconds(20)]) {
        self.delays = delays
    }

    mutating func nextDelay() -> Duration? {
        recoveredAt = nil
        guard attempts < delays.count else { return nil }
        defer { attempts += 1 }
        return delays[attempts]
    }

    mutating func recovered(at time: ContinuousClock.Instant = .now) {
        recoveredAt = time
    }

    mutating func observedHealthy(at time: ContinuousClock.Instant = .now) {
        if let recoveredAt, time - recoveredAt >= .seconds(60) { reset() }
    }

    mutating func reset() {
        attempts = 0
        recoveredAt = nil
    }
}

extension TunnelRecord {
    var title: String {
        let action = switch event {
        case let .lost(reason): "连接中断 · \(reason.message)"
        case let .retry(attempt): "准备第 \(attempt) 次恢复"
        case let .failed(attempt, reason): "第 \(attempt) 次恢复失败 · \(reason.message)"
        case let .recovered(attempt): "第 \(attempt) 次恢复成功"
        case let .stopped(reason): "已停止 · \(reason.message)"
        case .exhausted: "已达重试上限"
        case .disabled: "自动恢复已关闭"
        case .cancelled: "已取消恢复"
        case .disconnected: "手动断开"
        case .switchedToProxy: "已切换到系统代理"
        case .quit: "请求退出 Fastway"
        case .cleanupFailed: "系统代理还原失败，需重试"
        }
        return "\(time.formatted(date: .numeric, time: .standard))    \(action)"
    }
}
