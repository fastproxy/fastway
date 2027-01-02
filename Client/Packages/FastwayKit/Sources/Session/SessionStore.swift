public import Domain
public import Foundation
public import Observation
import OSLog

@Observable
public final class SessionStore {
    public struct Measurement: Equatable, Sendable {
        public let completed: Int
        public let total: Int
        public var fraction: Double { total == 0 ? 0 : Double(completed) / Double(total) }
    }

    public private(set) var phase: ConnectionPhase = .disconnected
    public private(set) var transport: Transport
    public private(set) var recoveryAttempt = 0
    public private(set) var recoveryFault: TunnelFault?
    public var recoveryLimit: Int { Self.recoveryDelays.count }
    public var automaticallyRecoverTunnel: Bool {
        didSet {
            engine.automaticallyRecoverTunnel = automaticallyRecoverTunnel
            if !automaticallyRecoverTunnel && phase == .recoveringTunnel { disconnect() }
        }
    }
    public private(set) var profileName: String?
    public private(set) var hasRememberedSelections: Bool
    public private(set) var rememberedGroups: Set<String> = []
    public private(set) var savingSelection = false
    public private(set) var connectedSince: Date?
    public private(set) var mode: RoutingMode = .rule
    public private(set) var proxyPort: Int?
    public private(set) var catalog: Catalog = .empty
    public private(set) var rules: [String] = []
    public private(set) var rulesVersion = 0
    public private(set) var standby: StandbyStatus?
    public private(set) var quality: ConnectionQuality?
    public private(set) var subscriptions: [Subscription] = []
    public private(set) var notice: SessionNotice?
    public private(set) var operationNotice: SessionNotice?
    public private(set) var authorization: TunnelAuthorization?
    public private(set) var isEditingProfile = false
    public private(set) var isImporting = false
    public private(set) var refreshingProviders: Set<String> = []
    public private(set) var measurements: [String: Measurement] = [:]
    public private(set) var measuringNodes: Set<String> = []
    public private(set) var downloads: [UInt64: DownloadTest] = [:]
    public private(set) var privateServer: PrivateServerStore?
    public private(set) var companyVPNSettings: CompanyVPNSettings?
    public private(set) var companyVPNUnreadable = false
    public private(set) var companyVPNStatus: CompanyVPNState = .disconnected
    public var companyVPNDraft = CompanyVPNDraft(nil)
    private var companyLoginAvailable = false
    public let traffic = TrafficMeter()

    @ObservationIgnored public var onUnexpectedDisconnect: ((SessionNotice) -> Void)?
    @ObservationIgnored public var onAuthorizationRequired: (() -> Void)?
    @ObservationIgnored private var authorizationTask: Task<Void, Never>?

    @ObservationIgnored private let engine: any EngineService
    @ObservationIgnored private let pollInterval: Duration
    @ObservationIgnored private let logger = Logger(subsystem: "com.aiomni.fastway", category: "session")
    private static let recoveryDelays: [Duration] = [.seconds(5), .seconds(10), .seconds(20)]
    @ObservationIgnored private var recoveredAt: ContinuousClock.Instant?
    @ObservationIgnored private var recoveryTask: Task<Void, Never>?
    @ObservationIgnored private var pollTask: Task<Void, Never>?
    @ObservationIgnored private var measurementTasks: [String: Task<ClientError?, Never>] = [:]
    @ObservationIgnored private var downloadTask: Task<ClientError?, Never>?
    @ObservationIgnored private var downloadSequence = 0
    @ObservationIgnored private var importTask: Task<ClientError?, Never>?
    @ObservationIgnored private var startTask: Task<Void, Never>?
    @ObservationIgnored private var generation = 0
    @ObservationIgnored private var requestSequence = 0
    @ObservationIgnored private var appliedSequence = 0
    @ObservationIgnored private var catalogVersion = 0
    @ObservationIgnored private var profileRead = 0
    @ObservationIgnored private var catalogRevision: UInt64?
    @ObservationIgnored private var rulesRevision: UInt64?
    @ObservationIgnored private var missedPolls = 0
    @ObservationIgnored private var engineWarning: EngineWarning?

    public init(engine: any EngineService, pollInterval: Duration = .seconds(1)) {
        self.engine = engine
        automaticallyRecoverTunnel = engine.automaticallyRecoverTunnel
        self.pollInterval = pollInterval
        hasRememberedSelections = engine.hasRememberedSelections
        transport = engine.preferredTransport
        profileName = engine.profileName
        loadCompanyVPN()
    }

    public var hasProfile: Bool { profileName != nil }
    public var connectionTitle: String { phase.statusTitle(notice: notice, standby: standby) }
    public var recoveryProgress: String { ConnectionPhase.recoveryProgress(max(1, recoveryAttempt), of: recoveryLimit) }
    public var connectionActionTitle: String { phase.actionTitle(notice: notice) }
    public var dataDirectory: URL { engine.dataDirectory }
    public var defaultRefreshMinutes: Int { engine.defaultRefreshMinutes }
    public var tunnelLog: [TunnelLogEntry] { engine.tunnelLog }
    public var onlySubscription: Subscription? { subscriptions.count == 1 ? subscriptions.first : nil }
    public var isTestingDownload: Bool { downloads.values.contains(.testing) }
    public var usesStandbyProfile: Bool { catalog.standbyUntil != nil }
    public var isBusy: Bool { (phase.isChanging && phase != .recoveringTunnel) || isEditingProfile }
    public var canEditProfile: Bool { phase == .disconnected && !isEditingProfile && authorization != .waiting }
    public var canChangeTransport: Bool {
        engine.supportsTransportChanges && !isEditingProfile
            && (phase == .disconnected || (phase == .connected && !companyVPNActive))
    }

    public var companyVPNActive: Bool { companyVPNStatus.active }
    public var canConnectCompanyVPN: Bool {
        phase == .connected && companyVPNSettings != nil && !companyVPNActive && companyLoginAvailable
    }

    public func saveCompanyVPN(_ settings: CompanyVPNSettings?) throws {
        guard canEditProfile else { throw CompanyVPNIssue.busy }
        try engine.saveCompanyVPN(settings)
        companyVPNSettings = settings
        companyVPNUnreadable = false
        companyVPNDraft = CompanyVPNDraft(settings)
        if notice == .connectionFailed(.companyVPNConfiguration) { notice = nil }
    }

    public func connectCompanyVPN(keyPassword: String, password: String) throws {
        defer { syncCompanyVPN() }
        guard canConnectCompanyVPN, engine.canConnectCompanyVPN else { throw CompanyVPNIssue.unavailable }
        try engine.connectCompanyVPN(keyPassword: keyPassword, password: password)
    }

    public func disconnectCompanyVPN() throws {
        guard phase == .connected, companyVPNActive, companyVPNStatus != .stopping else { return }
        defer { syncCompanyVPN() }
        try engine.disconnectCompanyVPN()
    }

    private func loadCompanyVPN() {
        do {
            companyVPNSettings = try engine.companyVPNSettings()
            companyVPNUnreadable = false
        } catch {
            companyVPNSettings = nil
            companyVPNUnreadable = true
        }
        companyVPNDraft = CompanyVPNDraft(companyVPNSettings)
    }

    private func syncCompanyVPN() {
        let state = phase.isOnline ? engine.companyVPNStatus : .disconnected
        if companyVPNStatus != state { companyVPNStatus = state }
        let available = phase == .connected && companyVPNSettings != nil && !state.active && engine.canConnectCompanyVPN
        if companyLoginAvailable != available { companyLoginAvailable = available }
    }

    public var canToggleConnection: Bool {
        guard !isBusy else { return false }
        return phase == .needsRecovery || phase == .connected || hasProfile
    }

    public var currentNode: ProxyNode? {
        mode == .direct || standby?.state == .active ? nil : catalog.defaultGroup?.currentNode
    }

    public func start() async {
        let task = startTask ?? Task { await restore() }
        startTask = task
        await task.value
    }

    public func settled() async {
        while isBusy, !Task.isCancelled { try? await Task.sleep(for: .milliseconds(50)) }
    }

    private func restore() async {
        do {
            try engine.recover()
        } catch {
            present(.recoveryFailed(ClientError.wrap(error)))
            if engine.requiresCleanup { phase = .needsRecovery }
        }
        guard hasProfile else { return }
        await loadProfileDetails()
    }

    public func toggleConnection() {
        switch phase {
        case .disconnected: connect()
        case .connected, .needsRecovery, .recoveringTunnel: disconnect()
        case .connecting, .switchingTransport, .disconnecting: break
        }
    }

    @discardableResult
    public func connect() -> Task<ClientError?, Never>? {
        guard phase == .disconnected, canToggleConnection else { return nil }
        if transport == .tunnel, engine.tunnelNeedsAuthorization { return requestAuthorization() }
        cancelAuthorization()
        let pending = authorizationTask
        generation += 1
        phase = .connecting
        notice = nil
        operationNotice = nil
        return Task {
            await pending?.value
            do {
                let snapshot = try await engine.connect()
                resetRevisions()
                resetRecoveryBudget()
                transport = engine.activeTransport
                phase = .connected
                connectedSince = .now
                loadCompanyVPN()
                apply(snapshot, sampled: true)
                startPolling()
                logger.info("Connected")
                return nil
            } catch {
                let failure = ClientError.wrap(error)
                phase = engine.requiresCleanup ? .needsRecovery : .disconnected
                loadCompanyVPN()
                readSavedSelections()
                present(.connectionFailed(failure))
                if phase == .disconnected, failure == .tunnelFailed(.serviceUnavailable) {
                    authorization = .failed(failure)
                    onAuthorizationRequired?()
                }
                await loadSavedCatalog()
                return failure
            }
        }
    }

    @discardableResult
    public func disconnect() -> Task<ClientError?, Never>? {
        guard phase == .connected || phase == .needsRecovery || phase == .recoveringTunnel else { return nil }
        if phase == .recoveringTunnel {
            engine.recordTunnelEvent(automaticallyRecoverTunnel ? .cancelled : .disabled)
        } else if phase == .connected && transport == .tunnel {
            engine.recordTunnelEvent(.disconnected)
        }
        recoveryTask?.cancel()
        phase = .disconnecting
        generation += 1
        return Task {
            do {
                try engine.disconnect()
                finishConnection(notice: nil)
                return nil
            } catch {
                let failure = ClientError.wrap(error)
                finishConnection(notice: .recoveryFailed(failure), needsRecovery: true)
                return failure
            }
        }
    }

    private func requestAuthorization() -> Task<ClientError?, Never> {
        if authorization != .waiting { authorization = .explaining }
        onAuthorizationRequired?()
        return Task { .tunnelAuthorizationRequired }
    }

    public func authorizeTunnel() {
        guard authorization != nil, authorization != .waiting else { return }
        authorization = .waiting
        let pending = authorizationTask
        authorizationTask = Task {
            await pending?.value
            await settled()
            do {
                try Task.checkCancellation()
                try await engine.authorizeTunnel()
                await settled()
                guard !Task.isCancelled else { return }
                authorizationTask = nil
                authorization = nil
                if phase == .connected { setTransport(.tunnel) } else { connect() }
            } catch {
                guard !Task.isCancelled else { return }
                authorizationTask = nil
                authorization = .failed(ClientError.wrap(error))
            }
        }
    }

    public func cancelAuthorization() {
        authorizationTask?.cancel()
        if authorization != nil { authorization = nil }
    }

    public func connectWithSystemProxy() {
        guard phase == .disconnected else { return cancelAuthorization() }
        setTransport(.systemProxy)
        connect()
    }

    public func prepareForQuit() throws {
        cancelAuthorization()
        if transport == .tunnel && (phase == .connected || phase == .recoveringTunnel) {
            engine.recordTunnelEvent(.quit)
        }
        generation += 1
        recoveryTask?.cancel()
        pollTask?.cancel()
        cancelOperations()
        do {
            try engine.disconnect()
        } catch {
            finishConnection(notice: .recoveryFailed(ClientError.wrap(error)), needsRecovery: true)
            throw error
        }
    }

    @discardableResult
    public func setTransport(_ next: Transport) -> Task<ClientError?, Never>? {
        guard canChangeTransport, !(next == .tunnel && transport == .tunnel) else { return nil }
        if phase == .connected, next == .tunnel, transport != .tunnel, engine.tunnelNeedsAuthorization {
            return requestAuthorization()
        }
        cancelAuthorization()
        guard next != transport else { return nil }
        guard phase == .connected else {
            transport = next
            engine.preferredTransport = next
            return nil
        }
        let previous = transport
        transport = next
        phase = .switchingTransport
        clearDownloads()
        operationNotice = nil
        let current = generation
        return Task {
            defer { if current == generation { syncCompanyVPN() } }
            do {
                try await engine.setTransport(next)
                guard current == generation else { return nil }
                resetRecoveryBudget()
                transport = engine.activeTransport
                engine.preferredTransport = transport
                if transport == .systemProxy { engine.recordTunnelEvent(.switchedToProxy) }
                if notice == .proxyOverridden { notice = nil }
                phase = .connected
                return nil
            } catch {
                let failure = ClientError.wrap(error)
                guard current == generation else { return failure }
                transport = engine.isRunning ? engine.activeTransport : previous
                switch engine.health {
                case .engineExited: end(with: .engineExited)
                case .recoveryLost: end(with: .recoveryLost)
                case .tunnelLost: end(with: .tunnelLost(engine.tunnelFault))
                case .healthy, .proxyOverridden:
                    if failure == .tunnelWithdrawalTimeout {
                        end(with: .tunnelLost(.withdrawalTimeout))
                    } else {
                        phase = .connected
                        if next == .tunnel, failure == .tunnelFailed(.serviceUnavailable) {
                            authorization = .failed(failure)
                            onAuthorizationRequired?()
                        } else {
                            operationNotice = .operationFailed(failure)
                        }
                    }
                }
                return failure
            }
        }
    }

    @discardableResult
    public func setMode(_ mode: RoutingMode) -> Task<ClientError?, Never>? {
        guard mode != self.mode else { return nil }
        return perform { try await $0.setMode(mode) }
    }

    @discardableResult
    public func select(node: String?, in group: String) -> Task<ClientError?, Never>? {
        guard !savingSelection else { return nil }
        return perform { try await $0.select(node: node, in: group) }
    }

    @discardableResult
    public func remember(node: String, in group: String, enabled: Bool) -> Task<ClientError?, Never>? {
        guard phase == .connected, !savingSelection else { return nil }
        savingSelection = true
        return perform({ try await $0.remember(node: node, in: group, enabled: enabled) }, finished: {
            $0.savingSelection = false
            $0.readSavedSelections()
        })
    }

    public func clearRememberedSelections() {
        guard canEditProfile else { return }
        do {
            try engine.clearRememberedSelections()
            readSavedSelections()
            if notice == .connectionFailed(.savedSelectionUnavailable) { notice = nil }
            operationNotice = nil
        } catch {
            operationNotice = .operationFailed(ClientError.wrap(error))
        }
    }

    private func readSavedSelections() {
        hasRememberedSelections = engine.hasRememberedSelections
        rememberedGroups = engine.rememberedGroups
    }

    @discardableResult
    public func measure(node: String, in group: String) -> Task<ClientError?, Never>? {
        guard phase == .connected, measuringNodes.insert(node).inserted else { return nil }
        return perform({ try await $0.measure(node: node, in: group) }, finished: { $0.measuringNodes.remove(node) })
    }

    public func measure(group: String) {
        guard phase == .connected, measurementTasks[group] == nil,
              let count = catalog.group(named: group)?.nodes.count, count > 0 else { return }
        measurements[group] = Measurement(completed: 0, total: count)
        let current = generation
        measurementTasks[group] = perform({ [weak self] engine in
            try await engine.measure(group: group) { completed, total in
                guard let self, self.generation == current else { return }
                let next = Measurement(completed: completed, total: total)
                if self.measurements[group] != next { self.measurements[group] = next }
            }
        }, finished: {
            $0.measurementTasks[group] = nil
            $0.measurements[group] = nil
        })
    }

    public func cancelMeasurement(group: String) { measurementTasks[group]?.cancel() }

    @discardableResult
    public func measureDownload(node: ProxyNode, in group: String) -> Task<ClientError?, Never>? {
        guard phase == .connected, node.canTestDownload, let id = node.engineID, downloadTask == nil,
              catalog.group(named: group)?.nodes.contains(where: {
                  $0.engineID == id && $0.name == node.name && $0.canTestDownload
              }) == true else { return nil }
        downloads[id] = .testing
        downloadSequence += 1
        let sequence = downloadSequence
        let current = generation
        let task = Task<ClientError?, Never> {
            let result: Result<Double, ClientError>
            do {
                try Task.checkCancellation()
                result = .success(try await engine.measureDownload(node: node, in: group))
            } catch {
                result = .failure(ClientError.wrap(error))
            }
            guard current == generation, sequence == downloadSequence else { return nil }
            downloadTask = nil
            guard !Task.isCancelled else {
                downloads[id] = nil
                return nil
            }
            switch result {
            case .success(let rate):
                downloads[id] = .measured(bytesPerSecond: rate)
                return nil
            case .failure(let failure):
                downloads[id] = .failed
                return failure
            }
        }
        downloadTask = task
        return task
    }

    private func clearDownloads() {
        downloadTask?.cancel()
        downloadTask = nil
        downloads.removeAll()
    }

    @discardableResult
    public func importProfile(
        _ url: URL, script: URL? = nil, confirm: @escaping @MainActor (ProfileImportPreview) -> Bool
    ) -> Task<ClientError?, Never>? {
        guard canEditProfile else { return nil }
        isImporting = true
        let task = editProfile(success: .profileImported) { [weak self] engine in
            defer { self?.isImporting = false }
            try await engine.importProfile(url, script: script) { preview in
                self?.isImporting = false
                return confirm(preview)
            }
        }
        importTask = task
        return task
    }

    public func cancelImport() {
        guard isImporting else { return }
        importTask?.cancel()
    }

    public var canAddSubscription: Bool {
        canEditProfile && !usesStandbyProfile && (!hasProfile || subscriptions.first?.addGroup != nil)
    }

    public func canRemoveSubscription(_ source: Subscription) -> Bool {
        canEditProfile && !usesStandbyProfile && !hasRememberedSelections
            && subscriptions.count > 1 && source.canRemove && subscriptions.contains(source)
    }

    @discardableResult
    public func changeSubscription(
        _ change: SubscriptionChange, confirmingPinReset: Bool = false
    ) -> Task<ClientError?, Never>? {
        guard canEditProfile, !usesStandbyProfile else { return nil }
        switch change {
        case .add(let address, let minutes):
            guard canAddSubscription else { return nil }
            return saveSubscription(address: address, minutes: minutes, source: nil)
        case .update(let source, let address, let minutes):
            guard subscriptions.contains(source) else { return nil }
            let replacement = address == source.address ? nil : address
            guard replacement == nil || !hasRememberedSelections || confirmingPinReset else { return nil }
            return saveSubscription(address: replacement, minutes: minutes, source: source)
        case .remove(let source):
            guard canRemoveSubscription(source) else { return nil }
            return editProfile(success: .subscriptionRemoved) { try await $0.changeSubscription(change) }
        case .policy(let policy):
            guard let current = subscriptions.first?.autoPolicy, current != policy else { return nil }
            return editProfile(success: .subscriptionPolicySaved) { try await $0.changeSubscription(change) }
        }
    }

    private func saveSubscription(address: String?, minutes: Int, source: Subscription?) -> Task<ClientError?, Never>? {
        editProfile(success: .subscriptionSaved(minutes: minutes)) { [subscriptions] engine in
            guard Subscription.refreshRange.contains(minutes) else { throw ClientError.invalidSubscription }
            if let address {
                guard Subscription.isValid(address: address) else { throw ClientError.invalidSubscription }
                guard !subscriptions.contains(where: { $0.address == address }) else { throw ClientError.subscriptionExists }
            }
            if let source {
                try await engine.changeSubscription(.update(source, address: address, minutes: minutes))
            } else {
                guard let address else { throw ClientError.invalidSubscription }
                try await engine.changeSubscription(.add(address: address, minutes: minutes))
            }
        }
    }

    public func canRefresh(provider: String) -> Bool {
        guard !refreshingProviders.contains(provider), !usesStandbyProfile else { return false }
        if phase == .connected { return catalog.providers.contains { $0.name == provider } }
        return canEditProfile && subscriptions.contains { $0.name == provider }
    }

    @discardableResult
    public func refresh(provider: String) -> Task<ClientError?, Never>? {
        guard canRefresh(provider: provider) else { return nil }
        guard phase == .connected else { return refreshSaved([provider]) }
        if refreshingProviders.isEmpty { operationNotice = nil }
        refreshingProviders.insert(provider)
        return perform({ try await $0.refresh(provider: provider) }, refreshing: provider, finished: { $0.refreshingProviders.remove(provider) })
    }

    @discardableResult
    public func refreshSavedSubscriptions() -> Task<ClientError?, Never>? {
        guard canEditProfile, !usesStandbyProfile, !subscriptions.isEmpty else { return nil }
        return refreshSaved(subscriptions.map(\.name))
    }

    private func refreshSaved(_ providers: [String]) -> Task<ClientError?, Never> {
        isEditingProfile = true
        operationNotice = nil
        refreshingProviders = Set(providers)
        let pending = authorizationTask
        return Task {
            defer {
                refreshingProviders.removeAll()
                isEditingProfile = false
            }
            await pending?.value
            var failure: (provider: String, error: ClientError)?
            for provider in providers {
                do {
                    publish(try await engine.refreshSavedCatalog(provider: provider))
                } catch {
                    if failure == nil { failure = (provider, ClientError.wrap(error)) }
                }
                refreshingProviders.remove(provider)
            }
            if let failure {
                operationNotice = .refreshFailed(provider: failure.provider, error: failure.error)
                return failure.error
            }
            operationNotice = .subscriptionRefreshed
            return nil
        }
    }

    public func dismissNotice() { notice = nil }
    public func dismissOperationNotice() { operationNotice = nil }

    @discardableResult
    private func editProfile(
        success: SessionNotice, _ operation: @escaping (any EngineService) async throws -> Void
    ) -> Task<ClientError?, Never>? {
        guard canEditProfile else { return nil }
        isEditingProfile = true
        operationNotice = nil
        let pending = authorizationTask
        return Task {
            defer { isEditingProfile = false }
            await pending?.value
            do {
                try await operation(engine)
                profileName = engine.profileName
                publish(.empty)
                subscriptions = []
                await loadProfileDetails()
                notice = nil
                if operationNotice == nil { operationNotice = success }
                return nil
            } catch is CancellationError {
                return nil
            } catch {
                let failure = ClientError.wrap(error)
                operationNotice = .operationFailed(failure)
                return failure
            }
        }
    }

    private func loadProfileDetails() async {
        profileRead += 1
        let read = profileRead
        readSavedSelections()
        do {
            let sources = try await engine.subscriptions()
            guard read == profileRead else { return }
            subscriptions = sources
        } catch {
            guard read == profileRead else { return }
            operationNotice = .operationFailed(ClientError.wrap(error))
        }
        await loadSavedCatalog()
    }

    private func loadSavedCatalog() async {
        guard phase == .disconnected || phase == .needsRecovery, hasProfile else { return }
        let version = catalogVersion
        guard let saved = try? await engine.savedCatalog(), version == catalogVersion, !phase.isOnline else { return }
        publish(saved)
    }

    @discardableResult
    private func perform(
        _ operation: @escaping (any EngineService) async throws -> Void,
        refreshing provider: String? = nil,
        finished: @escaping (SessionStore) -> Void = { _ in }
    ) -> Task<ClientError?, Never>? {
        guard phase == .connected else { return nil }
        let current = generation
        return Task {
            defer { if current == generation { finished(self) } }
            do {
                try await operation(engine)
                guard current == generation, phase.isOnline else { return nil }
                if case .operationFailed = operationNotice { operationNotice = nil }
                try await readSnapshot(sampled: false)
                if provider != nil, current == generation, phase.isOnline, operationNotice == nil {
                    operationNotice = .subscriptionRefreshed
                }
                return nil
            } catch {
                let failure = ClientError.wrap(error)
                guard current == generation, phase.isOnline, !Task.isCancelled, !(error is CancellationError) else { return failure }
                operationNotice = provider.map { .refreshFailed(provider: $0, error: failure) } ?? .operationFailed(failure)
                try? await readSnapshot(sampled: false)
                return failure
            }
        }
    }

    private func startPolling() {
        pollTask?.cancel()
        let current = generation
        pollTask = Task { [weak self, pollInterval] in
            while !Task.isCancelled {
                try? await Task.sleep(for: pollInterval)
                guard let self, !Task.isCancelled, self.generation == current else { return }
                await self.poll()
            }
        }
    }

    private func poll() async {
        if phase == .recoveringTunnel {
            switch engine.health {
            case .engineExited: end(with: .engineExited)
            case .recoveryLost: end(with: .recoveryLost)
            default: break
            }
            return
        }
        guard phase == .connected else { return }
        switch engine.health {
        case .healthy:
            if notice == .proxyOverridden { notice = nil }
        case .proxyOverridden:
            if companyLoginAvailable { companyLoginAvailable = false }
            if notice != .proxyOverridden { present(.proxyOverridden) }
        case .engineExited: return end(with: .engineExited)
        case .recoveryLost: return end(with: .recoveryLost)
        case .tunnelLost:
            guard transport == .tunnel else { return end(with: .tunnelLost(engine.tunnelFault)) }
            return beginTunnelRecovery()
        }
        let current = generation
        do {
            try await readSnapshot(sampled: true)
            guard current == generation, phase == .connected else { return }
            if let recoveredAt, ContinuousClock.now - recoveredAt >= .seconds(60) { resetRecoveryBudget() }
            missedPolls = 0
        } catch {
            guard current == generation, phase == .connected else { return }
            traffic.recordGap()
            missedPolls += 1
            if missedPolls >= 3 { end(with: .engineUnresponsive) }
        }
    }

    private func resetRecoveryBudget() {
        recoveryAttempt = 0
        recoveredAt = nil
    }

    private func beginTunnelRecovery() {
        generation += 1
        let current = generation
        cancelOperations()
        traffic.interruptSampling()
        operationNotice = nil
        recoveredAt = nil
        recoveryFault = engine.tunnelFault
        phase = .recoveringTunnel
        companyLoginAvailable = false
        startPolling()
        recoveryTask = Task {
            let confirmed = await engine.confirmTunnelLoss()
            guard current == generation, !Task.isCancelled else { return }
            if let confirmed { recoveryFault = confirmed }
            guard automaticallyRecoverTunnel else {
                engine.recordTunnelEvent(.disabled)
                return end(with: .tunnelLost(recoveryFault), isRecorded: true)
            }
            while recoveryAttempt < recoveryLimit {
                let delay = Self.recoveryDelays[recoveryAttempt]
                recoveryAttempt += 1
                do {
                    try await engine.recoverTunnel(after: delay, attempt: recoveryAttempt)
                    guard current == generation, !Task.isCancelled else { return }
                    recoveredAt = .now
                    recoveryTask = nil
                    recoveryFault = nil
                    missedPolls = 0
                    phase = .connected
                    if companyVPNSettings != nil { try? await readSnapshot(sampled: false) }
                    return
                } catch {
                    guard current == generation, !Task.isCancelled else { return }
                    if engine.health == .engineExited { return end(with: .engineExited) }
                    if engine.health == .recoveryLost { return end(with: .recoveryLost) }
                    switch error {
                    case TunnelRecoveryFailure.retryable(let fault):
                        if let fault { recoveryFault = fault }
                    case TunnelRecoveryFailure.unavailable(let fault):
                        return end(with: .tunnelLost(fault ?? recoveryFault))
                    default:
                        return end(with: .tunnelLost(recoveryFault))
                    }
                }
            }
            engine.recordTunnelEvent(.exhausted)
            end(with: .tunnelLost(recoveryFault), isRecorded: true)
        }
    }

    private func end(with reason: SessionNotice, isRecorded: Bool = false) {
        if !isRecorded, transport == .tunnel || phase == .switchingTransport, let fault = reason.tunnelFault {
            engine.recordTunnelEvent(.stopped(fault))
        }
        generation += 1
        logger.error("Connection ended unexpectedly")
        do {
            try engine.disconnect()
            finishConnection(notice: reason)
            onUnexpectedDisconnect?(reason)
        } catch {
            let failure = SessionNotice.recoveryFailed(ClientError.wrap(error))
            finishConnection(notice: failure, needsRecovery: true)
            onUnexpectedDisconnect?(failure)
        }
    }

    private func readSnapshot(sampled: Bool) async throws {
        requestSequence += 1
        let request = requestSequence
        let current = generation
        let next = try await engine.snapshot()
        guard generation == current, phase.isOnline, request > appliedSequence else { return }
        appliedSequence = request
        apply(next, sampled: sampled)
    }

    private func apply(_ snapshot: EngineSnapshot, sampled: Bool) {
        syncCompanyVPN()
        if mode != snapshot.mode { mode = snapshot.mode }
        if proxyPort != snapshot.proxyPort { proxyPort = snapshot.proxyPort }
        if standby != snapshot.standby { standby = snapshot.standby }
        if quality != snapshot.quality { quality = snapshot.quality }
        if catalogRevision != snapshot.catalogRevision {
            catalogRevision = snapshot.catalogRevision
            publish(snapshot.catalog)
            readSavedSelections()
        }
        if rulesRevision != snapshot.rulesRevision {
            rulesRevision = snapshot.rulesRevision
            if rules != snapshot.rules {
                rules = snapshot.rules
                rulesVersion += 1
            }
        }
        if engineWarning != snapshot.warning {
            engineWarning = snapshot.warning
            if let warning = snapshot.warning {
                present(.engine(warning))
            } else if case .engine = notice {
                notice = nil
            }
        }
        if sampled { traffic.record(snapshot.counters) } else { traffic.update(snapshot.counters) }
        if privateServer == nil, snapshot.supportsPrivateServer {
            privateServer = PrivateServerStore { [engine] in try await engine.privateServer($0) }
        }
        privateServer?.observe(network: engine.networkIdentity())
    }

    private func cancelOperations() {
        for task in measurementTasks.values { task.cancel() }
        measurementTasks.removeAll()
        measurements.removeAll()
        measuringNodes.removeAll()
        refreshingProviders.removeAll()
        clearDownloads()
        savingSelection = false
    }

    private func finishConnection(notice next: SessionNotice?, needsRecovery: Bool = false) {
        cancelAuthorization()
        pollTask?.cancel()
        pollTask = nil
        recoveryTask?.cancel()
        recoveryTask = nil
        cancelOperations()
        privateServer = nil
        readSavedSelections()
        connectedSince = nil
        recoveryFault = nil
        proxyPort = nil
        standby = nil
        quality = nil
        mode = .rule
        rules = []
        rulesVersion += 1
        traffic.reset()
        missedPolls = 0
        resetRevisions()
        transport = engine.preferredTransport
        phase = needsRecovery ? .needsRecovery : .disconnected
        loadCompanyVPN()
        syncCompanyVPN()
        notice = next
        operationNotice = nil
        if !needsRecovery { Task { await loadSavedCatalog() } }
    }

    private func resetRevisions() {
        catalogRevision = nil
        rulesRevision = nil
        engineWarning = nil
        appliedSequence = requestSequence
    }

    private func publish(_ next: Catalog) {
        catalogVersion += 1
        if !downloads.isEmpty {
            let valid = Set(next.groups.flatMap { $0.nodes.compactMap(\.engineID) })
            for (id, result) in downloads where !valid.contains(id) {
                if result == .testing {
                    downloadTask?.cancel()
                    downloadTask = nil
                }
                downloads[id] = nil
            }
        }
        if catalog != next { catalog = next }
    }

    private func present(_ next: SessionNotice) { notice = next }
}

extension ClientError {
    static func wrap(_ error: any Error) -> ClientError {
        (error as? ClientError) ?? .unknown("\((error as NSError).domain) \((error as NSError).code)")
    }
}
