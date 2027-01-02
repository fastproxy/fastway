import AppIntents
import Automation

struct RoutingFocusFilter: SetFocusFilterIntent {
    static let title: LocalizedStringResource = "Set Routing Mode"
    static let description = IntentDescription("Changes the routing mode while this Focus is on, then restores the previous mode.")
    @available(macOS 27, *)
    static var allowedExecutionTargets: IntentExecutionTargets { .main }

    @Parameter(title: "Routing Mode") var mode: RoutingModeOption?
    @Dependency private var focus: FocusRouting

    var displayRepresentation: DisplayRepresentation {
        guard let mode, let choice = RoutingModeOption.caseDisplayRepresentations[mode] else {
            return DisplayRepresentation(title: "Keep the current routing mode")
        }
        return choice
    }

    func perform() async throws -> some IntentResult {
        await focus.update(mode?.mode)
        return .result()
    }
}
