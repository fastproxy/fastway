public import Domain
import FastwayCore
public import Foundation

public final class EngineAdapter: EngineService {
    let session: EngineSession
    private var client: EngineClient?
    private var previous: FastwayCore.EngineSnapshot?
    private var catalog: (revision: UInt64, value: Catalog)?
    private var epoch = 0
    private var snapshotRequest = 0
    private var observedRequest = 0
    private let defaults: UserDefaults
    public let supportsTransportChanges: Bool

    public convenience init() throws {
        self.init(session: EngineSession(store: try ProfileStore.applicationSupport()), defaults: .standard)
    }

    public convenience init(isolatedDirectory: URL, defaults: UserDefaults = .standard) {
        let store = ProfileStore(directory: isolatedDirectory)
        self.init(session: EngineSession(store: store, managesSystemProxy: false), defaults: defaults, supportsTransportChanges: false)
    }

    init(session: EngineSession, defaults: UserDefaults, supportsTransportChanges: Bool = true) {
        self.supportsTransportChanges = supportsTransportChanges
        self.session = session
        self.defaults = defaults
    }

    public var profileName: String? {
        session.store.name.map { $0 == "自定义配置" ? ProfileImportPreview.unnamed : Subscription.title(for: $0) }
    }
    public var defaultRefreshMinutes: Int { session.store.refreshMinutes }
    public var dataDirectory: URL { session.store.directory }
    public var requiresCleanup: Bool { session.requiresCleanup }
    public var isRunning: Bool { session.isRunning }
    public var activeTransport: Transport { session.usesTunnel ? .tunnel : .systemProxy }

    public var hasRememberedSelections: Bool { session.hasRememberedSelections }
    public var rememberedGroups: Set<String> {
        guard let previous, hasRememberedSelections else { return [] }
        return Set(previous.groups.filter { session.remembers($0) }.map(\.name))
    }

    public var preferredTransport: Transport {
        get { supportsTransportChanges && defaults.bool(forKey: EngineSession.tunnelPreference) ? .tunnel : .systemProxy }
        set {
            guard supportsTransportChanges else { return }
            defaults.set(newValue == .tunnel, forKey: EngineSession.tunnelPreference)
        }
    }

    private static let automaticRecoveryKey = "Fastway.AutomaticallyRecoverTUN"

    public var automaticallyRecoverTunnel: Bool {
        get { supportsTransportChanges && (defaults.object(forKey: Self.automaticRecoveryKey) as? Bool ?? true) }
        set {
            guard supportsTransportChanges else { return }
            defaults.set(newValue, forKey: Self.automaticRecoveryKey)
        }
    }

    public var tunnelFault: TunnelFault? { session.tunnelIssue.map(TunnelFault.init) }

    public var tunnelLog: [TunnelLogEntry] {
        session.store.tunnelEvents.enumerated().reversed().map { TunnelLogEntry(id: $0.offset, $0.element) }
    }

    public func confirmTunnelLoss() async -> TunnelFault? {
        guard let observed = session.tunnelIssue else { return nil }
        let started = epoch
        session.recordTunnelEvent(.lost(reason: observed))
        let confirmed = await session.confirmTunnelExit(observed)
        guard !Task.isCancelled, epoch == started, observed != confirmed else { return TunnelFault(observed) }
        session.recordTunnelEvent(.lost(reason: confirmed), replacingLoss: observed)
        return TunnelFault(confirmed)
    }

    public func recoverTunnel(after delay: Duration, attempt: Int) async throws {
        guard supportsTransportChanges, session.usesTunnel else { throw TunnelRecoveryFailure.unavailable(nil) }
        let started = epoch
        session.recordTunnelEvent(.retry(attempt: attempt))
        do {
            try await session.recoverTunnel(after: delay)
            try Task.checkCancellation()
            guard epoch == started else { throw CancellationError() }
            if let issue = session.tunnelIssue { throw issue }
            session.recordTunnelEvent(.recovered(attempt: attempt))
        } catch {
            guard epoch == started, !Task.isCancelled else { throw CancellationError() }
            let failure = error as? TunnelIssue ?? .serviceUnavailable
            session.recordTunnelEvent(.failed(attempt: attempt, reason: failure))
            switch failure {
            case .coreExited, .recoveryHelperExited, .serviceUnavailable:
                throw TunnelRecoveryFailure.unavailable(TunnelFault(failure))
            default: throw TunnelRecoveryFailure.retryable(TunnelFault(failure))
            }
        }
    }

    public func recordTunnelEvent(_ event: TunnelEvent) {
        let record: TunnelRecord.Event = switch event {
        case .stopped(let fault): .stopped(reason: TunnelIssue.allCases.first { TunnelFault($0) == fault } ?? .serviceUnavailable)
        case .disabled: .disabled
        case .cancelled: .cancelled
        case .exhausted: .exhausted
        case .disconnected: .disconnected
        case .quit: .quit
        case .switchedToProxy: .switchedToProxy
        }
        session.recordTunnelEvent(record)
    }

    public var health: EngineHealth {
        if !session.isRunning { return .engineExited }
        if session.recoveryFailed { return .recoveryLost }
        if session.tunnelFailed { return .tunnelLost }
        return session.ownsSystemProxy ? .healthy : .proxyOverridden
    }

    public func recover() throws {
        do { try session.recover() } catch { throw ClientError(error) }
    }

    public var tunnelNeedsAuthorization: Bool { supportsTransportChanges && session.tunnelNeedsInstallation }

    public func authorizeTunnel() async throws {
        try await translated { try await session.installTunnelService(prompt: TunnelAuthorization.systemPrompt) }
    }

    public func connect() async throws -> Domain.EngineSnapshot {
        let usesTunnel = preferredTransport == .tunnel
        return try await translated {
            do {
                let (client, snapshot) = try await session.start(usingTunnel: usesTunnel)
                self.client = client
                epoch += 1
                catalog = nil
                return adopt(snapshot)
            } catch TunnelIssue.coreExited where !usesTunnel, TunnelIssue.recoveryHelperExited where !usesTunnel {
                throw ClientError.engineStartFailed
            }
        }
    }

    public func disconnect() throws {
        do {
            try session.stop()
            client = nil
            epoch += 1
            previous = nil
            catalog = nil
        } catch {
            throw ClientError(error)
        }
    }

    public func setTransport(_ transport: Transport) async throws {
        guard supportsTransportChanges else { throw ClientError.tunnelFailed(.switchUnavailable) }
        try await translated { try await session.setTunnelEnabled(transport == .tunnel) }
    }

    public func snapshot() async throws -> Domain.EngineSnapshot {
        try await translated {
            let current = try connected()
            let started = epoch
            snapshotRequest += 1
            let request = snapshotRequest
            let next = try await current.snapshot(since: previous)
            guard started == epoch else { throw CancellationError() }
            return accept(next, request: request)
        }
    }

    func accept(_ next: FastwayCore.EngineSnapshot, request: Int) -> Domain.EngineSnapshot {
        if request <= observedRequest, let previous, let catalog {
            return Domain.EngineSnapshot(previous, catalog: catalog.value)
        }
        observedRequest = request
        session.companyVPN?.observe(next)
        return adopt(next)
    }

    public func setMode(_ mode: Domain.RoutingMode) async throws {
        try await translated { try await connected().setMode(.init(mode)) }
    }

    public func select(node: String?, in group: String) async throws {
        try await translated {
            let started = epoch
            let changed = previous?.groups.first { $0.name == group }?.fixed != node
            try await connected().choose(node, group: group)
            guard epoch == started else { throw CancellationError() }
            if changed { try session.forgetSelection(group: group) }
        }
    }

    public func remember(node: String, in group: String, enabled: Bool) async throws {
        try await translated {
            guard let current = previous?.groups.first(where: { $0.name == group }), current.fixed == node else {
                throw ClientError.savedSelectionUnavailable
            }
            try await session.remember(current, enabled: enabled)
        }
    }

    public func clearRememberedSelections() throws {
        guard !isRunning else { throw ClientError.anotherInstanceRunning }
        do { try session.forgetSelection() } catch { throw ClientError(error) }
    }

    public func measure(node: String, in group: String) async throws {
        try await translated { _ = try await connected().probe(node: node, group: group) }
    }

    public func measureDownload(node: ProxyNode, in group: String) async throws -> Double {
        guard let id = node.engineID else { throw ClientError.unknown("") }
        return try await translated {
            try await connected().measureDownload(node: node.name, group: group, id: id) * 1_000_000
        }
    }

    public func measure(group: String, progress: @escaping @MainActor @Sendable (Int, Int) -> Void) async throws {
        try await translated { try await connected().probe(group: group, progress: progress) }
    }

    public func importProfile(
        _ url: URL, script: URL?, confirm: @MainActor (ProfileImportPreview) -> Bool
    ) async throws {
        try await translated {
            let size = try url.resourceValues(forKeys: [.fileSizeKey]).fileSize ?? 0
            guard size <= 20 * 1024 * 1024 else { throw ClientError.profileTooLarge }
            try await session.importProfile(url, script: script) { preview in
                confirm(ProfileImportPreview(
                    replacing: profileName, nodes: preview.proxies, groups: preview.groups,
                    rules: preview.rules, warnings: preview.warnings
                ))
            }
        }
    }

    public func subscriptions() async throws -> [Subscription] {
        try await translated(.subscriptionUnreadable) {
            try await session.subscriptionSettings().map(Subscription.init)
        }
    }

    public func savedCatalog() async throws -> Catalog {
        try await translated { Catalog(try await session.subscriptionCatalog()) }
    }

    public func refreshSavedCatalog(provider: String) async throws -> Catalog {
        try await translated { Catalog(try await session.subscriptionCatalog(refreshing: provider)) }
    }

    public func refresh(provider: String) async throws {
        try await translated { try await connected().refresh(provider: provider) }
    }

    public func changeSubscription(_ change: SubscriptionChange) async throws {
        switch change {
        case .add(let address, let minutes):
            try await translated(.subscriptionEditFailed) {
                try await session.addSubscription(address: address, minutes: minutes)
            }
        case .update(let source, let address, let minutes):
            try await translated(.invalidSubscription) {
                try await session.setSubscription(address: address, minutes: minutes, provider: source.name)
            }
        case .remove(let source):
            try await translated(.subscriptionEditFailed) { try await session.removeSubscription(provider: source.name) }
        case .policy(let policy):
            try await translated(.subscriptionEditFailed) { try await session.setAutoPolicy(policy == .adaptive ? .adaptive : .urlTest) }
        }
    }

    public func privateServer(_ request: PrivateServerRequest) async throws -> PrivateServerStatus {
        try await translated { PrivateServerStatus(try await connected().privateTransports(.init(request))) }
    }

    public func networkIdentity() -> [String]? {
        PhysicalNetwork.identity()
    }

    private func connected() throws -> EngineClient {
        guard let client else { throw CancellationError() }
        return client
    }

    private func adopt(_ snapshot: FastwayCore.EngineSnapshot) -> Domain.EngineSnapshot {
        previous = snapshot
        let mapped: Catalog
        if let catalog, catalog.revision == snapshot.catalogRevision {
            mapped = catalog.value
        } else {
            mapped = Catalog(snapshot.catalog)
            catalog = (snapshot.catalogRevision, mapped)
        }
        return Domain.EngineSnapshot(snapshot, catalog: mapped)
    }

    private func translated<Value>(
        _ profileFailure: ClientError = .invalidProfile, _ operation: () async throws -> Value
    ) async throws -> Value {
        do {
            return try await operation()
        } catch is CancellationError {
            throw CancellationError()
        } catch let error as ClientError {
            throw error
        } catch {
            throw ClientError(error, profileFailure: profileFailure)
        }
    }
}
