import Foundation

/// Exercises the HTTP CONNECT data path before any system proxy settings change.
struct ProxyConnectivity {
    static let endpoints = [
        URL(string: "https://www.gstatic.com/generate_204")!,
        URL(string: "https://cp.cloudflare.com/generate_204")!
    ]

    enum Result: Equatable, Sendable {
        case reachable
        case failed(String)
    }

    static func check(port: UInt16?, endpoints: [URL] = endpoints) async -> Bool {
        await probe(port: port, endpoints: endpoints) == .reachable
    }

    static func probe(port: UInt16?, endpoints: [URL] = endpoints) async -> Result {
        let configuration = URLSessionConfiguration.ephemeral
        if let port {
            configuration.connectionProxyDictionary = [
                "HTTPEnable": 1, "HTTPProxy": "127.0.0.1", "HTTPPort": Int(port),
                "HTTPSEnable": 1, "HTTPSProxy": "127.0.0.1", "HTTPSPort": Int(port),
                "SOCKSEnable": 0, "ProxyAutoConfigEnable": 0, "ProxyAutoDiscoveryEnable": 0
            ]
        } else {
            configuration.connectionProxyDictionary = ["HTTPEnable": 0, "HTTPSEnable": 0, "SOCKSEnable": 0, "ProxyAutoConfigEnable": 0, "ProxyAutoDiscoveryEnable": 0]
        }
        configuration.timeoutIntervalForRequest = 6
        configuration.timeoutIntervalForResource = 8
        let session = URLSession(configuration: configuration, delegate: NoRedirect(), delegateQueue: nil)
        defer { session.invalidateAndCancel() }
        return await withTaskGroup(of: Result.self) { group in
            for url in endpoints {
                group.addTask {
                    do {
                        let (_, response) = try await session.data(from: url)
                        let status = (response as? HTTPURLResponse)?.statusCode ?? 0
                        return status == 204 ? .reachable : .failed("\(url.host ?? "") HTTP \(status)")
                    } catch {
                        return .failed("\(url.host ?? "") \((error as NSError).code)")
                    }
                }
            }
            var failures: [String] = []
            for await result in group {
                switch result {
                case .reachable:
                    group.cancelAll()
                    session.invalidateAndCancel()
                    return .reachable
                case let .failed(reason):
                    failures.append(reason)
                }
            }
            return .failed(failures.sorted().joined(separator: "，"))
        }
    }
}

private final class NoRedirect: NSObject, URLSessionTaskDelegate {
    func urlSession(
        _ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
        newRequest request: URLRequest, completionHandler: @escaping @Sendable (URLRequest?) -> Void
    ) { completionHandler(nil) }
}
