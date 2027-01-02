import AppIntents
import ControlState

struct SetConnectionIntent: SetValueIntent {
    static let title: LocalizedStringResource = "Set Connection"
    static let isDiscoverable = false
    static var supportedModes: IntentModes { .foreground(.dynamic) }
    @available(macOS 27, *)
    static var allowedExecutionTargets: IntentExecutionTargets { .main }
    static var authenticationPolicy: IntentAuthenticationPolicy { .requiresAuthentication }

    @Parameter(title: "Connected") var value: Bool
    @Dependency private var connection: ConnectionSwitch

    func perform() async throws -> some IntentResult {
        try await connection.set(value)
        return .result()
    }
}
