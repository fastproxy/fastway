import AppKit
import FastwayCore

@MainActor
final class AppModel {
    enum Connection {
        case disconnected, connecting, connected, switchingTransport, disconnecting

        var title: String {
            switch self {
            case .disconnected: "未连接"
            case .connecting: "正在连接…"
            case .connected: "已连接"
            case .switchingTransport: "正在切换连接方式…"
            case .disconnecting: "正在断开…"
            }
        }

        var button: String {
            switch self {
            case .disconnected: "连接"
            case .connecting: "连接中…"
            case .connected: "断开"
            case .switchingTransport: "切换中…"
            case .disconnecting: "断开中…"
            }
        }

        var symbol: String {
            switch self {
            case .disconnected: "bolt.slash.circle"
            case .connected: "bolt.circle.fill"
            case .connecting, .switchingTransport, .disconnecting: "bolt.circle"
            }
        }

        var changing: Bool { self == .connecting || self == .disconnecting || self == .switchingTransport }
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
    private(set) var refreshingProviders = Set<String>()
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
    private var generation = 0
    private var controllerFailures = 0

    var profileName: String? { session.store.name }
    var isSuccessMessage: Bool {
        message == "配置已导入。" || message?.hasPrefix("订阅已保存") == true || message == "订阅已刷新。"
    }
    var canChangeProfile: Bool { connection == .disconnected && !profileBusy && !session.requiresCleanup }
    var canToggleConnection: Bool { !connection.changing && !profileBusy && (profileName != nil || session.requiresCleanup) }

    init(session: EngineSession) { self.session = session }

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

    var canChangeTransport: Bool { canChangeProfile || connection == .connected }
    var usesTunnel: Bool {
        if connection == .connected || connection == .switchingTransport { return session.usesTunnel }
        return UserDefaults.standard.bool(forKey: EngineSession.tunnelPreference)
    }

    func setTunnelEnabled(_ enabled: Bool) {
        guard canChangeTransport, enabled != usesTunnel else { return }
        if connection == .disconnected {
            UserDefaults.standard.set(enabled, forKey: EngineSession.tunnelPreference)
            onChange?()
            return
        }
        connection = .switchingTransport
        message = enabled ? "正在开启 TUN…" : "正在关闭 TUN…"
        onChange?()
        Task {
            do {
                try await session.setTunnelEnabled(enabled)
                message = nil
                UserDefaults.standard.set(enabled, forKey: EngineSession.tunnelPreference)
            } catch {
                message = error.localizedDescription
            }
            connection = .connected
            onChange?()
        }
    }

    func toggleConnection(usingTunnel requested: Bool? = nil) {
        guard canToggleConnection else { return }
        if let requested, connection == .connected, requested != usesTunnel {
            setTunnelEnabled(requested)
            return
        }
        if connection == .connected || session.requiresCleanup {
            disconnect()
            return
        }
        if let requested { UserDefaults.standard.set(requested, forKey: EngineSession.tunnelPreference) }
        connection = .connecting
        message = nil
        generation += 1
        onChange?()
        Task {
            do {
                let (client, snapshot) = try await session.start()
                api = client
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
        guard !connection.changing else { return }
        connection = .disconnecting
        generation += 1
        onChange?()
        Task {
            do {
                try session.stop()
                resetConnection()
            } catch {
                connection = session.isRunning ? .connected : .disconnected
                message = error.localizedDescription
            }
            onChange?()
        }
    }

    func finishForQuit() throws {
        generation += 1
        try session.stop()
        timer?.invalidate()
    }

    private func loadCachedCatalog() async {
        guard connection == .disconnected, profileName != nil else { return }
        let version = catalogVersion
        guard let catalog = try? await session.subscriptionCatalog(),
              version == catalogVersion, connection == .disconnected else { return }
        cachedCatalog = catalog
    }

    private func reloadProfile() async throws {
        profileVersion += 1
        cachedCatalog = nil
        subscriptionSettings = []
        subscriptionSettings = try await session.subscriptionSettings()
        await loadCachedCatalog()
    }

    func importProfile(_ url: URL) {
        guard canChangeProfile else { return }
        profileBusy = true
        message = nil
        onChange?()
        Task {
            do {
                try await session.importProfile(url)
                try await reloadProfile()
                message = "配置已导入。"
            } catch { message = error.localizedDescription }
            profileBusy = false
            onChange?()
        }
    }

    func setSubscription(address: String?, minutes: Int, provider: String? = nil) {
        guard canChangeProfile else { return }
        profileBusy = true
        message = nil
        onChange?()
        Task {
            do {
                try await session.setSubscription(address: address, minutes: minutes, provider: provider)
                try await reloadProfile()
                message = "订阅已保存，连接后每 \(minutes) 分钟刷新。"
            } catch { message = error.localizedDescription }
            profileBusy = false
            onChange?()
        }
    }

    func choose(_ node: String?, group: String) {
        perform { try await $0.choose(node, group: group) }
    }

    func setMode(_ mode: RoutingMode) {
        perform { try await $0.setMode(mode) }
    }

    func probe(node: String, group: String) {
        perform { _ = try await $0.probe(node: node, group: group) }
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

    private func refresh() async {
        guard let api, connection == .connected, !refreshing else { return }
        if !session.isRunning || session.recoveryFailed || session.tunnelFailed {
            let issue: String
            if !session.isRunning { issue = "内核已退出，连接已断开。" }
            else if session.recoveryFailed { issue = "代理恢复助手已退出，已断开并恢复系统代理。" }
            else { issue = "TUN 已退出或物理网络已切换，请重新连接。" }
            do {
                try session.stop()
                resetConnection()
                message = issue
            } catch {
                if !session.isRunning { resetConnection() }
                message = "网络恢复失败，请重试。\(error.localizedDescription)"
            }
            onChange?()
            return
        }
        refreshing = true
        defer { refreshing = false }
        let current = generation
        do {
            try await readSnapshot(api, sampling: true)
            guard generation == current, connection == .connected else { return }
            controllerFailures = 0
            if !session.ownsSystemProxy {
                message = "系统代理已被其他软件修改，当前系统流量未完整经过 Fastway。"
            } else if message == "系统代理已被其他软件修改，当前系统流量未完整经过 Fastway。" {
                message = nil
            }
        } catch {
            guard generation == current, connection == .connected else { return }
            speed = Traffic()
            controllerFailures += 1
            if controllerFailures >= 3 {
                do {
                    try session.stop()
                    resetConnection()
                    message = "内核连续无响应，已断开并恢复原系统代理。"
                } catch { message = error.localizedDescription }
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
        let oldWarning = self.snapshot?.warning
        if self.snapshot?.catalogRevision != snapshot.catalogRevision { catalogVersion += 1 }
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
        api = nil
        snapshot = nil
        privateServer = nil
        catalogVersion += 1
        speed = Traffic()
        samples.removeAll()
        counterSample = nil
        connectedSince = nil
        for task in probeTasks.values { task.cancel() }
        probeTasks.removeAll()
        probeProgress.removeAll()
        refreshingProviders.removeAll()
        message = nil
        controllerFailures = 0
        Task {
            await loadCachedCatalog()
            onChange?()
        }
    }
}
