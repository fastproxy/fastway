import Darwin
import Foundation

public enum FastwayError: LocalizedError {
    case invalidProfile(String)
    case missingProfile
    case missingEngine
    case subscriptionRefresh
    case engineStart(String)
    case tunnelStart(String)
    case controller(Int)
    case noNetworkService
    case networkPermission
    case networkConfiguration(Int32)
    case anotherInstance
    case proxyUnreachable
    case proxyOverridden

    public var errorDescription: String? {
        switch self {
        case let .invalidProfile(detail): "无法导入配置。\(detail)"
        case .missingProfile: "请先导入代理配置。"
        case .missingEngine: "找不到 Rust 内核。请使用打包后的 Fastway.app。"
        case .subscriptionRefresh: "订阅刷新失败，原缓存未更改。请检查订阅地址、节点协议和网络。"
        case let .engineStart(detail): "Rust 内核未能启动。\(detail)"
        case let .tunnelStart(detail): "TUN 连接失败。\(detail)"
        case let .controller(status): "内核请求失败（HTTP \(status)）。"
        case .noNetworkService: "当前网络位置没有启用的 Wi-Fi 或以太网服务。"
        case .networkPermission: "macOS 未授权更新系统代理。"
        case let .networkConfiguration(code): "无法更新 macOS 系统代理（\(code)）。"
        case .anotherInstance: "另一个 Fastway 实例正在使用此配置。"
        case .proxyUnreachable: "代理未通过外网连接检查，未启用系统代理。请检查节点、订阅或网络后重试。"
        case .proxyOverridden: "系统代理未切换到 Fastway，可能被其他代理软件修改。请关闭其他软件的系统代理后重试。"
        }
    }
}

public struct ProfileStore {
    public let directory: URL
    public var profileURL: URL { directory.appendingPathComponent("profile.yaml") }
    private var metadataURL: URL { directory.appendingPathComponent("profile.json") }

    private struct Metadata: Codable {
        let name: String
        let sourceDirectory: URL
        let refreshMinutes: Int?
    }

    public init(directory: URL) { self.directory = directory }

    public static func applicationSupport() throws -> Self {
        let support = try FileManager.default.url(
            for: .applicationSupportDirectory, in: .userDomainMask,
            appropriateFor: nil, create: true
        )
        return Self(directory: support.appendingPathComponent("Fastway", isDirectory: true))
    }

    public var name: String? {
        guard FileManager.default.fileExists(atPath: profileURL.path) else { return nil }
        return metadata?.name ?? "自定义配置"
    }

    public var assetDirectory: URL {
        metadata?.sourceDirectory ?? directory
    }

    public var refreshMinutes: Int { metadata?.refreshMinutes ?? 60 }

    private var metadata: Metadata? {
        guard let data = try? Data(contentsOf: metadataURL) else { return nil }
        return try? JSONDecoder().decode(Metadata.self, from: data)
    }

    // A single lock protects the running engine, edits and crash recovery. The
    // presence of the journal means neither of the two new files is committed.
    private var journal: URL { directory.appendingPathComponent("profile-recovery.plist") }
    var needsRecovery: Bool { FileManager.default.fileExists(atPath: journal.path) }

    private struct Backup: Codable {
        let profile: Data?
        let metadata: Data?
    }

    func lock() throws -> LockedProfile {
        try LockedProfile(store: self)
    }

    public func importProfile(data: Data, selectedURL: URL) throws {
        try lock().importProfile(data: data, selectedURL: selectedURL)
    }

    public func updateSubscription(data: Data, minutes: Int) throws {
        try lock().updateSubscription(data: data, minutes: minutes)
    }

    final class LockedProfile {
        private let store: ProfileStore
        private let descriptor: Int32

        fileprivate init(store: ProfileStore) throws {
            try createPrivateDirectory(store.directory)
            let url = store.directory.appendingPathComponent("session.lock")
            let fd = open(url.path, O_CREAT | O_RDWR | O_CLOEXEC, S_IRUSR | S_IWUSR)
            guard fd >= 0 else { throw POSIXError(.EACCES) }
            guard flock(fd, LOCK_EX | LOCK_NB) == 0 else {
                close(fd)
                throw FastwayError.anotherInstance
            }
            descriptor = fd
            self.store = store
            if store.needsRecovery { try restore() }
        }

        deinit { close(descriptor) }

        func importProfile(data: Data, selectedURL: URL) throws {
            let details = Metadata(name: selectedURL.lastPathComponent,
                                   sourceDirectory: selectedURL.deletingLastPathComponent(), refreshMinutes: nil)
            try commit(data, details)
        }

        func updateSubscription(data: Data, minutes: Int) throws {
            let imported = store.metadata
            let details = Metadata(name: imported?.name ?? "网络订阅",
                                   sourceDirectory: imported?.sourceDirectory ?? store.directory,
                                   refreshMinutes: minutes)
            try commit(data, details)
        }

        private func commit(_ data: Data, _ details: Metadata) throws {
            defer { withExtendedLifetime(self) {} }
            let metadata = try JSONEncoder().encode(details)
            let backup = try Backup(profile: read(store.profileURL), metadata: read(store.metadataURL))
            try writePrivate(PropertyListEncoder().encode(backup), to: store.journal)
            do {
                try writePrivate(data, to: store.profileURL)
                try writePrivate(metadata, to: store.metadataURL)
                try FileManager.default.removeItem(at: store.journal)
            } catch {
                try restore()
                throw error
            }
        }

        private func read(_ url: URL) throws -> Data? {
            do { return try Data(contentsOf: url) }
            catch CocoaError.fileReadNoSuchFile { return nil }
        }

        private func restore() throws {
            let backup = try PropertyListDecoder().decode(Backup.self, from: Data(contentsOf: store.journal))
            for (url, data) in [(store.profileURL, backup.profile), (store.metadataURL, backup.metadata)] {
                if let data {
                    try writePrivate(data, to: url)
                } else if unlink(url.path) != 0 && errno != ENOENT {
                    throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO)
                }
            }
            try FileManager.default.removeItem(at: store.journal)
        }
    }

}

func createPrivateDirectory(_ url: URL) throws {
    try FileManager.default.createDirectory(
        at: url, withIntermediateDirectories: true,
        attributes: [.posixPermissions: 0o700]
    )
}

func writePrivate(_ data: Data, to url: URL) throws {
    try data.write(to: url, options: .atomic)
    try FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: url.path)
}
