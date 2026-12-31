import Domain
import Engine
import Foundation

extension EngineAdapter {
    func importProfile(_ url: URL) async throws {
        try await importProfile(url, script: nil) { $0.warnings.isEmpty && $0.replacing == nil }
    }
}
