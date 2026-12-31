import DesignSystem
import Domain
import Session
import SwiftUI

struct AdvancedPane: View {
    let session: SessionStore

    var body: some View {
        VStack(spacing: 6) {
            ApexIcon(size: 80)
            Text(verbatim: "Fastway")
                .font(.title.weight(.medium))
                .padding(.top, 6)
            HStack(spacing: 4) {
                Text(tr("Version"))
                Text(version).textSelection(.enabled)
            }
            .foregroundStyle(Theme.Text.secondary)
        }
        .accessibilityElement(children: .combine)
        .frame(maxWidth: .infinity)
        .padding(.vertical, 28)
        SettingsGroup {
            SettingsRow(tr("Data Folder")) {
                Button(tr("Show in Finder")) { NSWorkspace.shared.activateFileViewerSelecting([session.dataDirectory]) }
                    .disabled(!FileManager.default.fileExists(atPath: session.dataDirectory.path))
                    .help(tr("Contains private configuration and subscription data."))
            }
        }
        if session.phase == .needsRecovery {
            SettingsGroup {
                SettingsRow(session.connectionTitle) {
                    Button(tr("Restore System Proxy"), action: { session.disconnect() })
                }
            }
        }
    }

    private var version: String {
        let info = Bundle.main.infoDictionary
        let short = info?["CFBundleShortVersionString"] as? String ?? "—"
        let build = info?["CFBundleVersion"] as? String ?? "—"
        return "\(short) (\(build))"
    }
}
