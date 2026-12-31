import AppKit
import FastwayCore

@MainActor
final class AppModel {
    enum Connection {
        case disconnected, connecting, connected, switchingTransport, recovering, disconnecting

        var title: String {
            switch self {
            case .disconnected: "未连接"
            case .connecting: "正在连接…"
            case .connected: "已连接"
            case .recovering: "正在恢复 TUN…"
            case .switchingTransport: "正在切换连接方式…"
            case .disconnecting: "正在断开…"
            }
        }

        var button: String {
            switch self {
            case .disconnected: "连接"
            case .connecting: "连接中…"
            case .connected: "断开"
            case .recovering: "取消恢复"
            case .switchingTransport: "切换中…"
            case .disconnecting: "断开中…"
            }
        }

        var symbol: String {
            switch self {
            case .disconnected: "bolt.slash.circle"
            case .connected: "bolt.circle.fill"
            case .recovering: "arrow.clockwise.circle"
            case .connecting, .switchingTransport, .disconnecting: "bolt.circle"
            }
        }

        var changing: Bool { self != .disconnected && self != .connected }
        var canInterrupt: Bool { !changing || self == .recovering }
    }

    struct Traffic: Equatable {
        var down: Double = 0
        var up: Double = 0
        var sampledAt = Date()
    }

    let session: EngineSession
    private(set) var connection: Connection = .disconnected
    private(set) var snapshot: EngineSnapshot?
    private(set) var privateServer: PrivateServerSession?
    private var cachedCatalog: SubscriptionCatalog? {
        didSet { catalogVersion += 1 }
    }
    var catalog: SubscriptionCatalog? { snapshot?.catalog ?? cachedCatalog }
    // Core revisions restart with each process, including reconnects made
    // from the menu while no window is visible.
    private(set) var catalogVersion: UInt64 = 0
    private(set) var profileVersion = 0
    private(set) var speed = Traffic()
    private(set) var samples: [Traffic] = []
    private(set) var message: String?
    private(set) var subscriptionSettings: [SubscriptionSetting] = []
    private(set) var profileBusy = false
    private(set) var savingSelection = false
    private var importTask: Task<Void, Never>?
    var importing: Bool { importTask != nil }
    func cancelImport() { importTask?.cancel() }
    private(set) var refreshingProviders = Set<String>()
    enum Download {
        case testing, failed, measured(Double)

        var speed: Double? {
            if case let .measured(value) = self { return value }
            return nil
        }

        var text: String {
            switch self {
            case .testing: "测试下载中…"
            case .failed: "下载测试失败"
            case .measured(let value): String(format: "%.2f MB/s", value)
            }
        }
    }

    private var downloadTask: Task<Void, Never>?
    var measuringDownload: Bool { downloadTask != nil }
    private(set) var downloads: [UInt64: Download] = [:]
    private var probeTasks: [String: Task<Void, Never>] = [:]
    private(set) var probeProgress: [String: String] = [:]
    func isProbing(_ group: String) -> Bool { probeTasks[group] != nil }
    private(set) var connectedSince: Date?
    var onChange: (() -> Void)?

    private var api: EngineClient?
    private var timer: Timer?
    private var refreshing = false
    private var counterSample: (upload: UInt64, download: UInt64, time: ContinuousClock.Instant)?
    private var requestSequence = 0
    private var lastAppliedRequest = 0
    private(set) var generation = 0
    private var connectedGeneration: Int?
    var connectionActionID: Int { connectedGeneration ?? generation }
    private var controllerFailures = 0
    private let defaults: UserDefaults
    private var retryBudget: TunnelRetryBudget
    private var recoveryTask: Task<Void, Never>?

    var automaticallyRecoverTunnel: Bool {
        get { defaults.object(forKey: Defaults.automaticallyRecoverTunnel) as? Bool ?? true }
        set {
            defaults.set(newValue, forKey: Defaults.automaticallyRecoverTunnel)
            if !newValue && connection == .recovering { disconnect() }
            else { onChange?() }
        }
    }

    var profileName: String? { session.store.name }
    var isSuccessMessage: Bool {
        message == "TUN 已恢复。" || message == "配置已导入。" || message?.hasPrefix("订阅已保存") == true
            || message == "订阅已刷新。" || message == "订阅已移除。" || message == "选路策略已保存。"
    }
    var canChangeProfile: Bool { connection == .disconnected && !profileBusy && !session.requiresCleanup }
    var canToggleConnection: Bool { connection.canInterrupt && !profileBusy && (profileName != nil || session.requiresCleanup) }

    init(session: EngineSession, defaults: UserDefaults = .standard, retryBudget: TunnelRetryBudget = TunnelRetryBudget()) {
        self.session = session
        self.defaults = defaults
        self.retryBudget = retryBudget
    }

    func startObserving(connectOnLaunch: Bool = false) {
        do { try session.recover() } catch { message = error.localizedDescription }
        let timer = Timer(timeInterval: 1.5, repeats: true) { [weak self] _ in
            Task { @MainActor in await self?.refresh() }
        }
        RunLoop.main.add(timer, forMode: .common)
        self.timer = timer
        if connectOnLaunch, message == nil, connection == .disconnected, canChangeProfile, profileName != nil {
            toggleConnection()
        }
        let initialVersion = profileVersion
        Task {
            do {
                let settings = try await session.subscriptionSettings()
                guard initialVersion == profileVersion, !profileBusy else { return }
                subscriptionSettings = settings
                onChange?()
                await loadCachedCatalog()
            } catch {
                guard initialVersion == profileVersion, !profileBusy else { return }
                message = error.localizedDescription
            }
            onChange?()
        }
        onChange?()
    }

    var transportTitle: String { usesTunnel ? "TUN 代理" : "系统代理" }
    var companyVPNActive: Bool { connection == .connected && session.companyVPN?.status.active == true }
    var transportSwitchHint: String? {
        companyVPNActive ? "请先断开公司 VPN，再切换连接方式。" : nil
    }
    var canChangeTransport: Bool { canChangeProfile || (connection == .connected && !companyVPNActive) }

    func toggleCompanyVPN(keyPassword: String, password: String) throws {
        guard connection == .connected, let vpn = session.companyVPN else {
            throw FastwayError.companyVPN("请先连接 Fastway，再连接公司 VPN。")
        }
        if vpn.status.active {
            try session.disconnectCompanyVPN()
        } else {
            try session.connectCompanyVPN(keyPassword: keyPassword, password: password)
        }
        onChange?()
    }

    var usesTunnel: Bool {
        if connection == .connected || connection == .switchingTransport || connection == .recovering { return session.usesTunnel }
        return defaults.bool(forKey: EngineSession.tunnelPreference)
    }

    func setTunnelEnabled(_ enabled: Bool) {
        guard canChangeTransport, enabled != usesTunnel else { return }
        if connection == .disconnected {
            defaults.set(enabled, forKey: EngineSession.tunnelPreference)
            onChange?()
            return
        }
        connection = .switchingTransport
        clearDownloads()
        message = enabled ? "正在开启 TUN…" : "正在关闭 TUN…"
        onChange?()
        Task {
            do {
                try await session.setTunnelEnabled(enabled)
                retryBudget.reset()
                if !enabled { session.recordTunnelEvent(.switchedToProxy) }
                message = nil
                defaults.set(enabled, forKey: EngineSession.tunnelPreference)
            } catch {
                if let failure = error as? TunnelIssue, failure == .withdrawalTimeout {
                    stopAfterFailure(failure)
                    return
                }
                if !enabled, let failure = session.tunnelIssue {
                    stopAfterFailure(failure)
                    return
                }
                message = error.localizedDescription
            }
            connection = .connected
            onChange?()
        }
    }

    func toggleConnection(usingTunnel requested: Bool? = nil) {
        guard canToggleConnection else { return }
        if requested != nil && connection == .recovering { return }
        if let requested, connection == .connected, requested != usesTunnel {
            setTunnelEnabled(requested)
            return
        }
        if connection == .connected || session.requiresCleanup {
            disconnect()
            return
        }
        if let requested { defaults.set(requested, forKey: EngineSession.tunnelPreference) }
        connection = .connecting
        message = nil
        generation += 1
        onChange?()
        Task {
            do {
                let (client, snapshot) = try await session.start()
                api = client
                connectedGeneration = generation
                cachedCatalog = nil
                connection = .connected
                connectedSince = Date()
                apply(snapshot, sampling: false)
            } catch {
                connection = .disconnected
                message = error.localizedDescription
                await loadCachedCatalog()
            }
            onChange?()
        }
    }

    func disconnect() {
        guard connection.canInterrupt else { return }
        if session.usesTunnel {
            session.recordTunnelEvent(connection == .recovering ? .cancelled : .disconnected)
        }
        endConnection()
    }

    private func cancelOperations() {
        generation += 1
        recoveryTask?.cancel()
        recoveryTask = nil
        savingSelection = false
        clearDownloads()
        for task in probeTasks.values { task.cancel() }
        probeTasks.removeAll()
        probeProgress.removeAll()
        refreshingProviders.removeAll()
    }

    private func endConnection(_ reason: String? = nil) {
        connection = .disconnecting
        cancelOperations()
        onChange?()
        Task {
            do {
                try session.stop()
                resetConnection()
                message = reason
            } catch {
                resetConnection()
                message = "网络恢复失败，请重试。\(error.localizedDescription)"
            }
            onChange?()
        }
    }

    func finishForQuit() throws {
        if session.usesTunnel { session.recordTunnelEvent(.quit) }
        cancelOperations()
        do {
            try session.stop()
            timer?.invalidate()
        } catch {
            resetConnection()
            message = error.localizedDescription
            onChange?()
            throw error
        }
    }

    private func loadCachedCatalog() async {
        guard connection == .disconnected, profileName != nil else { return }
        let version = catalogVersion
        guard let catalog = try? await session.subscriptionCatalog(),
              version == catalogVersion, connection == .disconnected else { return }
        cachedCatalog = catalog
    }

    private func reloadProfile() async throws {
        cachedCatalog = nil
        var settings: [SubscriptionSetting] = []
        defer {
            subscriptionSettings = settings
            profileVersion += 1
        }
        settings = try await session.subscriptionSettings()
        await loadCachedCatalog()
    }

    func importProfile(_ url: URL, script: URL? = nil, confirm: @escaping (ImportPreview) -> Bool = { _ in true },
                       onFailure: @escaping (String) -> Void = { _ in }) {
        guard canChangeProfile else { return }
        profileBusy = true
        message = nil
        importTask = Task {
            defer {
                importTask = nil
                profileBusy = false
                onChange?()
            }
            do {
                try await session.importProfile(url, script: script, confirm: confirm)
                importTask = nil
                onChange?()
                try await reloadProfile()
                message = "配置已导入。"
            } catch is CancellationError {
                message = nil
            } catch {
                message = error.localizedDescription
                onFailure(error.localizedDescription)
            }
        }
        onChange?()
    }

    func setSubscription(address: String?, minutes: Int, provider: String? = nil) {
        changeSubscription(success: "订阅已保存，连接后每 \(minutes) 分钟刷新。") { [session] in
            try await session.setSubscription(address: address, minutes: minutes, provider: provider)
        }
    }

    func addSubscription(address: String, minutes: Int) {
        changeSubscription(success: "订阅已保存，连接后每 \(minutes) 分钟刷新。") { [session] in
            try await session.addSubscription(address: address, minutes: minutes)
        }
    }

    func removeSubscription(provider: String) {
        changeSubscription(success: "订阅已移除。") { [session] in
            try await session.removeSubscription(provider: provider)
        }
    }

    func setAutoPolicy(_ policy: AutoPolicy) {
        changeSubscription(success: "选路策略已保存。") { [session] in
            try await session.setAutoPolicy(policy)
        }
    }

    private func changeSubscription(success: String, operation: @escaping () async throws -> Void) {
        guard canChangeProfile else { return }
        profileBusy = true
        message = nil
        onChange?()
        Task {
            do {
                try await operation()
                try await reloadProfile()
                message = success
            } catch { message = error.localizedDescription }
            profileBusy = false
            onChange?()
        }
    }

    func choose(_ node: String?, group: String) {
        guard !savingSelection else { return }
        let current = generation
        let changed = snapshot?.groups.first(where: { $0.name == group })?.fixed != node
        perform { [weak self] client in
            try await client.choose(node, group: group)
            if changed, let self, current == generation, connection == .connected {
                try session.forgetSelection(group: group)
            }
        }
    }

    func toggleRememberedSelection(_ group: EngineSnapshot.Group?) {
        guard !profileBusy, !connection.changing, !savingSelection else { return }
        if connection == .connected, let group {
            let enabled = !session.remembers(group)
            savingSelection = true
            perform({ [session] _ in
                try await session.remember(group, enabled: enabled)
            }, finished: { [weak self] in self?.savingSelection = false })
            onChange?()
            return
        }
        guard connection == .disconnected else { return }
        do {
            try session.forgetSelection()
            message = nil
        } catch { message = error.localizedDescription }
        onChange?()
    }

    func setMode(_ mode: RoutingMode) {
        perform { try await $0.setMode(mode) }
    }

    func probe(node: String, group: String) {
        perform { _ = try await $0.probe(node: node, group: group) }
    }

    func measureDownload(_ node: EngineSnapshot.Node, group: String) {
        guard connection == .connected, let api, let id = node.nodeId, node.available,
              node.kind != "fastway-mtls", downloadTask == nil else { return }
        let current = generation
        downloads[id] = .testing
        downloadTask = Task {
            let result = try? await api.measureDownload(node: node.name, group: group, id: id)
            guard generation == current, !Task.isCancelled else { return }
            downloadTask = nil
            if downloads[id] != nil {
                downloads[id] = result.map(Download.measured) ?? .failed
            }
            catalogVersion += 1
            onChange?()
        }
        catalogVersion += 1
        onChange?()
    }

    private func clearDownloads() {
        downloadTask?.cancel()
        downloadTask = nil
        downloads.removeAll()
        catalogVersion += 1
    }

    func probe(group: String) {
        if let task = probeTasks[group] {
            task.cancel()
            return
        }
        let current = generation
        probeTasks[group] = perform({ client in
            try await client.probe(group: group) { completed, total in
                guard current == self.generation else { return }
                let description = "\(completed) / \(total)"
                if self.probeProgress[group] != description {
                    self.probeProgress[group] = description
                    self.onChange?()
                }
            }
        }, finished: {
            self.probeTasks.removeValue(forKey: group)
            self.probeProgress.removeValue(forKey: group)
        })
        onChange?()
    }

    func canRefresh(provider: String?) -> Bool {
        guard let provider, !refreshingProviders.contains(provider) else { return false }
        if connection == .connected {
            return api != nil && snapshot?.providers.contains { $0.name == provider } == true
        }
        return canChangeProfile && subscriptionSettings.contains { $0.name == provider }
    }

    func refresh(provider: String) {
        guard canRefresh(provider: provider) else { return }
        refreshingProviders.insert(provider)
        if connection == .connected {
            perform({ try await $0.refresh(provider: provider) }, finished: { [weak self] in
                self?.refreshingProviders.remove(provider)
            })
        } else {
            profileBusy = true
            message = nil
            Task {
                do {
                    cachedCatalog = try await session.subscriptionCatalog(refreshing: provider)
                    message = "订阅已刷新。"
                } catch { message = error.localizedDescription }
                refreshingProviders.remove(provider)
                profileBusy = false
                onChange?()
            }
        }
        onChange?()
    }

    @discardableResult
    private func perform(_ operation: @escaping @MainActor (EngineClient) async throws -> Void, finished: (() -> Void)? = nil) -> Task<Void, Never>? {
        guard let api, connection == .connected else { return nil }
        let current = generation
        return Task {
            defer {
                if current == generation {
                    finished?()
                    onChange?()
                }
            }
            do {
                try await operation(api)
                guard current == generation, connection == .connected else { return }
                message = nil
                try await readSnapshot(api, sampling: false)
            } catch {
                guard current == generation, connection == .connected, !Task.isCancelled,
                      !(error is CancellationError) else { return }
                message = error.localizedDescription
                if case FastwayError.controller(502) = error {
                    try? await readSnapshot(api, sampling: false)
                }
            }
        }
    }

    private var sessionFailure: TunnelIssue? {
        if !session.isRunning { return .coreExited }
        if session.recoveryFailed { return .recoveryHelperExited }
        return nil
    }

    private func stopAfterFailure(_ issue: TunnelIssue) {
        if session.usesTunnel || connection == .switchingTransport {
            session.recordTunnelEvent(.stopped(reason: issue))
        }
        endConnection("\(issue.message)，连接已断开。")
    }

    private func handleTunnelLoss(_ observed: TunnelIssue) {
        session.recordTunnelEvent(.lost(reason: observed))
        let shouldRecover = automaticallyRecoverTunnel
        cancelOperations()
        connection = shouldRecover ? .recovering : .disconnecting
        speed = Traffic()
        counterSample = nil
        message = observed.message
        recoveryTask = Task {
            let issue = await session.confirmTunnelExit(observed)
            guard !Task.isCancelled else { return }
            if issue != observed { session.recordTunnelEvent(.lost(reason: issue), replacingLoss: observed) }
            guard shouldRecover else {
                session.recordTunnelEvent(.disabled)
                endConnection("\(issue.message)，自动恢复已关闭。")
                return
            }
            await recoverTunnel(from: issue)
        }
        onChange?()
    }

    private func recoverTunnel(from issue: TunnelIssue) async {
        var failure = issue
        while !Task.isCancelled {
            guard let delay = retryBudget.nextDelay() else {
                session.recordTunnelEvent(.exhausted)
                endConnection("\(failure.message)，已达恢复次数上限，请手动重新连接。")
                return
            }
            let attempt = retryBudget.attempts
            session.recordTunnelEvent(.retry(attempt: attempt))
            message = "\(failure.message) · 正在恢复 \(attempt)/\(retryBudget.delays.count)"
            onChange?()
            do {
                try Task.checkCancellation()
                try await session.recoverTunnel(after: delay)
                try Task.checkCancellation()
                if let failure = sessionFailure ?? session.tunnelIssue { throw failure }
                session.recordTunnelEvent(.recovered(attempt: attempt))
                retryBudget.recovered()
                recoveryTask = nil
                controllerFailures = 0
                connection = .connected
                message = "TUN 已恢复。"
                onChange?()
                if companyVPNActive { await refresh() }
                return
            } catch {
                guard !Task.isCancelled else { return }
                failure = sessionFailure ?? (error as? TunnelIssue) ?? .helperExited
                session.recordTunnelEvent(.failed(attempt: attempt, reason: failure))
                switch failure {
                case .coreExited, .recoveryHelperExited, .serviceUnavailable:
                    stopAfterFailure(failure)
                    return
                default: continue
                }
            }
        }
    }

    private func refresh() async {
        guard let api, connection == .connected || connection == .recovering, !refreshing else { return }
        refreshing = true
        defer { refreshing = false }
        let current = generation
        if let failure = sessionFailure {
            stopAfterFailure(failure)
            return
        }
        guard connection == .connected else { return }
        if let issue = session.tunnelIssue {
            handleTunnelLoss(issue)
            return
        }
        do {
            try await readSnapshot(api, sampling: true)
            guard generation == current, connection == .connected else { return }
            controllerFailures = 0
            if session.usesTunnel {
                if !session.tunnelFailed { retryBudget.observedHealthy() }
            } else if !session.ownsSystemProxy {
                message = "系统代理已被其他软件修改，当前系统流量未完整经过 Fastway。"
            } else if message == "系统代理已被其他软件修改，当前系统流量未完整经过 Fastway。" {
                message = nil
            }
        } catch {
            guard generation == current, connection == .connected else { return }
            speed = Traffic()
            controllerFailures += 1
            if controllerFailures >= 3 {
                stopAfterFailure(sessionFailure ?? .controllerFailed)
                return
            }
        }
        onChange?()
    }

    private func readSnapshot(_ api: EngineClient, sampling: Bool) async throws {
        requestSequence += 1
        let request = requestSequence
        let current = generation
        let next = try await api.snapshot(since: snapshot)
        guard generation == current, connection == .connected, request > lastAppliedRequest else { return }
        lastAppliedRequest = request
        apply(next, sampling: sampling)
    }

    private func apply(_ snapshot: EngineSnapshot, sampling: Bool) {
        session.companyVPN?.observe(snapshot)
        let oldWarning = self.snapshot?.warning
        if self.snapshot?.catalogRevision != snapshot.catalogRevision {
            catalogVersion += 1
            if !downloads.isEmpty {
                let valid = Set(snapshot.groups.flatMap { $0.nodes.compactMap(\.nodeId) })
                downloads = downloads.filter { valid.contains($0.key) }
            }
        }
        self.snapshot = snapshot
        if privateServer == nil, let api, snapshot.hasPrivateServer {
            privateServer = PrivateServerSession { try await api.privateTransports($0) }
            privateServer?.onChange = { [weak self] in self?.onChange?() }
        }
        privateServer?.checkNetwork()
        if let warning = snapshot.warning { message = warning }
        else if message == oldWarning { message = nil }
        let now = ContinuousClock.now
        if sampling, let prior = counterSample {
            let duration = prior.time.duration(to: now).components
            let seconds = max(0.1, Double(duration.seconds) + Double(duration.attoseconds) / 1e18)
            if snapshot.downloadTotal >= prior.download, snapshot.uploadTotal >= prior.upload {
                speed = Traffic(
                    down: Double(snapshot.downloadTotal - prior.download) / seconds,
                    up: Double(snapshot.uploadTotal - prior.upload) / seconds
                )
                samples.append(speed)
                // One extra reading before the five-minute boundary for chart continuity.
                if samples.count > 202 { samples.removeFirst() }
            }
        }
        if sampling || counterSample == nil { counterSample = (snapshot.uploadTotal, snapshot.downloadTotal, now) }
    }

    private func resetConnection() {
        connection = .disconnected
        retryBudget.reset()
        api = nil
        connectedGeneration = nil
        snapshot = nil
        privateServer = nil
        catalogVersion += 1
        speed = Traffic()
        samples.removeAll()
        counterSample = nil
        connectedSince = nil
        message = nil
        controllerFailures = 0
        Task {
            await loadCachedCatalog()
            onChange?()
        }
    }
}
