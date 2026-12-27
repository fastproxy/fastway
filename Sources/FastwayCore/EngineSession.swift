import Darwin
import Foundation

public struct SubscriptionSetting: Decodable, Equatable, Sendable {
    public let name: String
    public let address: String
    public let refreshMinutes: Int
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
    private var client: EngineClient?
    private var instanceLock: ProfileStore.LockedProfile?
    private var proxyPort: UInt16?
    private let connectivityEndpoints: [URL]
    public static let tunnelPreference = "Fastway.UseTUN"
    private var tunnel: TunnelSession?
    private var switchingTunnel = false
    public var usesTunnel: Bool { tunnel != nil }
    public var tunnelFailed: Bool { tunnel.map { !$0.healthy } ?? false }
    private var recoveryProcess: Process?
    private var recoveryInput: Pipe?

    public init(store: ProfileStore, managesSystemProxy: Bool = true) {
        self.store = store
        self.systemProxy = SystemProxy(directory: store.directory)
        self.managesSystemProxy = managesSystemProxy
        self.connectivityEndpoints = ProxyConnectivity.endpoints
    }

    init(store: ProfileStore, connectivityEndpoints: [URL]) {
        self.store = store
        self.systemProxy = SystemProxy(directory: store.directory)
        self.managesSystemProxy = true
        self.connectivityEndpoints = connectivityEndpoints
    }

    public var isRunning: Bool { process?.isRunning == true }
    public var requiresCleanup: Bool { instanceLock != nil }
    public var recoveryFailed: Bool { recoveryProcess.map { !$0.isRunning } ?? false }

    public func recover() throws {
        guard instanceLock == nil, store.needsRecovery || (managesSystemProxy && systemProxy.needsRestore) else { return }
        instanceLock = try store.lock()
        if managesSystemProxy { try systemProxy.restore() }
        instanceLock = nil
    }

    public func importProfile(_ url: URL) async throws {
        let profile = try store.lock()
        let bytes = try Data(contentsOf: url, options: .mappedIfSafe)
        guard bytes.count <= 20 * 1024 * 1024 else { throw FastwayError.invalidProfile("配置文件超过 20 MB。") }
        try createPrivateDirectory(store.directory)
        let candidate = store.directory.appendingPathComponent("import-\(UUID().uuidString).yaml")
        defer { try? FileManager.default.removeItem(at: candidate) }
        try writePrivate(bytes, to: candidate)
        let program = try executable()
        let valid = try await Task.detached(priority: .userInitiated) {
            let check = Process()
            check.executableURL = program
            check.arguments = ["--config", candidate.path, "--asset-dir", url.deletingLastPathComponent().path, "--check"]
            check.standardOutput = FileHandle.nullDevice
            check.standardError = FileHandle.nullDevice
            try check.run()
            check.waitUntilExit()
            return check.terminationStatus == 0
        }.value
        guard valid else { throw FastwayError.invalidProfile("配置没有可用节点，或使用了内核暂不支持的字段。") }
        try profile.importProfile(data: bytes, selectedURL: url)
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
        guard (1...1440).contains(minutes) else { throw FastwayError.invalidProfile("请输入 1 到 1440 分钟。") }
        if let address, address.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            throw FastwayError.invalidProfile("订阅地址不能为空。")
        }
        let address = address ?? "" // The CLI uses empty input only for interval changes.
        guard address.utf8.count <= 8192 else { throw FastwayError.invalidProfile("订阅地址过长。") }
        let program = try executable()
        let profile = try store.lock()
        let profileURL = store.profileURL
        let data = try await Task.detached(priority: .userInitiated) {
            let edit = Process()
            let input = Pipe()
            let output = Pipe()
            guard fcntl(input.fileHandleForWriting.fileDescriptor, F_SETNOSIGPIPE, 1) == 0 else {
                throw FastwayError.engineStart("")
            }
            edit.executableURL = program
            var arguments = ["--config", profileURL.path, "--set-subscription", String(minutes)]
            if let provider { arguments += ["--provider", provider] }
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
                throw FastwayError.invalidProfile("请检查 Clash YAML 订阅地址和刷新间隔。")
            }
            return result
        }.value
        try profile.updateSubscription(data: data, minutes: minutes)
    }

    public func start() async throws -> (EngineClient, EngineSnapshot) {
        guard instanceLock == nil else { throw FastwayError.anotherInstance }
        instanceLock = try store.lock()
        do {
            guard store.name != nil else { throw FastwayError.missingProfile }
            if managesSystemProxy { try systemProxy.restore() }
            let token = UUID().uuidString + UUID().uuidString
            let output = Pipe()
            let input = Pipe()
            let process = Process()
            process.executableURL = try executable()
            process.arguments = profileArguments + ["--proxy-port", "0", "--control-port", "0", "--supervised"]
            process.environment = ProcessInfo.processInfo.environment.merging(["FASTWAY_CONTROL_TOKEN": token]) { _, current in current }
            if managesSystemProxy && UserDefaults.standard.bool(forKey: Self.tunnelPreference) {
                let session = try TunnelSession()
                process.environment?.merge(session.environment) { _, new in new }
                tunnel = session
            }
            process.standardInput = input
            process.standardOutput = output
            process.standardError = FileHandle.nullDevice
            try process.run()
            self.process = process
            self.input = input
            defer { try? output.fileHandleForReading.close() }
            let ready = try await readReady(output.fileHandleForReading)
            let api = EngineClient(port: ready.controlPort, secret: token)
            client = api
            let snapshot = try await api.snapshot()
            guard snapshot.proxyPort == ready.proxyPort, process.isRunning else { throw FastwayError.engineStart("") }
            proxyPort = ready.proxyPort
            if managesSystemProxy {
                var reachable = false
                // A cold subscription starts without latency history. Allow automatic
                // selection to discover a working node, while the old network stays intact.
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
            return (api, try await api.snapshot(since: snapshot))
        } catch {
            if managesSystemProxy, systemProxy.needsRestore {
                do { try systemProxy.restore() } catch { throw error }
            }
            shutdownProcess()
            instanceLock = nil
            throw error
        }
    }

    private func enableSystemProxy(port: UInt16) async throws {
        if systemProxy.needsRestore {
            // A switch from an existing system-proxy session already owns these settings.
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

    private func startTunnel(_ tunnel: TunnelSession, process: Process, port: UInt16) async throws {
        let helper = try executable().deletingLastPathComponent().appendingPathComponent("fastway-tunnel")
        try await tunnel.start(program: helper, pid: process.processIdentifier, port: port)
        try await tunnel.verifyConnectivity(endpoints: connectivityEndpoints)
    }

    public func setTunnelEnabled(_ enabled: Bool) async throws {
        guard !switchingTunnel, let process, process.isRunning, let client, let proxyPort else {
            throw FastwayError.tunnelStart("当前连接无法切换。")
        }
        guard enabled != usesTunnel else { return }
        switchingTunnel = true
        defer { switchingTunnel = false }
        if let tunnel {
            // Keep the working tunnel until macOS confirms the replacement proxy.
            if managesSystemProxy { try await enableSystemProxy(port: proxyPort) }
            try await tunnel.stop()
            try await client.setEgress(nil)
            self.tunnel = nil
        } else {
            let candidate = try TunnelSession()
            do {
                try await client.setEgress(candidate)
                try await startTunnel(candidate, process: process, port: proxyPort)
                tunnel = candidate
            } catch {
                // Release the capture routes before allowing unbound outbound sockets.
                try await candidate.stop()
                try await client.setEgress(nil)
                throw error
            }
        }
    }

    public var ownsSystemProxy: Bool {
        if let tunnel { return tunnel.healthy }
        guard managesSystemProxy, let proxyPort else { return true }
        return systemProxy.isApplied(port: proxyPort)
    }

    public func stop() throws {
        // A passive instance must never take over another session's journal.
        guard instanceLock != nil else { return }
        if managesSystemProxy { try systemProxy.restore() }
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

    private func disarmRecovery() {
        // Only disarm after the system settings have been restored successfully.
        try? recoveryInput?.fileHandleForWriting.write(contentsOf: Data("disarm\n".utf8))
        try? recoveryInput?.fileHandleForWriting.close()
        recoveryInput = nil
        recoveryProcess = nil
    }

    private func shutdownProcess() {
        disarmRecovery()
        try? input?.fileHandleForWriting.close()
        if process?.isRunning == true { process?.terminate() }
        client?.close()
        client = nil
        process = nil
        input = nil
        tunnel = nil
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
