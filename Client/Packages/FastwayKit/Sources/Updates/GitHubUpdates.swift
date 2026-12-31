public import Domain
import Foundation

public struct GitHubUpdates: UpdateService {
    public static let releases = URL(string: "https://github.com/fastproxy/fastway/releases")!

    private static let maximumSize = 1 << 20
    private let session: URLSession

    public init() {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.timeoutIntervalForRequest = 15
        configuration.timeoutIntervalForResource = 30
        configuration.httpShouldSetCookies = false
        configuration.requestCachePolicy = .reloadIgnoringLocalCacheData
        configuration.httpAdditionalHeaders = ["User-Agent": "Fastway", "Accept-Language": "en"]
        session = URLSession(configuration: configuration)
    }

    public func latestRelease() async throws(UpdateError) -> AppRelease {
        let data: Data
        let response: URLResponse
        do {
            (data, response) = try await session.data(from: Self.releases.appending(path: "latest/download/latest.json"))
        } catch {
            throw .unreachable
        }
        switch (response as? HTTPURLResponse)?.statusCode {
        case 200: break
        case 404: throw .notPublished
        default: throw .unreachable
        }
        guard data.count <= Self.maximumSize else { throw .unreadable }
        return try UpdateManifest(data, platform: "macos", releasePage: Self.releases).latest
    }
}
