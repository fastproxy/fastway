import ControlState
import SwiftUI
import WidgetKit

@main
struct FastwayControls: WidgetBundle {
    var body: some Widget { ConnectionControl() }
}

struct ConnectionControl: ControlWidget {
    var body: some ControlWidgetConfiguration {
        StaticControlConfiguration(kind: ControlState.kind, provider: ConnectionProvider()) { isConnected in
            ControlWidgetToggle("Fastway", isOn: isConnected, action: SetConnectionIntent()) { isOn in
                Label(isOn ? "Connected" : "Not Connected", systemImage: isOn ? "bolt.fill" : "bolt.slash.fill")
            }
            .tint(Color("AccentColor"))
        }
        .displayName("Fastway")
        .description("Connect or disconnect Fastway.")
    }
}

struct ConnectionProvider: ControlValueProvider {
    let previewValue = false
    func currentValue() async throws -> Bool { ControlState.isConnected }
}
