import Darwin
import Foundation
import SystemConfiguration

public enum PhysicalNetwork {
    static func primary(read: (String) -> [String: Any]?) -> [String: Any]? {
        read("State:/Network/Global/IPv4") ?? read("State:/Network/Global/IPv6")
    }

    static func primary(in store: SCDynamicStore) -> [String: Any]? {
        primary { SCDynamicStoreCopyValue(store, $0 as CFString) as? [String: Any] }
    }

    public static func identity() -> [String]? {
        guard let store = SCDynamicStoreCreate(nil, "Fastway" as CFString, nil, nil) else { return nil }
        return identity { SCDynamicStoreCopyValue(store, $0 as CFString) as? [String: Any] }
    }

    static func identity(read: (String) -> [String: Any]?) -> [String]? {
        var identity: [String] = []
        for family in ["IPv4", "IPv6"] {
            guard let state = read("State:/Network/Global/\(family)"),
                  let name = state["PrimaryInterface"] as? String,
                  let service = state["PrimaryService"] as? String,
                  let address = read("State:/Network/Interface/\(name)/\(family)"),
                  let ips = address["Addresses"] as? [String], !ips.isEmpty else { continue }
            identity += [family, name, service, state["Router"] as? String ?? ""] + ips.sorted()
        }
        return identity.isEmpty ? nil : identity
    }
}

struct TunnelNetwork: Equatable, Sendable {
    let interface: String
    let servers: [String]
    let gateways: [String]
    let service: String

    var environment: [String: String] {
        ["FASTWAY_TUN_EGRESS": interface, "FASTWAY_TUN_DNS": servers.joined(separator: ",")]
    }
}

@MainActor
protocol TunnelTransport: AnyObject {
    var network: TunnelNetwork { get }
    var issue: TunnelIssue? { get }
    func start(program: URL, pid: Int32, port: UInt16, allowInstallation: Bool) async throws
    func verifyConnectivity(endpoints: [URL]) async throws
    func releaseLease()
    func stop() async throws
}

extension TunnelTransport {
    func exitReason(after observed: TunnelIssue) -> TunnelIssue {
        guard observed == .dnsMissing, let issue, issue != .leaseEnded else { return observed }
        return issue
    }
}

@MainActor
final class TunnelSession: TunnelTransport {
    private let store: SCDynamicStore
    let network: TunnelNetwork
    private var corePID: Int32?
    private var launcher: Process?
    private var leaseInput: FileHandle?
    private var leaseProcess: Process?
    private var released = false

    deinit { try? leaseInput?.close() }

    func releaseLease() {
        released = true
        try? leaseInput?.close()
        leaseInput = nil
    }

    private var withdrawalPending: Bool {
        launcher?.isRunning == true || leaseProcess?.isRunning == true || dnsPublished
    }

    func stop() async throws {
        releaseLease()
        let deadline = ContinuousClock.now + .seconds(6)
        while withdrawalPending {
            guard ContinuousClock.now < deadline else { throw TunnelIssue.withdrawalTimeout }
            try await Task.sleep(for: .milliseconds(100))
        }
        leaseProcess = nil
    }

    init() throws {
        guard let store = SCDynamicStoreCreate(nil, "Fastway" as CFString, nil, nil),
              let global = PhysicalNetwork.primary(in: store),
              let name = global["PrimaryInterface"] as? String, !name.hasPrefix("utun"), if_nametoindex(name) != 0,
              let service = global["PrimaryService"] as? String else {
            throw FastwayError.tunnelStart("无法确定物理网络接口。")
        }
        var servers: [String] = []
        for key in ["Setup:/Network/Service/\(service)/DNS", "State:/Network/Service/\(service)/DNS", "State:/Network/Global/DNS"] {
            let dict = SCDynamicStoreCopyValue(store, key as CFString) as? [String: Any]
            servers = (dict?["ServerAddresses"] as? [String] ?? []).filter(Self.isPhysicalResolver)
            if !servers.isEmpty { break }
        }
        guard !servers.isEmpty else { throw FastwayError.tunnelStart("无法读取物理网络的 DNS 服务器。") }
        self.store = store
        let gateways = Self.physicalGateways(store, interface: name)
        network = TunnelNetwork(interface: name, servers: servers, gateways: gateways, service: service)
        guard !gateways.isEmpty else { throw FastwayError.tunnelStart("无法读取物理接口的默认网关。") }
    }

    nonisolated static func isPhysicalResolver(_ server: String) -> Bool {
        var v4 = in_addr()
        var v6 = in6_addr()
        if inet_pton(AF_INET, server, &v4) == 1 {
            return v4.s_addr != inet_addr("198.18.0.1")
        }
        guard inet_pton(AF_INET6, server, &v6) == 1 else { return false }
        var virtual = in6_addr()
        inet_pton(AF_INET6, "::ffff:198.18.0.1", &virtual)
        return memcmp(&v6, &virtual, MemoryLayout<in6_addr>.size) != 0
    }

    private static func physicalGateways(_ store: SCDynamicStore, interface: String) -> [String] {
        ["IPv4", "IPv6"].compactMap { family in
            let key = "State:/Network/Global/\(family)" as CFString
            guard let state = SCDynamicStoreCopyValue(store, key) as? [String: Any],
                  state["PrimaryInterface"] as? String == interface,
                  let router = state["Router"] as? String else { return nil }
            if family == "IPv4" {
                var address = in_addr()
                return inet_pton(AF_INET, router, &address) == 1 ? router : nil
            }
            var address = in6_addr()
            let parts = router.components(separatedBy: "%")
            guard parts.count == 1 || (parts.count == 2 && parts[1] == interface),
                  inet_pton(AF_INET6, parts[0], &address) == 1 else { return nil }
            let linkLocal = withUnsafeBytes(of: address) { $0[0] == 0xfe && $0[1] & 0xc0 == 0x80 }
            return linkLocal ? "\(parts[0])%\(interface)" : parts[0]
        }
    }

    var environment: [String: String] { network.environment }

    var healthy: Bool { issue == nil }

    private var dnsPublished: Bool {
        guard let corePID else { return false }
        let key = "State:/Network/Service/Fastway-\(corePID)/DNS" as CFString
        return SCDynamicStoreCopyValue(store, key) != nil
    }

    var issue: TunnelIssue? {
        guard let launcher else { return .helperExited }
        guard launcher.isRunning else {
            if launcher.terminationReason == .uncaughtSignal { return .helperSignalled }
            return TunnelIssue(launcherStatus: launcher.terminationStatus)
        }
        guard leaseProcess?.isRunning == true else { return .leaseEnded }
        let state = PhysicalNetwork.primary(in: store)
        guard state?["PrimaryInterface"] as? String == network.interface else { return .interfaceChanged }
        guard state?["PrimaryService"] as? String == network.service else { return .serviceChanged }
        guard Self.physicalGateways(store, interface: network.interface) == network.gateways else { return .gatewayChanged }
        return dnsPublished ? nil : .dnsMissing
    }

    func verifyConnectivity(endpoints: [URL]) async throws {
        var lastFailure = ""
        for delay in [0, 1, 2] {
            try await Task.sleep(for: .seconds(delay))
            if let issue { throw issue }
            switch await ProxyConnectivity.probe(port: nil, endpoints: endpoints) {
            case .reachable: return
            case let .failed(reason): lastFailure = reason
            }
        }
        throw FastwayError.tunnelStart("虚拟网卡已建立，HTTPS 检查失败（\(lastFailure)）。")
    }

    func start(program: URL, pid: Int32, port: UInt16, allowInstallation: Bool = true) async throws {
        try await TunnelService.ensureInstalled(program: program, allowInstallation: allowInstallation)
        try Task.checkCancellation()
        guard !released else { throw CancellationError() }
        let lease = Process()
        let input = Pipe()
        lease.executableURL = URL(fileURLWithPath: "/bin/cat")
        lease.standardInput = input
        lease.standardOutput = FileHandle.nullDevice
        try lease.run()
        leaseInput = input.fileHandleForWriting
        leaseProcess = lease
        let process = Process()
        process.executableURL = program
        process.arguments = ["--connect", String(pid), String(port), String(lease.processIdentifier)]
        let errors = allowInstallation ? Pipe() : nil
        process.standardError = errors ?? FileHandle.nullDevice
        process.standardOutput = FileHandle.nullDevice
        try process.run()
        launcher = process
        corePID = pid
        var started = false
        defer {
            if !started && process.isRunning { process.terminate() }
        }
        let deadline = ContinuousClock.now + .seconds(allowInstallation ? 120 : 10)
        while let issue {
            try Task.checkCancellation()
            guard !released else { throw CancellationError() }
            if issue == .helperExited, let errors {
                let bytes = errors.fileHandleForReading.readDataToEndOfFile()
                let reason = String(decoding: bytes.prefix(800), as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)
                throw FastwayError.tunnelStart(reason.contains("(-128)") ? "管理员授权已取消。" : reason)
            }
            guard issue == .dnsMissing else { throw issue }
            guard ContinuousClock.now < deadline else { throw TunnelIssue.startupTimeout }
            try await Task.sleep(for: .milliseconds(150))
        }
        started = true
    }
}
