import AppIntents

struct OpenPageIntent: OpenIntent {
    static let title: LocalizedStringResource = "Open Page"
    static let description = IntentDescription("Opens a page in Fastway.")
    static var parameterSummary: some ParameterSummary { Summary("Open \(\.$target)") }
    static var supportedModes: IntentModes { .foreground }
    @available(macOS 27, *)
    static var allowedExecutionTargets: IntentExecutionTargets { .main }

    @Parameter(title: "Page") var target: PageOption
    @Dependency private var app: AppModel

    @MainActor
    func perform() async throws -> some IntentResult {
        app.showMain(MainPage(rawValue: target.rawValue))
        return .result()
    }
}
