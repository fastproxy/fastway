public import Foundation

public struct AppVersion: Comparable, Hashable, Codable, Sendable, CustomStringConvertible {
    public let date: Int
    public let build: Int

    public init?(_ text: String) {
        guard let match = text.wholeMatch(of: /([0-9]{8})-([1-9][0-9]{0,5})/), let date = Int(match.1), let build = Int(match.2)
        else { return nil }
        self.date = date
        self.build = build
    }

    public init(from decoder: any Decoder) throws {
        let container = try decoder.singleValueContainer()
        guard let version = Self(try container.decode(String.self)) else {
            throw DecodingError.dataCorruptedError(in: container, debugDescription: "Invalid version")
        }
        self = version
    }

    public func encode(to encoder: any Encoder) throws {
        var container = encoder.singleValueContainer()
        try container.encode(description)
    }

    public var description: String { "\(date)-\(build)" }

    public static func < (lhs: Self, rhs: Self) -> Bool { (lhs.date, lhs.build) < (rhs.date, rhs.build) }
}

public struct AppRelease: Equatable, Codable, Sendable {
    public struct Asset: Equatable, Codable, Sendable {
        public let architecture: String
        public let kind: String
        public let url: URL
        public let size: Int64
    }

    public let version: AppVersion
    public let minimumSystemVersion: String
    public let notes: URL
    public let assets: [Asset]

    public func asset(for architecture: String) -> Asset? {
        assets.first { $0.architecture == architecture } ?? assets.first { $0.architecture == "universal" }
    }

    public func supports(_ system: OperatingSystemVersion) -> Bool {
        let parts = minimumSystemVersion.split(separator: ".").map { Int($0) ?? .max }
        let running = [system.majorVersion, system.minorVersion, system.patchVersion]
        for (index, value) in running.enumerated() {
            let required = index < parts.count ? parts[index] : 0
            if value != required { return value > required }
        }
        return true
    }
}

public enum UpdateError: Error, Equatable, Sendable {
    case notPublished, unreachable, unreadable, newerFormat

    public var message: String {
        switch self {
        case .notPublished: tr("No release has been published for macOS yet.")
        case .unreachable: tr("Couldn’t reach GitHub. Check your connection and try again.")
        case .unreadable: tr("The update information couldn’t be read. Try again later.")
        case .newerFormat: tr("This version can’t read the update information. Download the latest version from GitHub.")
        }
    }
}

public struct UpdateManifest: Sendable {
    public static let schema = 1

    private let release: AppRelease

    public init(_ data: Data, platform: String, releasePage: URL) throws(UpdateError) {
        struct Header: Decodable { let schema: Int }
        guard let header = try? JSONDecoder().decode(Header.self, from: data) else { throw .unreadable }
        guard header.schema == Self.schema else { throw .newerFormat }
        let decoder = JSONDecoder()
        decoder.userInfo[.platform] = platform
        guard let body = try? decoder.decode(Body.self, from: data) else { throw .unreadable }
        guard let release = body.release else { throw .notPublished }
        guard ([release.notes] + release.assets.map(\.url)).allSatisfy({ $0.isInside(releasePage) }) else { throw .unreadable }
        self.release = release
    }

    public var latest: AppRelease { release }

    private struct Body: Decodable {
        let release: AppRelease?

        private struct Key: CodingKey {
            let stringValue: String
            let intValue: Int? = nil
            init(_ value: String) { stringValue = value }
            init?(stringValue: String) { self.init(stringValue) }
            init?(intValue: Int) { nil }
        }

        init(from decoder: any Decoder) throws {
            let platforms = try decoder.container(keyedBy: Key.self).nestedContainer(keyedBy: Key.self, forKey: Key("platforms"))
            guard let platform = decoder.userInfo[.platform] as? String else {
                release = nil
                return
            }
            release = try platforms.decodeIfPresent(AppRelease.self, forKey: Key(platform))
        }
    }
}

private extension CodingUserInfoKey {
    static let platform = CodingUserInfoKey(rawValue: "platform")!
}

private extension URL {
    func isInside(_ parent: URL) -> Bool {
        let path = path(percentEncoded: true)
        return scheme == "https" && user() == nil && port == nil && host() == parent.host()
            && path.hasPrefix(parent.path() + "/") && !path.contains("%") && !path.contains("\\")
            && path.split(separator: "/").allSatisfy { $0 != "." && $0 != ".." }
    }
}

public protocol UpdateService: Sendable {
    func latestRelease() async throws(UpdateError) -> AppRelease
}
