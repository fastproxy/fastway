import AppIntents
import Automation
import Domain
import Session

struct ConnectIntent: AppIntent {
    static let title: LocalizedStringResource = "Connect"
    static let description = IntentDescription("Connects using the configuration and connection method in Fastway.")
    static var supportedModes: IntentModes { .background }
    @available(macOS 27, *)
    static var allowedExecutionTargets: IntentExecutionTargets { .main }
    static var authenticationPolicy: IntentAuthenticationPolicy { .requiresAuthentication }

    @Dependency private var automation: ConnectionAutomation

    func perform() async throws -> some ProvidesDialog {
        try await reportingFailures { try await automation.connect() }
        return .result(dialog: "Fastway is connected.")
    }
}

struct DisconnectIntent: AppIntent {
    static let title: LocalizedStringResource = "Disconnect"
    static let description = IntentDescription("Disconnects Fastway and restores the network settings it changed.")
    static var supportedModes: IntentModes { .background }
    @available(macOS 27, *)
    static var allowedExecutionTargets: IntentExecutionTargets { .main }
    static var authenticationPolicy: IntentAuthenticationPolicy { .requiresAuthentication }

    @Dependency private var automation: ConnectionAutomation

    func perform() async throws -> some ProvidesDialog {
        try await reportingFailures { try await automation.disconnect() }
        return .result(dialog: "Fastway is disconnected.")
    }
}

struct GetConnectionStatusIntent: AppIntent {
    static let title: LocalizedStringResource = "Get Connection Status"
    static let description = IntentDescription("Returns whether Fastway is connected, with the current node and routing mode.")
    static var supportedModes: IntentModes { .background }
    @available(macOS 27, *)
    static var allowedExecutionTargets: IntentExecutionTargets { .main }
    static var authenticationPolicy: IntentAuthenticationPolicy { .requiresAuthentication }

    @Dependency private var automation: ConnectionAutomation

    @MainActor
    func perform() async throws -> some ReturnsValue<ConnectionStatusEntity> & ProvidesDialog {
        let session = await automation.currentSession()
        let status = ConnectionStatusEntity()
        status.isConnected = session.phase == .connected
        status.method = ConnectionMethodOption(session.transport)
        guard status.isConnected else { return .result(value: status, dialog: "Fastway is not connected.") }
        status.mode = RoutingModeOption(session.mode)
        status.node = session.currentNode?.label.name
        status.latency = session.currentNode?.milliseconds
        guard let node = status.node else { return .result(value: status, dialog: "Fastway is connected.") }
        return .result(value: status, dialog: "Fastway is connected through \(node).")
    }
}

struct SetConnectionMethodIntent: AppIntent {
    static let title: LocalizedStringResource = "Set Connection Method"
    static let description = IntentDescription("Switches between the system proxy and TUN. Turning on TUN for the first time asks for permission.")
    static var parameterSummary: some ParameterSummary { Summary("Set the connection method to \(\.$method)") }
    static var supportedModes: IntentModes { .background }
    @available(macOS 27, *)
    static var allowedExecutionTargets: IntentExecutionTargets { .main }
    static var authenticationPolicy: IntentAuthenticationPolicy { .requiresAuthentication }

    @Parameter(title: "Connection Method") var method: ConnectionMethodOption
    @Dependency private var automation: ConnectionAutomation

    func perform() async throws -> some IntentResult {
        let transport = method.transport
        try await reportingFailures { try await automation.setTransport(transport) }
        return .result()
    }
}
