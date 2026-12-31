import DesignSystem
import Domain
import Session
import SwiftUI

struct ConnectionToolbar: ToolbarContent {
    let session: SessionStore

    private var selectedTransport: Transport {
        session.authorization != nil && session.phase == .connected ? .tunnel : session.transport
    }

    var body: some ToolbarContent {
        if session.phase != .needsRecovery {
            ToolbarItem {
                Picker(
                    tr("Connection Method"),
                    selection: Binding(get: { selectedTransport }, set: { session.setTransport($0) })
                ) {
                    ForEach(Transport.allCases, id: \.self) { Text($0.title).tag($0) }
                }
                .toolbarSegments(isEnabled: session.canChangeTransport)
                .help(Transport.methodHelp)
            }
            ToolbarSpacer(.fixed)
            ToolbarItem {
                Picker(tr("Routing Mode"), selection: Binding(get: { session.mode }, set: { session.setMode($0) })) {
                    ForEach(RoutingMode.allCases, id: \.self) { Text($0.title).tag($0) }
                }
                .toolbarSegments(isEnabled: session.phase == .connected)
                .help(tr("Routing Mode"))
            }
            ToolbarSpacer(.fixed)
        }
        ToolbarItem(placement: .primaryAction) { ConnectionButton(session: session) }
    }
}

private struct ConnectionButton: View {
    let session: SessionStore

    var body: some View {
        switch session.phase {
        case .disconnected, .needsRecovery:
            button
                .primaryToolbarAction()
                .help(session.phase == .needsRecovery
                    ? tr("Restore the proxy settings from before the last connection.") : session.connectionActionTitle)
        default: button
        }
    }

    private var button: some View {
        Button(session.connectionActionTitle, action: session.toggleConnection).disabled(!session.canToggleConnection)
    }
}
