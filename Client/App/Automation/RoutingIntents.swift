import AppIntents
import Automation

struct SetRoutingModeIntent: AppIntent {
    static let title: LocalizedStringResource = "Set Routing Mode"
    static let description = IntentDescription("Changes the routing mode of the current connection.")
    static var parameterSummary: some ParameterSummary { Summary("Set the routing mode to \(\.$mode)") }
    static var supportedModes: IntentModes { .background }
    @available(macOS 27, *)
    static var allowedExecutionTargets: IntentExecutionTargets { .main }
    static var authenticationPolicy: IntentAuthenticationPolicy { .requiresAuthentication }

    @Parameter(title: "Routing Mode") var mode: RoutingModeOption
    @Dependency private var automation: ConnectionAutomation

    func perform() async throws -> some ProvidesDialog {
        let mode = mode.mode
        try await reportingFailures { try await automation.setMode(mode) }
        return .result(dialog: "The routing mode is updated.")
    }
}

struct SelectNodeIntent: AppIntent {
    static let title: LocalizedStringResource = "Choose Node"
    static let description = IntentDescription("Uses a specific node in a group of the current connection.")
    static var parameterSummary: some ParameterSummary { Summary("Use \(\.$node) in \(\.$group)") }
    static var supportedModes: IntentModes { .background }
    @available(macOS 27, *)
    static var allowedExecutionTargets: IntentExecutionTargets { .main }
    static var authenticationPolicy: IntentAuthenticationPolicy { .requiresAuthentication }

    @Parameter(title: "Group") var group: ProxyGroupEntity
    @Parameter(title: "Node") var node: ProxyNodeEntity
    @Dependency private var automation: ConnectionAutomation

    func perform() async throws -> some IntentResult {
        let (node, group) = (node.id, group.id)
        try await reportingFailures { try await automation.select(node: node, in: group) }
        return .result()
    }
}

struct SelectNodeAutomaticallyIntent: AppIntent {
    static let title: LocalizedStringResource = "Choose Node Automatically"
    static let description = IntentDescription("Unpins the node in a group so that Fastway chooses one.")
    static var parameterSummary: some ParameterSummary { Summary("Choose a node automatically in \(\.$group)") }
    static var supportedModes: IntentModes { .background }
    @available(macOS 27, *)
    static var allowedExecutionTargets: IntentExecutionTargets { .main }
    static var authenticationPolicy: IntentAuthenticationPolicy { .requiresAuthentication }

    @Parameter(title: "Group") var group: ProxyGroupEntity
    @Dependency private var automation: ConnectionAutomation

    func perform() async throws -> some IntentResult {
        let group = group.id
        try await reportingFailures { try await automation.selectAutomatically(in: group) }
        return .result()
    }
}

struct TestLatencyIntent: AppIntent {
    static let title: LocalizedStringResource = "Test Latency"
    static let description = IntentDescription("Tests a node in a group and returns its latency in milliseconds.")
    static var parameterSummary: some ParameterSummary { Summary("Test the latency of \(\.$node) in \(\.$group)") }
    static var supportedModes: IntentModes { .background }
    @available(macOS 27, *)
    static var allowedExecutionTargets: IntentExecutionTargets { .main }
    static var authenticationPolicy: IntentAuthenticationPolicy { .requiresAuthentication }

    @Parameter(title: "Group") var group: ProxyGroupEntity
    @Parameter(title: "Node") var node: ProxyNodeEntity
    @Dependency private var automation: ConnectionAutomation

    func perform() async throws -> some ReturnsValue<Int> & ProvidesDialog {
        let (node, group) = (node.id, group.id)
        let latency = try await reportingFailures { try await automation.measure(node: node, in: group) }
        return .result(value: latency, dialog: "The latency is \(latency) ms.")
    }
}

struct RefreshSubscriptionIntent: AppIntent {
    static let title: LocalizedStringResource = "Refresh Subscription"
    static let description = IntentDescription("Downloads the latest nodes from every subscription in the configuration.")
    static var supportedModes: IntentModes { .background }
    @available(macOS 27, *)
    static var allowedExecutionTargets: IntentExecutionTargets { .main }
    static var authenticationPolicy: IntentAuthenticationPolicy { .requiresAuthentication }

    @Dependency private var automation: ConnectionAutomation

    func perform() async throws -> some ProvidesDialog {
        try await reportingFailures { try await automation.refreshSubscriptions() }
        return .result(dialog: "The subscription is refreshed.")
    }
}
