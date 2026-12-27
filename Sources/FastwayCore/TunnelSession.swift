import Darwin
import Foundation
import SystemConfiguration

@MainActor
final class TunnelSession {
    private let store: SCDynamicStore
    let interface: String
    let servers: [String]
    private let gateways: [String]
    private let service: String
    private var corePID: Int32?
    private var launcher: Process?
    private var leaseInput: FileHandle?
    private var leaseProcess: Process?

    deinit { try? leaseInput?.close() }

    func stop() async throws {
        try leaseInput?.close()
        leaseInput = nil
        let deadline = ContinuousClock.now + .seconds(6)
        while launcher?.isRunning == true {
            guard ContinuousClock.now < deadline else { throw FastwayError.tunnelStart("正在等待 TUN 释放路由。") }
            try await Task.sleep(for: .milliseconds(100))
        }
        leaseProcess = nil
    }

    init() throws {
        guard let store = SCDynamicStoreCreate(nil, "Fastway" as CFString, nil, nil),
              let global = SCDynamicStoreCopyValue(store, "State:/Network/Global/IPv4" as CFString) as? [String: Any],
              let name = global["PrimaryInterface"] as? String, !name.hasPrefix("utun"), if_nametoindex(name) != 0,
              let service = global["PrimaryService"] as? String else {
            throw FastwayError.tunnelStart("无法确定物理网络接口。")
        }
        var servers: [String] = []
        for key in ["Setup:/Network/Service/\(service)/DNS", "State:/Network/Service/\(service)/DNS", "State:/Network/Global/DNS"] {
            let dict = SCDynamicStoreCopyValue(store, key as CFString) as? [String: Any]
            servers = (dict?["ServerAddresses"] as? [String] ?? []).filter {
                var v4 = in_addr()
                var v6 = in6_addr()
                return inet_pton(AF_INET, $0, &v4) == 1 || inet_pton(AF_INET6, $0, &v6) == 1
            }
            if !servers.isEmpty { break }
        }
        guard !servers.isEmpty else { throw FastwayError.tunnelStart("无法读取物理网络的 DNS 服务器。") }
        self.store = store
        self.interface = name
        self.servers = servers
        self.service = service
        gateways = Self.physicalGateways(store, interface: name)
        guard !gateways.isEmpty else { throw FastwayError.tunnelStart("无法读取物理接口的默认网关。") }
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

    var environment: [String: String] {
        ["FASTWAY_TUN_EGRESS": interface, "FASTWAY_TUN_DNS": servers.joined(separator: ",")]
    }

    var healthy: Bool {
        guard let corePID, launcher?.isRunning == true else { return false }
        let key = "State:/Network/Service/Fastway-\(corePID)/DNS" as CFString
        let network = SCDynamicStoreCopyValue(store, "State:/Network/Global/IPv4" as CFString) as? [String: Any]
        return SCDynamicStoreCopyValue(store, key) != nil
            && network?["PrimaryInterface"] as? String == interface
            && network?["PrimaryService"] as? String == service
            && Self.physicalGateways(store, interface: interface) == gateways
    }

    func verifyConnectivity(endpoints: [URL]) async throws {
        // Publishing the DNS key precedes resolver propagation to client processes.
        // Allow fresh HTTPS connections while macOS switches to the virtual resolver.
        var lastFailure = ""
        for delay in [0, 1, 2] {
            try await Task.sleep(for: .seconds(delay))
            guard healthy else { throw FastwayError.tunnelStart("虚拟网卡或 DNS 已退出。") }
            switch await ProxyConnectivity.probe(port: nil, endpoints: endpoints) {
            case .reachable: return
            case let .failed(reason): lastFailure = reason
            }
        }
        throw FastwayError.tunnelStart("虚拟网卡已建立，HTTPS 检查失败（\(lastFailure)）。")
    }

    func start(program: URL, pid: Int32, port: UInt16) async throws {
        try await TunnelService.ensureInstalled(program: program)
        // The helper watches both the core and this EOF-bound process. Closing the
        // writer releases utun without terminating the core or its active proxy port.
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
        let errors = Pipe()
        process.standardError = errors
        process.standardOutput = FileHandle.nullDevice
        try process.run()
        launcher = process
        corePID = pid
        var started = false
        defer {
            if !started && process.isRunning { process.terminate() }
        }
        let deadline = ContinuousClock.now + .seconds(120)
        while !healthy && ContinuousClock.now < deadline {
            if !process.isRunning {
                let bytes = errors.fileHandleForReading.readDataToEndOfFile()
                let reason = String(decoding: bytes.prefix(800), as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)
                throw FastwayError.tunnelStart(reason.contains("(-128)") ? "管理员授权已取消。" : reason)
            }
            try await Task.sleep(for: .milliseconds(150))
        }
        guard healthy else { throw FastwayError.tunnelStart("等待 TUN 服务创建虚拟网卡超时。") }
        started = true
    }
}
