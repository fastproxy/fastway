import DesignSystem
import Domain
import Session
import SwiftUI

struct NetworkPane: View {
    let session: SessionStore
    @State private var confirmClear = false
    @State private var showsHistory = false

    var body: some View {
        SettingsGroup {
            SettingsRow(tr("Connection Method")) {
                SegmentedTabs(
                    tr("Connection Method"),
                    selection: Binding(get: { session.transport }, set: { session.setTransport($0) }),
                    options: Transport.allCases.map { ($0, $0.title) },
                    help: Transport.methodHelp
                )
                .disabled(!session.canChangeTransport)
            }
            SettingsRow(tr("Automatically Recover TUN")) {
                SettingsToggle(title: tr("Automatically Recover TUN"), isOn: Binding(
                    get: { session.automaticallyRecoverTunnel },
                    set: { session.automaticallyRecoverTunnel = $0 }
                ))
                .disabled(!session.canChangeTransport && session.phase != .recoveringTunnel)
                .help(tr("Retry after 5, 10, and 20 seconds. Turning this off during recovery disconnects Fastway."))
            }
            SettingsRow(tr("TUN History")) {
                Button(tr("Show History…")) { showsHistory = true }
                    .sheet(isPresented: $showsHistory) { TunnelHistorySheet(session: session) }
                    .onDisappear { showsHistory = false }
            }
        }
        if session.hasRememberedSelections || session.notice == .connectionFailed(.savedSelectionUnavailable) {
            SettingsGroup {
                SettingsRow(tr("Saved Nodes")) {
                    Button(tr("Clear Selections…")) { confirmClear = true }
                        .disabled(!session.canEditProfile)
                        .help(tr("Disconnect before clearing saved nodes."))
                        .confirmationDialog(tr("Clear saved nodes for all groups?"), isPresented: $confirmClear) {
                            Button(tr("Clear Selections"), role: .destructive, action: session.clearRememberedSelections)
                            Button(tr("Cancel"), role: .cancel) {}
                        }
                        .onDisappear { confirmClear = false }
                }
            }
        }
        SettingsGroup(tr("Local Proxy")) {
            SettingsRow(tr("Address")) {
                if let address {
                    Text(address).monospacedDigit().foregroundStyle(Theme.Text.secondary).textSelection(.enabled)
                        .help(tr("Local to this Mac. The port changes on reconnect."))
                    CopyButton(tr("Copy Local Proxy Address"), text: address)
                } else {
                    Text(tr("Not running")).foregroundStyle(Theme.Text.secondary)
                }
            }
            SettingsRow(tr("Terminal")) {
                Button(tr("Copy Command")) {
                    if let port = session.proxyPort { Pasteboard.copy(ShellCommand.proxy(port: port)) }
                }
                .disabled(session.proxyPort == nil)
                .help(session.proxyPort == nil ? tr("Connect first.") : tr("Sets the proxy for the current shell."))
            }
        }
    }

    private var address: String? { session.proxyPort.map { "127.0.0.1:\($0)" } }
}
