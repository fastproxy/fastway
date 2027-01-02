public import Domain
import Foundation
public import Observation

@Observable
public final class PrivateServerStore {
    public enum Issue: Equatable, Sendable { case busy, unreadable, unconfirmed }

    public private(set) var status: PrivateServerStatus?
    public private(set) var isUnavailable = false
    public private(set) var pending: PrivateServerRequest?
    public private(set) var issue: Issue?

    @ObservationIgnored private let send: @MainActor (PrivateServerRequest) async throws -> PrivateServerStatus
    @ObservationIgnored private var task: Task<Void, Never>?
    @ObservationIgnored private var network: [String]?
    @ObservationIgnored private var changedNetwork: [String]?

    public init(send: @escaping @MainActor (PrivateServerRequest) async throws -> PrivateServerStatus) {
        self.send = send
    }

    isolated deinit { task?.cancel() }

    public func watchStatus() async {
        while !Task.isCancelled, !isUnavailable {
            refresh()
            try? await Task.sleep(for: .seconds(1))
        }
    }

    public func refresh() {
        guard task == nil, !isUnavailable else { return }
        run(.status)
    }

    public func observe(network current: [String]?) {
        guard let current else { return }
        guard let network else {
            self.network = current
            return
        }
        guard current != network, pending == nil, !isUnavailable else { return }
        changedNetwork = current
        submit(.resetHistory)
    }

    public func apply(_ policy: PrivatePolicy) {
        guard let status, status.policy != policy, status.availableModes.contains(policy.mode) else { return }
        if policy.mode == .manual && policy.protocolID == nil { return }
        if let id = policy.protocolID, !status.protocols.contains(where: { $0.id == id }) { return }
        submit(.select(policy))
    }

    public func compare(_ ids: Set<String>? = nil) {
        guard let status, !status.isRunning, !status.protocols.isEmpty else { return }
        guard let ids else {
            submit(.compare(nil))
            return
        }
        let ordered = status.protocols.map(\.id).filter(ids.contains)
        guard !ordered.isEmpty, ordered.count == ids.count else { return }
        submit(.compare(ordered))
    }

    public func cancelComparison() {
        guard status?.isRunning == true else { return }
        submit(.cancel)
    }

    private func submit(_ request: PrivateServerRequest) {
        guard pending == nil else { return }
        task?.cancel()
        pending = request
        issue = nil
        run(request)
    }

    private func run(_ request: PrivateServerRequest) {
        task = Task { [weak self, send] in
            let result: Result<PrivateServerStatus, any Error>
            do { result = .success(try await send(request)) } catch { result = .failure(error) }
            guard let self, !Task.isCancelled else { return }
            finish(request, result)
        }
    }

    private func finish(_ request: PrivateServerRequest, _ result: Result<PrivateServerStatus, any Error>) {
        switch result {
        case .success(let next):
            if status == nil || request != .status || !next.isRunning { issue = nil }
            if request == .resetHistory { network = changedNetwork }
            if status != next { status = next }
        case .failure(ClientError.requestFailed(404)):
            isUnavailable = true
            status = nil
        case .failure(ClientError.requestFailed(409)):
            issue = .busy
        case .failure:
            issue = request == .status ? .unreadable : .unconfirmed
            if request == .status { status = nil }
        }
        changedNetwork = nil
        pending = nil
        task = nil
    }
}
