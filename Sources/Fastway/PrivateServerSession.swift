import Foundation
import SystemConfiguration
import FastwayCore

extension PrivateTransports {
    static let pair = ["h2", "wireguard"]

    var hasPair: Bool { Self.pair.allSatisfy { id in rows.contains { $0.id == id } } }
    var availableModes: [Mode] { Mode.allCases.filter { $0 != .traffic || hasPair } }
    var activeIDs: [String] { mode == .traffic ? Self.pair : [selected] }

    struct Route: Equatable {
        let label: String
        let detail: String
        let summary: String
        let authentication: String
    }

    var route: Route {
        if mode == .traffic {
            return Route(label: "H2 + WireGuard", detail: mode.title, summary: "H2 + WireGuard",
                         authentication: "H2 · mTLS    /    WireGuard · 公钥认证")
        }
        let row = selectedRow
        let network = row?.udpEndpoint ?? (row?.isWireGuard == true ? "UDP" : "mTLS")
        return Route(label: selectedName, detail: "新连接 · \(network)", summary: row?.summary ?? selectedName,
                     authentication: row?.authentication ?? "")
    }

    var lastTrafficLabel: String? {
        guard mode == .traffic, negotiated != nil else { return nil }
        return switch trafficClass {
        case "general": "常规访问"
        case "ai": "AI"
        case "video": "视频"
        case "download": "下载"
        case "learned": "近期大流量"
        default: nil
        }
    }
}

extension PrivateTransports.Row {
    var isWireGuard: Bool { id == "wireguard" }
    var udpEndpoint: String? { udpPort.map { "UDP \($0)" } }

    var summary: String {
        if isWireGuard { return udpEndpoint.map { "\(label) · \($0)" } ?? label }
        return "\(label) · mTLS"
    }

    var authentication: String {
        isWireGuard ? "\(summary) · 公钥认证" : "TLS 1.3 · 双向证书认证 (mTLS)"
    }
}

extension EngineSnapshot {
    var privacyNode: Node? {
        guard quality != nil, providers.isEmpty else { return nil }
        return groups.lazy.compactMap { $0.nodes.first(where: \.isPrivacyMode) }.first
    }

    var hasPrivateServer: Bool {
        quality != nil && providers.isEmpty && !groups.contains { $0.kind == "adaptive" } && groups.contains { group in
            group.nodes.contains { $0.kind == "fastway-mtls" && $0.network == "h2" }
        }
    }
}

@MainActor
final class PrivateServerSession {
    typealias Request = PrivateTransports.Request
    private let fetch: @MainActor (Request) async throws -> PrivateTransports
    private var task: Task<Void, Never>?
    private var nextRefresh = ContinuousClock.now
    private var nextNetworkCheck = ContinuousClock.now
    private var network: [String]?
    private var resettingNetwork: [String]?
    private(set) var snapshot: PrivateTransports?
    private(set) var unavailable = false
    private(set) var pending: Request?
    private(set) var message: String?
    var onChange: (() -> Void)?

    init(fetch: @escaping @MainActor (Request) async throws -> PrivateTransports) {
        self.fetch = fetch
    }

    deinit { task?.cancel() }

    func refresh(force: Bool = false) {
        guard task == nil, !unavailable, force || ContinuousClock.now >= nextRefresh else { return }
        perform(.status)
    }

    func checkNetwork() {
        guard ContinuousClock.now >= nextNetworkCheck else { return }
        nextNetworkCheck = .now + .seconds(3)
        guard let store = SCDynamicStoreCreate(nil, "Fastway" as CFString, nil, nil),
              let state = SCDynamicStoreCopyValue(store, "State:/Network/Global/IPv4" as CFString) as? [String: Any],
              let name = state["PrimaryInterface"] as? String,
              let service = state["PrimaryService"] as? String,
              let address = SCDynamicStoreCopyValue(store, "State:/Network/Interface/\(name)/IPv4" as CFString) as? [String: Any],
              let ips = address["Addresses"] as? [String], !ips.isEmpty else { return }
        observeNetwork([name, service, state["Router"] as? String ?? ""] + ips.sorted())
    }

    func observeNetwork(_ current: [String]) {
        guard let network else {
            self.network = current
            return
        }
        guard current != network, pending == nil, !unavailable else { return }
        resettingNetwork = current
        task?.cancel()
        pending = .resetHistory
        perform(.resetHistory)
    }

    func send(_ command: Request) {
        guard let snapshot, pending == nil else { return }
        switch command {
        case .status, .resetHistory: return
        case .select(let policy):
            guard snapshot.policy != policy, snapshot.availableModes.contains(policy.mode) else { return }
            if let id = policy.protocol, !snapshot.rows.contains(where: { $0.id == id }) { return }
        case .compare(let ids):
            guard !snapshot.running, !snapshot.rows.isEmpty else { return }
            if let ids {
                let unique = Set(ids)
                guard !ids.isEmpty, unique.count == ids.count, unique.isSubset(of: snapshot.rows.map(\.id)) else { return }
            }
        case .cancel:
            guard snapshot.running else { return }
        }
        task?.cancel()
        pending = command
        message = nil
        perform(command)
        onChange?()
    }

    private func perform(_ command: Request) {
        task = Task { [weak self, fetch] in
            let previous = self?.snapshot
            let previousMessage = self?.message
            do {
                let result = try await fetch(command)
                guard let self, !Task.isCancelled else { return }
                if snapshot == nil || command != .status || !result.running { message = nil }
                if command == .resetHistory { network = resettingNetwork }
                snapshot = result
            } catch {
                guard let self, !Task.isCancelled else { return }
                switch error {
                case FastwayError.controller(404):
                    unavailable = true
                    snapshot = nil
                case FastwayError.controller(409):
                    message = "已有测速任务，请稍后重试。"
                default:
                    if command == .status {
                        message = "暂时无法读取协议状态，正在重试。"
                        snapshot = nil
                    } else {
                        message = "无法确认操作结果，请核对最新状态后重试。"
                    }
                }
            }
            guard let self else { return }
            resettingNetwork = nil
            pending = nil
            task = nil
            nextRefresh = .now + .seconds(1)
            if command != .status || unavailable || previous != snapshot || previousMessage != message {
                onChange?()
            }
        }
    }
}
