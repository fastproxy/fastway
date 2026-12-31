import Darwin
import Foundation

public enum CompanyVPNStatus: String, Decodable, Sendable {
    case disconnected, connecting, connected, connectedNoDNS, stopping, failed, missing, invalid, timeout, networkChanged

    package var active: Bool {
        self == .connecting || self == .connected || self == .connectedNoDNS || self == .stopping
    }
}

package struct CompanyVPNConfiguration: Codable, Equatable, Sendable {
    package let gateway: String
    package let username: String
    package let group: String
    package let ca: String
    package let certificate: String
    package let routes: [String]

    package init(gateway: String, username: String, group: String, ca: String, certificate: String, routes: [String]) {
        self.gateway = gateway
        self.username = username
        self.group = group
        self.ca = ca
        self.certificate = certificate
        self.routes = routes
    }

    fileprivate static func encode(_ value: some Encodable) throws -> Data {
        let encoder = JSONEncoder()
        encoder.outputFormatting = .withoutEscapingSlashes
        return try encoder.encode(value)
    }

    private static func validRoute(_ route: String) -> Bool {
        if let slash = route.firstIndex(of: "/") {
            let prefix = route[route.index(after: slash)...]
            let octets = route[..<slash].split(separator: ".", omittingEmptySubsequences: false)
            guard octets.count == 4, let bits = Int(prefix), (1...32).contains(bits), String(bits) == prefix else { return false }
            var ip: UInt32 = 0
            for octet in octets {
                guard let value = UInt8(octet), String(value) == octet else { return false }
                ip = (ip << 8) | UInt32(value)
            }
            return ip & (UInt32.max >> bits) == 0
        }
        let labels = route.split(separator: ".", omittingEmptySubsequences: false)
        guard route.utf8.count <= 253, labels.count >= 2, let last = labels.last,
              last.utf8.contains(where: { (97...122).contains($0) }) else { return false }
        return labels.allSatisfy { label in
            (1...63).contains(label.utf8.count) && label.first != "-" && label.last != "-" &&
                label.utf8.allSatisfy { (97...122).contains($0) || (48...57).contains($0) || $0 == 45 }
        }
    }

    func encodedRoutes() throws -> String {
        guard (1...64).contains(routes.count), routes.allSatisfy(Self.validRoute) else {
            throw FastwayError.companyVPN("请填写 1 到 64 个小写域名后缀或 IPv4 网段，网段须使用网络地址和 /1 到 /32 前缀。")
        }
        let data = try Self.encode(routes)
        guard data.count <= 4096 else { throw FastwayError.companyVPN("公司目标总长度不能超过 4096 字节。") }
        return String(decoding: data, as: UTF8.self)
    }

    private static func singleLine(_ value: String) -> Bool {
        !value.utf8.contains { $0 == 0 || $0 == 10 || $0 == 13 }
    }

    func validate() throws {
        guard [gateway, username, group, ca, certificate].allSatisfy(Self.singleLine),
              ![username, group].contains(where: { $0.hasPrefix(" ") || $0.hasPrefix("\t") }) else {
            throw FastwayError.companyVPN("设置不能包含换行，用户名和认证组开头不能有空格或制表符。")
        }
        let authority = gateway.dropFirst(8).prefix { $0 != "/" }
        guard gateway.prefix(8).lowercased() == "https://", !authority.isEmpty,
              !authority.contains("%"), authority.last != ":", !gateway.contains("\\"),
              gateway.rangeOfCharacter(from: CharacterSet.controlCharacters.union(.whitespacesAndNewlines)) == nil,
              let url = URLComponents(string: gateway), url.host?.isEmpty == false,
              url.user == nil, url.password == nil, url.query == nil, url.fragment == nil,
              url.url != nil, (1...65535).contains(url.port ?? 443) else {
            throw FastwayError.companyVPN("请使用 HTTPS 网关地址，可含端口和路径，不能含账号、密码、查询或片段。")
        }
        guard ca.hasPrefix("/"), ["pem", "crt", "cer"].contains((ca as NSString).pathExtension.lowercased()),
              certificate.hasPrefix("/"), ["p12", "pfx"].contains((certificate as NSString).pathExtension.lowercased()) else {
            throw FastwayError.companyVPN("请选择 PEM 格式的 CA 证书和 P12 或 PFX 客户端证书。")
        }
        _ = try encodedRoutes()
        _ = try connectCommand(keyPassword: "", password: "")
    }

    func connectCommand(keyPassword: String, password: String) throws -> Data {
        guard [keyPassword, password].allSatisfy({ $0.utf8.count <= 512 && Self.singleLine($0) }),
              !keyPassword.hasPrefix(" "), !keyPassword.hasPrefix("\t") else {
            throw FastwayError.companyVPN("每个密码最多 512 字节且不能含换行，证书密码开头不能有空格或制表符。")
        }
        var data = try Self.encode([
            "command": "connect", "gateway": gateway, "username": username, "group": group,
            "ca": ca, "certificate": certificate, "keyPassword": keyPassword, "password": password
        ])
        guard data.count <= 8192 else { throw FastwayError.companyVPN("公司 VPN 登录信息过长。") }
        data.append(10)
        return data
    }
}

extension ProfileStore {
    var companyVPNURL: URL { directory.appendingPathComponent("company-vpn.json") }

    package func companyVPN() throws -> CompanyVPNConfiguration? {
        do {
            let attributes = try FileManager.default.attributesOfItem(atPath: companyVPNURL.path)
            guard attributes[.type] as? FileAttributeType == .typeRegular,
                  let size = attributes[.size] as? Int, size <= 16 * 1024 else {
                throw FastwayError.companyVPN("公司 VPN 配置无效，请重新保存或移除。")
            }
            let configuration = try JSONDecoder().decode(CompanyVPNConfiguration.self, from: Data(contentsOf: companyVPNURL))
            try configuration.validate()
            return configuration
        } catch CocoaError.fileReadNoSuchFile {
            return nil
        } catch {
            throw FastwayError.companyVPN("无法读取公司 VPN 配置，请重新保存或移除。")
        }
    }

    package func saveCompanyVPN(_ configuration: CompanyVPNConfiguration?) throws {
        let profile = try lock()
        defer { withExtendedLifetime(profile) {} }
        if let configuration {
            try configuration.validate()
            try writePrivate(CompanyVPNConfiguration.encode(configuration), to: companyVPNURL)
        } else if unlink(companyVPNURL.path) != 0 && errno != ENOENT {
            throw FastwayError.companyVPN("无法移除公司 VPN 配置。")
        }
    }
}

@MainActor
package final class CompanyVPNControl {
    package let configuration: CompanyVPNConfiguration
    package private(set) var status = CompanyVPNStatus.disconnected
    private var sentRevision: UInt64 = 0
    private let writer: FileHandle
    private var writerFailed = false

    init(configuration: CompanyVPNConfiguration, writer: FileHandle) throws {
        self.configuration = configuration
        self.writer = writer
        let fd = writer.fileDescriptor
        guard fcntl(fd, F_SETNOSIGPIPE, 1) == 0, fcntl(fd, F_SETFL, O_NONBLOCK) == 0 else {
            throw FastwayError.engineStart("无法启用公司 VPN 控制。")
        }
    }

    func requireSupport(_ snapshot: EngineSnapshot) throws {
        guard snapshot.companyVPN == .disconnected, snapshot.companyVPNRevision == 0 else {
            throw FastwayError.engineStart("内核未确认公司目标保护，请更新 Fastway。")
        }
    }

    package func observe(_ snapshot: EngineSnapshot) {
        if snapshot.companyVPNRevision == sentRevision, let next = snapshot.companyVPN {
            status = next
        }
    }

    func connect(keyPassword: String, password: String) throws {
        guard !status.active else { throw FastwayError.companyVPN("公司 VPN 正在使用中。") }
        try send(configuration.connectCommand(keyPassword: keyPassword, password: password), next: .connecting)
    }

    func disconnect() throws {
        guard status.active && status != .stopping else { return }
        try send(Data("{\"command\":\"disconnect\"}\n".utf8), next: .stopping)
    }

    private func send(_ data: Data, next: CompanyVPNStatus) throws {
        let failure = FastwayError.companyVPN("无法发送公司 VPN 指令，请断开后重新连接 Fastway。")
        guard !writerFailed else { throw failure }
        let count = data.withUnsafeBytes { write(writer.fileDescriptor, $0.baseAddress, $0.count) }
        guard count == data.count else {
            writerFailed = true
            throw failure
        }
        sentRevision += 1
        status = next
    }
}
