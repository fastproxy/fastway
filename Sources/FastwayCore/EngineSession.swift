import Darwin
import Foundation

public enum AutoPolicy: String, Decodable, Sendable {
    case urlTest = "url-test"
    case adaptive
}

public struct SubscriptionSetting: Decodable, Equatable, Sendable {
    public let name: String
    public let address: String
    public let refreshMinutes: Int
    public let addGroup: String?
    public let canRemove: Bool?
    public let autoPolicy: AutoPolicy?
}

@MainActor
public final class EngineSession {
    private struct Ready: Decodable {
        let proxyPort: UInt16
        let controlPort: UInt16
    }

    public let store: ProfileStore
    private let systemProxy: SystemProxy
    private let managesSystemProxy: Bool
    private var process: Process?
    private var input: Pipe?
    public private(set) var companyVPN: CompanyVPNControl?
    private var client: EngineClient?
    private var instanceLock: ProfileStore.LockedProfile?
    private var remembered: [String: SavedSelection]
    private var proxyPort: UInt16?
    private let connectivityEndpoints: [URL]
    public static let tunnelPreference = "Fastway.UseTUN"
    private let makeTunnel: @MainActor () throws -> any TunnelTransport
    private var tunnel: (any TunnelTransport)?
    private var pendingTunnel: (any TunnelTransport)?
    private var confirmedEgress: TunnelNetwork?
    private var switchingTunnel = false
    private var stopping = false
    public var usesTunnel: Bool { tunnel != nil }
    public var tunnelIssue: TunnelIssue? {
        guard let tunnel else { return nil }
        guard isRunning else { return .coreExited }
        if recoveryFailed { return .recoveryHelperExited }
        return tunnel.issue
    }
    public var tunnelFailed: Bool { tunnelIssue != nil }
    private var recoveryProcess: Process?
    private var recoveryInput: Pipe?

    public convenience init(store: ProfileStore, managesSystemProxy: Bool = true) {
        self.init(store: store, managesSystemProxy: managesSystemProxy, makeTunnel: { try TunnelSession() })
    }

    init(store: ProfileStore, managesSystemProxy: Bool = true, connectivityEndpoints: [URL] = ProxyConnectivity.endpoints,
         makeTunnel: @escaping @MainActor () throws -> any TunnelTransport = { try TunnelSession() }) {
        self.store = store
        self.remembered = store.savedSelections
        self.systemProxy = SystemProxy(directory: store.directory)
        self.managesSystemProxy = managesSystemProxy
        self.connectivityEndpoints = connectivityEndpoints
        self.makeTunnel = makeTunnel
    }

    public var isRunning: Bool { process?.isRunning == true }
    public var requiresCleanup: Bool { instanceLock != nil }
    public var recoveryFailed: Bool { recoveryProcess.map { !$0.isRunning } ?? false }

    public func recover() throws {
        guard instanceLock == nil, store.needsRecovery || (managesSystemProxy && systemProxy.needsRestore) else { return }
        instanceLock = try store.lock()
        remembered = store.savedSelections
        if managesSystemProxy { try systemProxy.restore() }
        instanceLock = nil
    }

    public func importProfile(_ url: URL, script: URL? = nil,
                              confirm: (ImportPreview) -> Bool = { _ in true }) async throws {
        do {
            let profile = try store.lock()
            let (bytes, preview) = try await ProfileImport.prepare(url, script: script, program: executable(),
                                                                   directory: store.directory)
            try Task.checkCancellation()
            guard confirm(preview) else { throw CancellationError() }
            try Task.checkCancellation()
            try profile.importProfile(data: bytes, selectedURL: url)
            remembered.removeAll()
        } catch let error as FastwayError {
            throw error
        } catch is CancellationError {
            throw CancellationError()
        } catch {
            throw FastwayError.invalidProfile("无法读取或保存配置，请检查文件权限和可用磁盘空间。")
        }
    }

    public func subscriptionSettings() async throws -> [SubscriptionSetting] {
        guard store.name != nil else { return [] }
        return try await readSubscriptions(["--subscription-settings"], failure: .invalidProfile("无法读取已保存的订阅。"))
    }

    public func subscriptionCatalog(refreshing provider: String? = nil) async throws -> SubscriptionCatalog {
        let lock = provider == nil ? nil : try store.lock()
        defer { withExtendedLifetime(lock) {} }
        var arguments = ["--subscription-catalog"]
        if let provider { arguments += ["--provider", provider] }
        return try await readSubscriptions(arguments, failure: .subscriptionRefresh)
    }

    private var profileArguments: [String] {
        ["--config", store.profileURL.path, "--asset-dir", store.assetDirectory.path,
         "--state-dir", store.directory.appendingPathComponent("subscriptions").path]
    }

    private func readSubscriptions<T: Decodable & Sendable>(_ options: [String], failure: FastwayError) async throws -> T {
        let program = try executable()
        let arguments = profileArguments + options
        return try await Task.detached(priority: .userInitiated) {
            let reader = Process()
            let output = Pipe()
            reader.executableURL = program
            reader.arguments = arguments
            reader.standardOutput = output
            reader.standardError = FileHandle.nullDevice
            try reader.run()
            let data = output.fileHandleForReading.readDataToEndOfFile()
            reader.waitUntilExit()
            guard reader.terminationStatus == 0 else { throw failure }
            return try JSONDecoder().decode(T.self, from: data)
        }.value
    }

    public func setSubscription(address: String?, minutes: Int, provider: String? = nil) async throws {
        try await editSubscription(.set(provider), address: address, minutes: minutes)
    }

    public func addSubscription(address: String, minutes: Int) async throws {
        try await editSubscription(.add, address: address, minutes: minutes)
    }

    public func removeSubscription(provider: String) async throws {
        try await editSubscription(.remove(provider), address: nil, minutes: store.refreshMinutes)
    }

    public func setAutoPolicy(_ policy: AutoPolicy) async throws {
        try await editSubscription(.policy(policy), address: nil, minutes: store.refreshMinutes)
    }

    private enum SubscriptionOperation { case set(String?), add, remove(String), policy(AutoPolicy) }

    private func editSubscription(_ operation: SubscriptionOperation, address: String?, minutes: Int) async throws {
        guard (1...1440).contains(minutes) else { throw FastwayError.invalidProfile("请输入 1 到 1440 分钟。") }
        if let address, address.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            throw FastwayError.invalidProfile("订阅地址不能为空。")
        }
        let address = address ?? ""
        guard address.utf8.count <= 8192 else { throw FastwayError.invalidProfile("订阅地址过长。") }
        let program = try executable()
        let profile = try store.lock()
        let options: [String]
        let preserveSelections: Bool
        let failure: String
        switch operation {
        case let .policy(policy):
            options = ["--set-auto-policy", policy.rawValue]
            preserveSelections = true
            failure = "无法切换选路策略。自定义策略组请通过 YAML 修改。"
        case let .set(provider):
            options = ["--set-subscription", String(minutes)] + (provider.map { ["--provider", $0] } ?? [])
            preserveSelections = address.isEmpty
            failure = "请检查订阅地址和刷新间隔。"
        case .add:
            options = ["--add-subscription", String(minutes)]
            preserveSelections = true
            failure = "请检查地址是否有效或已存在。自定义策略组请通过 YAML 添加订阅。"
        case let .remove(provider):
            guard try profile.readSelections().isEmpty else {
                throw FastwayError.invalidProfile("请先在节点页清除固定记录，再移除订阅。")
            }
            options = ["--remove-subscription", provider]
            preserveSelections = true
            failure = "请保留至少一个订阅源。自定义策略组请通过 YAML 移除订阅。"
        }
        let arguments = ["--config", store.profileURL.path] + options
        let data = try await Task.detached(priority: .userInitiated) {
            let edit = Process()
            let input = Pipe()
            let output = Pipe()
            guard fcntl(input.fileHandleForWriting.fileDescriptor, F_SETNOSIGPIPE, 1) == 0 else {
                throw FastwayError.engineStart("")
            }
            edit.executableURL = program
            edit.arguments = arguments
            edit.standardInput = input
            edit.standardOutput = output
            edit.standardError = FileHandle.nullDevice
            try edit.run()
            let writer = input.fileHandleForWriting
            do {
                try writer.write(contentsOf: Data(address.utf8))
                try writer.close()
            } catch {
                try? writer.close()
                if edit.isRunning { edit.terminate() }
                throw error
            }
            let result = output.fileHandleForReading.readDataToEndOfFile()
            edit.waitUntilExit()
            guard edit.terminationStatus == 0, !result.isEmpty else {
                throw FastwayError.invalidProfile(failure)
            }
            return result
        }.value
        try Task.checkCancellation()
        try profile.updateSubscription(data: data, minutes: minutes, preserveSelections: preserveSelections)
        remembered = store.savedSelections
    }

    public var hasRememberedSelections: Bool { !remembered.isEmpty }

    public func remembers(_ group: EngineSnapshot.Group) -> Bool {
        guard let saved = remembered[group.name] else { return false }
        return group.fixed != nil && saved.identity == group.fixedIdentity
    }

    public func remember(_ group: EngineSnapshot.Group, enabled: Bool = true) async throws {
        guard let profile = instanceLock, let client, isRunning,
              let name = group.fixed, let identity = group.fixedIdentity else {
            throw FastwayError.savedSelectionUnavailable
        }
        try await client.bindSelection(in: group.name, identity: identity, remember: enabled)
        guard profile === instanceLock else { throw CancellationError() }
        var next = remembered
        next[group.name] = enabled ? SavedSelection(name: name, identity: identity) : nil
        do {
            try profile.saveSelections(next)
        } catch {
            try? await client.bindSelection(in: group.name, identity: identity, remember: remembers(group))
            throw error
        }
        remembered = next
    }

    public func forgetSelection(group: String? = nil) throws {
        guard !remembered.isEmpty || instanceLock == nil else { return }
        let profile = try instanceLock ?? store.lock()
        var next = try profile.readSelections()
        remembered = next
        guard !next.isEmpty else { return }
        if let group {
            guard next.removeValue(forKey: group) != nil else { return }
        } else {
            next.removeAll()
        }
        try profile.saveSelections(next)
        remembered = next
    }

    public func start() async throws -> (EngineClient, EngineSnapshot) {
        try await start(usingTunnel: UserDefaults.standard.bool(forKey: Self.tunnelPreference))
    }

    public func start(usingTunnel: Bool) async throws -> (EngineClient, EngineSnapshot) {
        guard instanceLock == nil else { throw FastwayError.anotherInstance }
        let profile = try store.lock()
        instanceLock = profile
        do {
            guard store.name != nil else { throw FastwayError.missingProfile }
            if managesSystemProxy { try systemProxy.restore() }
            remembered = try profile.readSelections()
            let company = try store.companyVPN()
            let token = UUID().uuidString + UUID().uuidString
            let output = Pipe()
            let input = Pipe()
            let process = Process()
            process.executableURL = try executable()
            process.arguments = profileArguments + ["--proxy-port", "0", "--control-port", "0", "--supervised"]
            process.environment = ProcessInfo.processInfo.environment.merging(["FASTWAY_CONTROL_TOKEN": token]) { _, current in current }
            process.environment?["FASTWAY_COMPANY_ROUTES"] = try company?.encodedRoutes()
            let control = try company.map {
                try CompanyVPNControl(configuration: $0, writer: input.fileHandleForWriting)
            }
            if managesSystemProxy && usingTunnel {
                let session = try makeTunnel()
                process.environment?.merge(session.network.environment) { _, new in new }
                tunnel = session
                confirmedEgress = session.network
            }
            process.standardInput = input
            process.standardOutput = output
            process.standardError = FileHandle.nullDevice
            try process.run()
            self.process = process
            self.input = input
            defer { try? output.fileHandleForReading.close() }
            let ready = try await readReady(output.fileHandleForReading)
            try checkSession(process)
            let api = EngineClient(port: ready.controlPort, secret: token)
            client = api
            if !remembered.isEmpty {
                do { try await api.restore(remembered) }
                catch { throw FastwayError.savedSelectionUnavailable }
            }
            let snapshot = try await api.snapshot()
            guard snapshot.proxyPort == ready.proxyPort, process.isRunning else { throw FastwayError.engineStart("") }
            try control?.requireSupport(snapshot)
            proxyPort = ready.proxyPort
            if managesSystemProxy {
                var reachable = false
                for attempt in 0..<3 {
                    try Task.checkCancellation()
                    guard process.isRunning else { throw FastwayError.engineStart("") }
                    if await ProxyConnectivity.check(port: ready.proxyPort, endpoints: connectivityEndpoints) {
                        reachable = true
                        break
                    }
                    if attempt < 2 { try await Task.sleep(for: .seconds(1)) }
                }
                guard reachable else { throw FastwayError.proxyUnreachable }
                if let tunnel {
                    try await startTunnel(tunnel, process: process, port: ready.proxyPort)
                } else {
                    try await enableSystemProxy(port: ready.proxyPort)
                }
            }
            let current = try await api.snapshot(since: snapshot)
            try checkSession(process)
            try control?.requireSupport(current)
            companyVPN = control
            return (api, current)
        } catch {
            guard instanceLock === profile else { throw CancellationError() }
            if usesTunnel, let issue = error as? TunnelIssue { recordTunnelEvent(.stopped(reason: issue)) }
            try stop()
            throw error
        }
    }

    private func enableSystemProxy(port: UInt16) async throws {
        if systemProxy.needsRestore {
            guard recoveryProcess?.isRunning == true, systemProxy.isApplied(port: port) else {
                throw FastwayError.proxyOverridden
            }
            return
        }
        let owner = UUID().uuidString
        do {
            try await startRecovery(owner: owner)
            try systemProxy.enable(port: port, owner: owner)
            let deadline = ContinuousClock.now + .seconds(5)
            while !systemProxy.isApplied(port: port), ContinuousClock.now < deadline {
                try await Task.sleep(for: .milliseconds(100))
            }
            guard systemProxy.isApplied(port: port) else { throw FastwayError.proxyOverridden }
            guard recoveryProcess?.isRunning == true else { throw FastwayError.engineStart("网络恢复进程未启动。") }
        } catch {
            try systemProxy.restore(owner: owner)
            disarmRecovery()
            throw error
        }
    }

    private func checkSession(_ process: Process) throws {
        try Task.checkCancellation()
        guard !stopping, self.process === process else { throw CancellationError() }
        guard process.isRunning else { throw TunnelIssue.coreExited }
        if recoveryFailed { throw TunnelIssue.recoveryHelperExited }
    }

    private func startTunnel(_ tunnel: any TunnelTransport, process: Process, port: UInt16,
                             allowInstallation: Bool = true) async throws {
        try checkSession(process)
        let helper = try tunnelProgram()
        try await tunnel.start(program: helper, pid: process.processIdentifier, port: port,
                               allowInstallation: allowInstallation)
        try checkSession(process)
        do {
            try await tunnel.verifyConnectivity(endpoints: connectivityEndpoints)
        } catch {
            try checkSession(process)
            if let issue = tunnel.issue { throw issue }
            if allowInstallation || error is CancellationError { throw error }
            throw TunnelIssue.probeFailed
        }
        try checkSession(process)
        if let issue = tunnel.issue { throw issue }
    }

    public func confirmTunnelExit(_ observed: TunnelIssue) async -> TunnelIssue {
        guard !Task.isCancelled, observed == .dnsMissing, let tunnel else { return observed }
        try? await tunnel.stop()
        return tunnel.exitReason(after: observed)
    }

    public func recoverTunnel(after delay: Duration) async throws {
        guard !switchingTunnel, let tunnel, let process, let client, let proxyPort else {
            throw CancellationError()
        }
        switchingTunnel = true
        defer { if self.process === process { switchingTunnel = false } }
        try checkSession(process)
        do {
            try await withdrawPendingTunnel(process)
            try await tunnel.stop()
            try checkSession(process)
            try await Task.sleep(for: delay)
            try checkSession(process)
            try await attachTunnel(process: process, client: client, port: proxyPort, automatic: true)
        } catch {
            try checkSession(process)
            if error is CancellationError { throw CancellationError() }
            throw error as? TunnelIssue ?? .serviceUnavailable
        }
    }

    public var canConnectCompanyVPN: Bool {
        guard let companyVPN, !companyVPN.status.active, isRunning, proxyPort != nil,
              !stopping, !recoveryFailed, !switchingTunnel, pendingTunnel == nil else { return false }
        if let tunnel { return confirmedEgress == tunnel.network && tunnel.issue == nil }
        return confirmedEgress == nil && ownsSystemProxy
    }

    public func connectCompanyVPN(keyPassword: String, password: String) throws {
        guard let companyVPN, canConnectCompanyVPN else {
            throw FastwayError.companyVPN(.unavailable)
        }
        try companyVPN.connect(keyPassword: keyPassword, password: password)
    }

    public func disconnectCompanyVPN() throws {
        guard isRunning, !stopping else { return }
        try companyVPN?.disconnect()
    }

    public func setTunnelEnabled(_ enabled: Bool) async throws {
        guard companyVPN?.status.active != true else {
            throw FastwayError.tunnelStart("请先断开公司 VPN。")
        }
        guard !switchingTunnel, let process, process.isRunning, let client, let proxyPort else {
            throw FastwayError.tunnelStart("当前连接无法切换。")
        }
        guard enabled != usesTunnel else { return }
        switchingTunnel = true
        defer { if self.process === process { switchingTunnel = false } }
        try await withdrawPendingTunnel(process)
        if let tunnel {
            if managesSystemProxy { try await enableSystemProxy(port: proxyPort) }
            try checkSession(process)
            try await tunnel.stop()
            try checkSession(process)
            try await clearEgress(client)
            try checkSession(process)
            self.tunnel = nil
        } else {
            try await attachTunnel(process: process, client: client, port: proxyPort, automatic: false)
        }
    }

    private func withdrawPendingTunnel(_ process: Process) async throws {
        if let pendingTunnel {
            try await pendingTunnel.stop()
            guard self.process === process else { throw CancellationError() }
            self.pendingTunnel = nil
        }
        try checkSession(process)
    }

    private func clearEgress(_ client: EngineClient) async throws {
        confirmedEgress = nil
        try await client.setEgress(nil)
    }

    private func attachTunnel(process: Process, client: EngineClient, port: UInt16, automatic: Bool) async throws {
        let candidate: any TunnelTransport
        do { candidate = try makeTunnel() }
        catch is FastwayError where automatic { throw TunnelIssue.networkUnavailable }
        pendingTunnel = candidate
        do {
            if confirmedEgress != candidate.network {
                confirmedEgress = nil
                do { try await client.setEgress(candidate.network) }
                catch where automatic { throw TunnelIssue.controllerFailed }
                try checkSession(process)
                confirmedEgress = candidate.network
            }
            try await startTunnel(candidate, process: process, port: port, allowInstallation: !automatic)
            try checkSession(process)
            tunnel = candidate
            pendingTunnel = nil
        } catch {
            guard self.process === process else { throw CancellationError() }
            candidate.releaseLease()
            try await withdrawPendingTunnel(process)
            if !automatic { try await clearEgress(client) }
            if let failure = error as? TunnelIssue { throw candidate.exitReason(after: failure) }
            throw error
        }
    }

    public var ownsSystemProxy: Bool {
        if let tunnel { return tunnel.issue == nil }
        guard managesSystemProxy, let proxyPort else { return true }
        return systemProxy.isApplied(port: proxyPort)
    }

    public func stop() throws {
        try stop {
            if managesSystemProxy { try systemProxy.restore() }
        }
    }

    func stop(restoringProxy restore: () throws -> Void) throws {
        guard instanceLock != nil else { return }
        stopping = true
        try? companyVPN?.disconnect()
        let hadTunnel = tunnel != nil || pendingTunnel != nil
        releaseTunnels()
        do {
            try restore()
        } catch {
            if hadTunnel { recordTunnelEvent(.cleanupFailed) }
            throw error
        }
        shutdownProcess()
        instanceLock = nil
    }

    private func executable() throws -> URL {
        let override = ProcessInfo.processInfo.environment["FASTWAY_CORE_EXECUTABLE"].map { URL(fileURLWithPath: $0) }
        let sibling = Bundle.main.executableURL?.deletingLastPathComponent().appendingPathComponent("fastway-core")
        guard let url = override ?? sibling, FileManager.default.isExecutableFile(atPath: url.path)
        else { throw FastwayError.missingEngine }
        return url
    }

    private func tunnelProgram() throws -> URL {
        try executable().deletingLastPathComponent().appendingPathComponent("fastway-tunnel")
    }

    public var tunnelNeedsInstallation: Bool {
        guard managesSystemProxy, let program = try? tunnelProgram() else { return false }
        return (try? TunnelService.isInstalled(program: program)) == false
    }

    public func installTunnelService(prompt: String) async throws {
        let lock = try instanceLock ?? store.lock()
        defer { withExtendedLifetime(lock) {} }
        try await TunnelService.installOrRepair(program: tunnelProgram(), prompt: prompt)
    }

    private func disarmRecovery() {
        try? recoveryInput?.fileHandleForWriting.write(contentsOf: Data("disarm\n".utf8))
        try? recoveryInput?.fileHandleForWriting.close()
        recoveryInput = nil
        recoveryProcess = nil
    }

    private func releaseTunnels() {
        tunnel?.releaseLease()
        pendingTunnel?.releaseLease()
        tunnel = nil
        pendingTunnel = nil
    }

    private func shutdownProcess() {
        stopping = false
        switchingTunnel = false
        confirmedEgress = nil
        disarmRecovery()
        try? input?.fileHandleForWriting.close()
        if process?.isRunning == true { process?.terminate() }
        client?.close()
        client = nil
        process = nil
        input = nil
        companyVPN = nil
        proxyPort = nil
    }

    private func readReady(_ handle: FileHandle) async throws -> Ready {
        try JSONDecoder().decode(Ready.self, from: await readLine(handle))
    }

    private func startRecovery(owner: String) async throws {
        let program = try executable().deletingLastPathComponent().appendingPathComponent("FastwayRecovery")
        guard FileManager.default.isExecutableFile(atPath: program.path) else {
            throw FastwayError.engineStart("缺少网络恢复组件，请重新安装应用。")
        }
        let process = Process()
        let input = Pipe()
        let output = Pipe()
        guard fcntl(input.fileHandleForWriting.fileDescriptor, F_SETNOSIGPIPE, 1) == 0 else {
            throw FastwayError.engineStart("")
        }
        process.executableURL = program
        process.arguments = [store.directory.path, owner]
        process.standardInput = input
        process.standardOutput = output
        process.standardError = FileHandle.nullDevice
        try process.run()
        recoveryProcess = process
        recoveryInput = input
        try input.fileHandleForWriting.write(contentsOf: systemProxy.recoveryAuthorization())
        defer { try? output.fileHandleForReading.close() }
        guard try await readLine(output.fileHandleForReading) == Data("ready".utf8), process.isRunning else {
            throw FastwayError.engineStart("网络恢复组件未就绪。")
        }
    }

    private func readLine(_ handle: FileHandle) async throws -> Data {
        let fd = handle.fileDescriptor
        guard fcntl(fd, F_SETFL, O_NONBLOCK) == 0 else { throw FastwayError.engineStart("") }
        let deadline = ContinuousClock.now + .seconds(25)
        var bytes = [UInt8](repeating: 0, count: 256)
        var data = Data()
        while ContinuousClock.now < deadline {
            let count = read(fd, &bytes, bytes.count)
            if count > 0 {
                data.append(contentsOf: bytes.prefix(count))
                if let newline = data.firstIndex(of: 10) {
                    return Data(data.prefix(upTo: newline))
                }
                guard data.count < 1_024 else { break }
            } else if count == 0 || (errno != EAGAIN && errno != EINTR) {
                break
            }
            try await Task.sleep(for: .milliseconds(40))
        }
        throw FastwayError.engineStart("请检查配置、网络和订阅可用性。")
    }
}
