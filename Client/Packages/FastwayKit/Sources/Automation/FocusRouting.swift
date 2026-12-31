public import Domain
public import Observation
public import Session

@Observable
public final class FocusRouting {
    private struct Override: Equatable {
        let mode: RoutingMode
        let previous: RoutingMode
    }

    @ObservationIgnored private let session: SessionStore
    @ObservationIgnored private var requested: RoutingMode?
    @ObservationIgnored private var pending: Task<Void, Never>?
    private var applied: Override?

    public init(session: SessionStore) {
        self.session = session
        observe()
    }

    public var isControllingMode: Bool { session.phase.isOnline && applied?.mode == session.mode }

    public func update(_ mode: RoutingMode?) async {
        requested = mode
        await schedule().value
    }

    private func observe() {
        withObservationTracking {
            _ = session.phase
        } onChange: { [weak self] in
            Task { @MainActor in
                self?.observe()
                self?.schedule()
            }
        }
    }

    @discardableResult
    private func schedule() -> Task<Void, Never> {
        let earlier = pending
        let task = Task {
            await earlier?.value
            await reconcile()
        }
        pending = task
        return task
    }

    private func reconcile() async {
        guard session.phase == .connected else {
            if !session.phase.isOnline && session.phase != .recoveringTunnel { applied = nil }
            return
        }
        if let requested {
            guard applied?.mode != requested else { return }
            let previous = applied.flatMap { $0.mode == session.mode ? $0.previous : nil } ?? session.mode
            applied = Override(mode: requested, previous: previous)
            if await session.setMode(requested)?.value != nil { applied = nil }
        } else if let override = applied {
            applied = nil
            if session.mode == override.mode { _ = await session.setMode(override.previous)?.value }
        }
    }
}
