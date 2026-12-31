import AppIntents
import Automation
import Domain

struct IntentFailure: Error, CustomLocalizedStringResourceConvertible {
    let reason: AutomationError

    var localizedStringResource: LocalizedStringResource {
        switch reason {
        case .client(let error): "\(error.message)"
        case .notConnected: "Connect Fastway first."
        case .needsRecovery: "Restore the system proxy in Fastway first."
        case .unknownGroup: "This group is no longer in the configuration."
        case .unknownNode: "This node is not available in the group."
        case .manualGroup: "This group does not choose nodes automatically."
        case .noSubscription: "The configuration has no subscription to refresh."
        case .timedOut: "The latency test timed out."
        case .busy: "Fastway is busy. Try again."
        }
    }
}

nonisolated func reportingFailures<T: Sendable>(_ operation: @MainActor () async throws -> T) async throws -> T {
    do {
        return try await operation()
    } catch let error as AutomationError {
        throw IntentFailure(reason: error)
    }
}
