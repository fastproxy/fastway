public import Domain
public import Session

public enum AutomationError: Error, Equatable, Sendable {
    case client(ClientError)
    case notConnected, needsRecovery, unknownGroup, unknownNode, manualGroup, noSubscription, timedOut, busy
}

public final class ConnectionAutomation {
    private let session: SessionStore

    public init(session: SessionStore) { self.session = session }

    public func start(arguments: [String]) async {
        await session.start()
        guard arguments.dropFirst().elementsEqual(["--connect"]), session.phase == .disconnected,
              session.notice == nil, session.hasProfile, session.canToggleConnection else { return }
        _ = await session.connect()?.value
    }

    public func currentSession() async -> SessionStore {
        await session.start()
        await session.settled()
        return session
    }

    public func connect() async throws {
        let session = await currentSession()
        switch session.phase {
        case .connected: return
        case .needsRecovery: throw AutomationError.needsRecovery
        case .disconnected:
            guard session.hasProfile else { throw AutomationError.client(.missingProfile) }
            try await finish(session.connect())
        case .connecting, .switchingTransport, .recoveringTunnel, .disconnecting: throw AutomationError.busy
        }
    }

    public func disconnect() async throws {
        let session = await currentSession()
        guard session.phase != .disconnected else { return session.cancelAuthorization() }
        try await finish(session.disconnect())
    }

    public func setMode(_ mode: RoutingMode) async throws {
        let session = try await connectedSession()
        guard session.mode != mode else { return }
        try await finish(session.setMode(mode))
    }

    public func setTransport(_ transport: Transport) async throws {
        let session = await currentSession()
        guard session.phase != .needsRecovery else { throw AutomationError.needsRecovery }
        if transport == .systemProxy { session.cancelAuthorization() }
        guard session.transport != transport else { return }
        guard session.canChangeTransport else { throw AutomationError.busy }
        guard session.phase == .connected else {
            session.setTransport(transport)
            return
        }
        try await finish(session.setTransport(transport))
    }

    public func select(node: String, in group: String) async throws {
        let session = try await connectedSession()
        guard let group = session.catalog.group(named: group) else { throw AutomationError.unknownGroup }
        guard group.nodes.contains(where: { $0.name == node && $0.isAvailable }) else { throw AutomationError.unknownNode }
        try await finish(session.select(node: node, in: group.name))
    }

    public func selectAutomatically(in group: String) async throws {
        let session = try await connectedSession()
        guard let group = session.catalog.group(named: group) else { throw AutomationError.unknownGroup }
        guard group.allowsAutomatic else { throw AutomationError.manualGroup }
        guard group.pinned != nil else { return }
        try await finish(session.select(node: nil, in: group.name))
    }

    public func measure(node: String, in group: String) async throws -> Int {
        let session = try await connectedSession()
        guard let current = session.catalog.group(named: group) else { throw AutomationError.unknownGroup }
        guard current.nodes.contains(where: { $0.name == node }) else { throw AutomationError.unknownNode }
        try await finish(session.measure(node: node, in: group))
        let measured = session.catalog.group(named: group)?.nodes.first { $0.name == node }
        guard let milliseconds = measured?.milliseconds else { throw AutomationError.timedOut }
        return milliseconds
    }

    public func refreshSubscriptions() async throws {
        let session = await currentSession()
        guard session.phase != .needsRecovery else { throw AutomationError.needsRecovery }
        guard session.phase != .recoveringTunnel else { throw AutomationError.busy }
        guard !session.usesStandbyProfile else { throw AutomationError.noSubscription }
        if session.phase == .connected {
            guard !session.catalog.providers.isEmpty else { throw AutomationError.noSubscription }
            for provider in session.catalog.providers { try await finish(session.refresh(provider: provider.name)) }
        } else {
            guard !session.subscriptions.isEmpty else { throw AutomationError.noSubscription }
            try await finish(session.refreshSavedSubscriptions())
        }
    }

    private func connectedSession() async throws -> SessionStore {
        let session = await currentSession()
        guard session.phase == .connected else { throw AutomationError.notConnected }
        return session
    }

    private func finish(_ task: Task<ClientError?, Never>?) async throws {
        guard let task else { throw AutomationError.busy }
        if let failure = await task.value { throw AutomationError.client(failure) }
    }
}
