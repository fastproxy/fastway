import Darwin
import Foundation

struct SavedSelection: Codable, Equatable, Sendable {
    let name: String
    let identity: String
}

public struct ProfileStore {
    public let directory: URL
    public var profileURL: URL { directory.appendingPathComponent("profile.yaml") }
    private var metadataURL: URL { directory.appendingPathComponent("profile.json") }

    private struct Metadata: Codable {
        let name: String
        let sourceDirectory: URL
        let refreshMinutes: Int?
        var selections: [String: SavedSelection]?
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
    var savedSelections: [String: SavedSelection] { metadata?.selections ?? [:] }

    private var metadata: Metadata? { try? readMetadata() }

    private func readMetadata() throws -> Metadata? {
        do {
            return try JSONDecoder().decode(Metadata.self, from: Data(contentsOf: metadataURL))
        } catch CocoaError.fileReadNoSuchFile {
            return nil
        } catch {
            throw FastwayError.invalidProfile("无法读取配置来源或固定记录，请检查文件权限或重新导入。")
        }
    }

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
            while flock(fd, LOCK_EX | LOCK_NB) != 0 {
                let error = errno
                if error == EINTR { continue }
                close(fd)
                if error == EWOULDBLOCK { throw FastwayError.anotherInstance }
                throw POSIXError(POSIXErrorCode(rawValue: error) ?? .EIO)
            }
            descriptor = fd
            self.store = store
            if store.needsRecovery { try restore() }
        }

        deinit {
            while flock(descriptor, LOCK_UN) != 0 && errno == EINTR {}
            close(descriptor)
        }

        func importProfile(data: Data, selectedURL: URL) throws {
            let details = Metadata(name: selectedURL.lastPathComponent,
                                   sourceDirectory: selectedURL.deletingLastPathComponent(), refreshMinutes: nil)
            try commit(data, details)
        }

        func updateSubscription(data: Data, minutes: Int, preserveSelections: Bool = false) throws {
            let imported = try store.readMetadata()
            let details = Metadata(name: imported?.name ?? "网络订阅",
                                   sourceDirectory: imported?.sourceDirectory ?? store.directory,
                                   refreshMinutes: minutes, selections: preserveSelections ? imported?.selections : nil)
            try commit(data, details)
        }

        func readSelections() throws -> [String: SavedSelection] {
            try store.readMetadata()?.selections ?? [:]
        }

        func saveSelections(_ selections: [String: SavedSelection]) throws {
            defer { withExtendedLifetime(self) {} }
            guard var details = try store.readMetadata() else { throw FastwayError.missingProfile }
            guard selections.count <= 64, try JSONEncoder().encode(selections).count <= 64 * 1024 else {
                throw FastwayError.savedSelectionLimit
            }
            details.selections = selections.isEmpty ? nil : selections
            try writePrivate(JSONEncoder().encode(details), to: store.metadataURL)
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
