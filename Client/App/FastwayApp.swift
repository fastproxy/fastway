import SwiftUI

@main
struct FastwayApp: App {
    @NSApplicationDelegateAdaptor private var delegate: AppDelegate

    var body: some Scene {
        Window("Fastway", id: SceneID.main) {
            MainWindow(app: delegate.app)
        }
        .defaultSize(width: 1080, height: 720)
        .windowResizability(.contentMinSize)
        .defaultLaunchBehavior(.presented)
        .commands { AppCommands(app: delegate.app) }

        Settings { SettingsWindow(app: delegate.app) }
    }
}

enum SceneID {
    static let main = "main"
}
