import DesignSystem
import Domain
import Foundation
import Session
import SwiftUI

struct UpdateSection: View {
    @Bindable var updates: UpdateStore
    @Environment(\.openURL) private var openURL

    var body: some View {
        SettingsGroup(tr("Software Update")) {
            SettingsRow(title, detail: detail) { action }
            SettingsRow(tr("Check for updates automatically"), detail: tr("Contacts github.com once a day.")) {
                SettingsToggle(title: tr("Check for updates automatically"), isOn: $updates.checksAutomatically)
                    .disabled(updates.version == nil)
            }
        }
    }

    private var title: String {
        switch updates.status {
        case .idle: tr("Check for a new version")
        case .checking: tr("Checking for updates…")
        case .current: tr("Fastway is up to date")
        case .available(let release): tr("Version \(release.version.description) is available")
        case .failed: tr("Couldn’t check for updates")
        }
    }

    private var detail: String? {
        switch updates.status {
        case .available(let release):
            guard release.supports(ProcessInfo.processInfo.operatingSystemVersion) else {
                return tr("Requires macOS \(release.minimumSystemVersion) or later.")
            }
            guard let asset = release.downloadForThisMac else { return tr("No download is available for this Mac.") }
            return tr("\(asset.size.formatted(.byteCount(style: .file))) · Downloads in your browser")
        case .failed(let error): return error.message
        default: return updates.lastChecked.map { tr("Last checked: \($0.formatted(date: .abbreviated, time: .shortened))") }
        }
    }

    @ViewBuilder private var action: some View {
        switch updates.status {
        case .checking: ProgressView().controlSize(.small)
        case .available(let release):
            HStack(spacing: 10) {
                Button(tr("Release Notes")) { openURL(release.notes) }
                if let asset = release.downloadForThisMac {
                    Button(tr("Download")) { openURL(asset.url) }.primaryAction()
                }
            }
        default: Button(tr("Check Now")) { updates.check() }
        }
    }
}
